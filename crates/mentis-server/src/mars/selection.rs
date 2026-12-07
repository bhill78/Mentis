//! Pure node-then-runtime placement for native dispatch.
//!
//! MARS reports one catalogue and one capacity answer per execution node.  Those reports must not
//! be flattened: the same runtime name can exist on several nodes with different credentials,
//! capabilities and capacity.  This module decides which node runtimes are OFFERED the work (the
//! node linked and named, the runtime listed available and signed in, no authentication hold);
//! `chooser` then judges the offered ones as the Python selector does (capability, model
//! suitability, capacity and quota holds, review independence, continuity, the capacity ranking)
//! and says why. The node is the one the chosen runtime is on.

use std::borrow::Cow;
use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use mentis_record::pyjson::{self, Py};
use serde_json::Value;

use super::capacity::{self, State};
use super::chooser::{self, Place};
use super::model;
use super::{NodeOffer, Placement};

/// A runtime in this set participates only when the request names it.
pub(crate) use super::chooser::NAMED_ONLY;

#[derive(Clone, Debug, Default)]
pub struct Request {
    /// An owner-fixed node.  A named node is never substituted.
    pub node: Option<String>,
    /// A fixed runtime.  It may still be placed on any eligible node unless `node` is fixed too.
    pub runtime: Option<String>,
    pub requires: Vec<String>,
    /// The repository directory the work declares. Only a node that holds it is offered
    /// ([`super::workspace::holds`]): the work is placed where the repository is, or refused
    /// with each node's reason, never started on a node that then refuses the directory.
    pub repository: Option<String>,
    /// The workspaces the request's consent approves. Each one is sent to the chosen node's MARS,
    /// which refuses a session whose consent names a directory it does not have; so only a node
    /// that holds every one is offered (distaccept F9), by the same check as `repository`.
    pub consent_workspaces: Vec<String>,
    /// Where the Work this request continues last ran, when the request names neither a node nor
    /// a repository (`admission::WorkPlace::Ran`, distaccept E-15): only that node is offered, so a
    /// continuation runs where its earlier run's workspace is, never on a node without it.
    pub work_node: Option<WorkNode>,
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
    pub model: Option<String>,
    pub effort: Option<String>,
    pub need: Option<model::Need>,
    /// The work's tier and what decided it (`routing.required_tier`, `routing.tier_sources`).
    pub tier: Option<String>,
    pub tier_sources: Vec<String>,
    /// The request's recorded requirements, which say whether the work is exploratory.
    pub requirements: Option<Value>,
    /// What was weighed before selection, said first.
    pub considered: Vec<String>,
    pub standing: Vec<Value>,
    pub holds: Vec<super::quota::Hold>,
    pub auth_holds: Vec<super::auth::Hold>,
    /// Read where `requirements` is not given.
    pub exploratory: bool,
    /// Review separation, where the work is review: what is said of it before selection.
    pub review: Option<Review>,
    /// The owner's capacity policy in force, and the runs this process holds live that it counts:
    /// what it does not admit now is laid beside `holds` ([`super::capacity_policy::holds`]).
    pub capacity_policy: Option<super::capacity_policy::Policy>,
    pub live: Vec<super::capacity_policy::Live>,
    /// Comparable recorded work for this request (`mentis_ops::evidence::comparable`).
    pub evidence: Option<mentis_ops::evidence::Evidence>,
}

/// The node a continuation is kept on, and why (said for every other node).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct WorkNode {
    pub node: String,
    pub why: String,
}

/// `request` with the holds the owner's capacity policy lays on what is offered now. With no
/// policy recorded it is `request` itself, so selection is exactly what it was without one.
fn with_policy<'a>(offers: &[NodeOffer], request: &'a Request, now: f64) -> Cow<'a, Request> {
    match request
        .capacity_policy
        .as_ref()
        .filter(|policy| !policy.is_empty())
    {
        None => Cow::Borrowed(request),
        Some(policy) => {
            let mut held = request.clone();
            held.holds.extend(super::capacity_policy::holds_for(
                policy,
                offers,
                &request.live,
                now,
                request.runtime.is_some(),
            ));
            Cow::Owned(held)
        }
    }
}

/// What a dispatcher says of review work before it selects (`dispatch`: `review_said`, a default
/// that yields, a fixed runtime that costs the review its independence).
#[derive(Clone, Debug, Default)]
pub struct Review {
    pub said: String,
    /// The runtime the reviewed work ran on, where the record says.
    pub author: Option<String>,
    /// Whether a Participant's default that is that runtime gives way (`yields_to`).
    pub yields: bool,
    /// A recorded default that already gave way, before selection was asked.
    pub yielded: bool,
    /// How a fixed runtime was bound (`binding.source`).
    pub source: Option<String>,
}

#[derive(Clone, Debug, serde::Serialize)]
pub struct Decision {
    pub placement: Placement,
    /// Stable, bounded evidence of every placement weighed.
    pub considered: Vec<Considered>,
    pub because: Vec<String>,
    pub preferred_runtime: Option<String>,
    pub preferred_used: bool,
    pub model: Option<model::Decision>,
    /// The selector's own account (`Selection.inputs`): the need, every candidate with its verdict
    /// and outcome, capacity, ranking and routing.
    #[serde(skip)]
    pub account: Py,
    /// The selected node as it stood when it was chosen (`placed_node`): its identity, what it
    /// declares, and its machine measurement with its standing.
    #[serde(skip)]
    pub node_facts: serde_json::Value,
}

/// The selected node as recorded with the run: what it said of itself (a remote node's hello,
/// with `machine` marked measured, stale or unknown and its age), or for this server's own node
/// its machine measured now. Nothing absent is filled in.
pub fn placed_node(offers: &[NodeOffer], node: &str) -> serde_json::Value {
    let facts = offers.iter().find(|offer| offer.node == node).and_then(|offer| offer.facts.clone());
    // Only what identifies the node and what it offers: not its paths, MARS command or job
    // sources, which every run's record would otherwise carry for good.
    let mut out = serde_json::json!({});
    if let Some(serde_json::Value::Object(map)) = facts {
        for key in ["label", "flavour", "platform", "build", "commit", "capabilities", "received_at"] {
            if let Some(value) = map.get(key) {
                out[key] = value.clone();
            }
        }
        if let Some(jobs) = map.get("jobs").and_then(serde_json::Value::as_object) {
            let mut kept = serde_json::Map::new();
            for key in ["slots", "cpus", "memoryMb", "diskFloorGb", "platform", "repos"] {
                if let Some(value) = jobs.get(key) {
                    // A job source is named by its repository name only, never its URL or path.
                    let value = if key == "repos" {
                        match value {
                            serde_json::Value::Object(repos) => serde_json::json!(repos.keys().collect::<Vec<_>>()),
                            serde_json::Value::Array(names) => serde_json::Value::Array(names.clone()),
                            _ => continue,
                        }
                    } else {
                        value.clone()
                    };
                    kept.insert(key.into(), value);
                }
            }
            out["jobs"] = serde_json::Value::Object(kept);
        }
        if let Some(machine) = map.get("machine") {
            // Free space is named by each place's role; a node sends no path.
            out["machine"] = machine.clone();
        }
    }
    out["id"] = serde_json::json!(node);
    if node == super::LOCAL {
        out["machine"] =
            super::machine::standing(Some(&super::machine::measure(&[])), Some(epoch()), epoch());
        if out.get("label").is_none() {
            out["label"] = serde_json::json!(crate::session_grant::hostname());
        }
    } else if out.get("machine").is_none() {
        out["machine"] = super::machine::standing(None, None, epoch());
    }
    out
}

/// What this process remembers between selections: the last-selected order and the missed
/// automatic choices the anti-starvation guard counts.
#[derive(Clone, Debug, Default)]
pub struct History {
    state: Arc<Mutex<chooser::Memory>>,
}

impl History {
    /// Select and advance the process-local memory under one lock, so concurrent dispatches
    /// cannot all observe the same previous choice. A refused selection remembers nothing.
    pub fn select(&self, offers: &[NodeOffer], request: &Request) -> Result<Decision, String> {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut memory = state.clone();
        let decision = select_with(offers, request, &mut memory)?;
        *state = memory;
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

fn epoch() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |duration| duration.as_secs_f64())
}

/// What a node declares it offers beyond its runtimes (its hello's `capabilities`: a repository, a
/// build toolchain, Brain data...). A runtime capability (`chooser::KNOWN_CAPABILITIES`) is never
/// taken from a node, whatever its hello says: only the runtime itself declares one.
pub fn node_capabilities(offer: &NodeOffer) -> Vec<String> {
    offer
        .facts
        .as_ref()
        .and_then(|facts| facts.get("capabilities"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter(|name| !chooser::KNOWN_CAPABILITIES.contains(name))
        .map(str::to_owned)
        .collect()
}

/// A runtime on a node, with the node's declared capabilities among its own: a request that
/// `requires` one (`build:rust`, `repo:mentis`) is placed only where the node declares it.
fn place_of(offer: &NodeOffer, runtime: &str, backend: &Value) -> Place {
    let declared = node_capabilities(offer);
    let backend = if declared.is_empty() {
        backend.clone()
    } else {
        let mut merged = backend.clone();
        if let Some(object) = merged.as_object_mut() {
            let list = object
                .entry("capabilities")
                .or_insert_with(|| Value::Array(Vec::new()));
            if let Some(list) = list.as_array_mut() {
                for name in declared {
                    if !list.iter().any(|held| held.as_str() == Some(name.as_str())) {
                        list.push(Value::String(name));
                    }
                }
            }
        }
        merged
    };
    Place {
        key: chooser::key_of(&offer.node, runtime),
        node: offer.node.clone(),
        runtime: runtime.to_owned(),
        backend,
        report: offer.capacity.get(runtime).cloned(),
        no_report: offer
            .capacity_error
            .as_ref()
            .map(|error| format!("MARS answered no capacity question: {error}")),
    }
}

/// What a place's own capacity report and the quota holds say of it, for `model` or its default.
fn view_of(
    place: &Place,
    model: Option<&str>,
    holds: &[super::quota::Hold],
    now: f64,
) -> capacity::View {
    let reading = capacity::reading(
        &place.key,
        &place.runtime,
        place.report.as_ref(),
        place.no_report.as_deref(),
        now,
    );
    capacity::view(
        &reading,
        &place.runtime,
        model,
        holds,
        now,
        model::default_model(&place.backend),
    )
}

/// The linked node a request named: its id, or the one node whose label is that name.
fn named_node(offers: &[NodeOffer], named: &str) -> Result<String, String> {
    named_node_among(offers, named, crate::session_grant::hostname().as_deref())
}

/// One machine is written several ways (`BRIANS_LEGION` by Windows, `brians-legion` on the
/// tailnet, `Brians_Legion` in its hello): a name matches ignoring case, with `-` and `_` alike.
fn same_machine_name(a: &str, b: &str) -> bool {
    let norm = |s: &str| s.trim().to_ascii_lowercase().replace('_', "-");
    !a.trim().is_empty() && norm(a) == norm(b)
}

/// [`named_node`] with this server's own host name given: after an id and a linked node's label,
/// the server's own machine is named by its host name too (fleet recovery, 2026-12-07: a
/// delegation naming `brians-pc` was refused on that very machine, which offers itself only as
/// `local`). A linked node's label wins over the server's host name, so nothing placed by label
/// before moves.
fn named_node_among(
    offers: &[NodeOffer],
    named: &str,
    local_name: Option<&str>,
) -> Result<String, String> {
    if offers.iter().any(|offer| offer.node == named) {
        return Ok(named.to_owned());
    }
    let mut labelled: Vec<&NodeOffer> = offers
        .iter()
        .filter(|offer| {
            offer
                .facts
                .as_ref()
                .and_then(|facts| facts.get("label"))
                .and_then(Value::as_str)
                .is_some_and(|label| same_machine_name(label, named))
        })
        .collect();
    if labelled.is_empty() && local_name.is_some_and(|own| same_machine_name(own, named)) {
        labelled = offers
            .iter()
            .filter(|offer| offer.node == super::LOCAL)
            .collect();
    }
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

/// Choose an execution node and a runtime on it.
///
/// Catalogue availability, authentication, capability requirements, provider limits and actual
/// exhaustion are authoritative. An explicit runtime may override only the owner's discretionary
/// reserve; it is never substituted and is refused when none of its placements can run now.
pub fn select(offers: &[NodeOffer], request: &Request) -> Result<Decision, String> {
    select_with(offers, request, &mut chooser::Memory::default())
}

/// Whether a participant's default runtime could take this work now, so it binds
/// (`dispatch.runtime_judge`): offered by some node, and `execution_usable`.
pub fn preference_binds(offers: &[NodeOffer], request: &Request) -> Result<bool, String> {
    let Some(preferred) = request.preferred_runtime.as_deref() else {
        return Ok(false);
    };
    let now = epoch();
    let held = with_policy(offers, request, now);
    let request = &*held;
    let offered = offered(offers, request, now)?;
    Ok(chooser::usable(
        &offered.places,
        preferred,
        &asking(request, None, None, &[]),
        now,
    )?
    .is_none())
}

/// Every runtime the reachable nodes' catalogues list, available or not (`svc._backends()`).
pub fn catalogued(offers: &[NodeOffer]) -> Vec<&Value> {
    offers
        .iter()
        .filter(|offer| offer.backends_error.is_none())
        .flat_map(|offer| offer.backends.iter())
        .collect()
}

/// `execution_usable(runtime, ...)`'s answer in its words: `None` when `runtime` could take this
/// work now, else why not. A judgement that cannot be made (no node, or no catalogue answered) is
/// not a refusal (`runtime_judge`): `None`. `request` carries what the work requires, the model
/// asked for, the holds and the tier; its runtime fields are not read.
pub fn declines(
    offers: &[NodeOffer],
    runtime: &str,
    request: &Request,
    now: f64,
) -> Option<String> {
    if offers.iter().all(|offer| offer.backends_error.is_some()) {
        return None;
    }
    let listed = catalogued(offers);
    let named = listed
        .iter()
        .find(|b| b.get("id").and_then(Value::as_str) == Some(runtime));
    match named {
        None => return Some(format!("{runtime} is not a runtime MARS lists")),
        Some(b) if b.get("available") != Some(&Value::Bool(true)) => {
            let reason = b
                .get("reason")
                .and_then(Value::as_str)
                .filter(|r| !r.is_empty())
                .unwrap_or("MARS gave no reason");
            return Some(format!("{runtime} is not available: {reason}"));
        }
        Some(_) => {}
    }
    let held = with_policy(offers, request, now);
    let request = &*held;
    let offered = offered(offers, request, now).ok()?;
    chooser::usable(
        &offered.places,
        runtime,
        &asking(request, None, None, &[]),
        now,
    )
    .ok()
    .flatten()
}

/// Why a place is refused for what the work requires, with what showed each requirement unmet
/// (R1.1: a refusal says its reason, e.g. the tools a runtime runs unasked).
fn unmet(place: &Place, requires: &[String]) -> String {
    let why: Vec<String> = chooser::eligibility(&place.backend, &place.runtime, requires)
        .into_iter()
        .filter(|(name, verdict, _)| chooser::blocks(name, verdict))
        .map(|(_, _, evidence)| evidence)
        .collect();
    if why.is_empty() {
        "the runtime does not meet every required capability".into()
    } else {
        format!(
            "the runtime does not meet every required capability: {}",
            why.join("; ")
        )
    }
}

/// What the nodes offer this request, before anything is judged.
struct Offered {
    fixed_node: Option<String>,
    considered: Vec<Considered>,
    /// What is offered to the chooser, and each one's node generation.
    places: Vec<Place>,
    generations: Vec<u64>,
    /// What is excluded before it, as the account lists it.
    unlisted: Vec<Py>,
    /// Every runtime weighed, offered or not, as the account's `backends` and `capacity_age` list
    /// MARS's whole answers.
    catalogued: Vec<Py>,
    ages: Vec<(String, Py)>,
    pending: BTreeSet<String>,
}

fn offered(offers: &[NodeOffer], request: &Request, now: f64) -> Result<Offered, String> {
    let mut considered = Vec::new();
    let mut places: Vec<Place> = Vec::new();
    let mut generations: Vec<u64> = Vec::new();
    let mut unlisted = Vec::new();
    let mut catalogued = Vec::new();
    let mut ages = Vec::new();
    let mut pending = BTreeSet::new();
    // A NAMED NODE IS THAT NODE OR A REFUSAL: resolved once, by its id or by the label it gave when
    // it linked, and never widened to another node afterwards.
    let fixed_node = request
        .node
        .as_deref()
        .map(|named| named_node(offers, named))
        .transpose()?;
    // THE WORK STAYS WHERE IT RAN (distaccept E-15): a continuation naming no node and no
    // repository is offered only the node its earlier run's workspace is on; that node gone, it is
    // refused with the reason, never started where the Work's files are not.
    let work_node = request.work_node.as_ref().filter(|_| fixed_node.is_none());
    if let Some(kept) = work_node
        && !offers.iter().any(|offer| offer.node == kept.node)
    {
        return Err(format!(
            "{}; execution node {} is not linked to this server now, so it is not started \
             elsewhere (name a node or a repository to place it there)",
            kept.why, kept.node
        ));
    }
    for offer in offers {
        if fixed_node.as_deref().is_some_and(|node| node != offer.node) {
            continue;
        }
        if let Some(kept) = work_node.filter(|kept| kept.node != offer.node) {
            considered.push(Considered {
                node: offer.node.clone(),
                runtime: "(node)".into(),
                outcome: "excluded",
                why: kept.why.clone(),
                capacity: "unknown",
            });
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
        // ONLY A NODE OF THIS SERVER'S RELEASE: one still running older binaries would run fixed
        // behaviour silently old (its bridge, its node side), so it is offered nothing, and a
        // request naming it is refused with this reason.
        if let Some(why) = super::build_differs(&offer.node, offer.facts.as_ref()) {
            considered.push(Considered {
                node: offer.node.clone(),
                runtime: "(node)".into(),
                outcome: "excluded",
                why,
                capacity: "unknown",
            });
            continue;
        }
        // THE OWNER'S NODE CAP: a node already running its share takes nothing more now, so the
        // work goes to another node that can take it (or waits as the policy's other holds do).
        if let Some(why) = request
            .capacity_policy
            .as_ref()
            .and_then(|policy| policy.judge_node(&request.live, &offer.node))
        {
            considered.push(Considered {
                node: offer.node.clone(),
                runtime: "(node)".into(),
                outcome: "excluded",
                why,
                capacity: "unknown",
            });
            continue;
        }
        // THE REPOSITORY IS WHERE THE WORK RUNS: a node without the declared directory takes
        // none of it, so a named runtime goes to a node that has the repository.
        // So are the workspaces its consent approves: each is sent to the node's MARS, which
        // refuses a session naming a directory the node does not have (distaccept F9).
        let missing = request
            .repository
            .as_deref()
            .map(|repository| (repository, super::workspace::REPOSITORY))
            .into_iter()
            .chain(
                request
                    .consent_workspaces
                    .iter()
                    .map(|workspace| (workspace.as_str(), super::workspace::CONSENT_WORKSPACE)),
            )
            .find_map(|(directory, what)| super::workspace::holds(offer, directory, what).err());
        if let Some(why) = missing {
            considered.push(Considered {
                node: offer.node.clone(),
                runtime: "(node)".into(),
                outcome: "excluded",
                why,
                capacity: "unknown",
            });
            continue;
        }
        for backend in &offer.backends {
            let Some(runtime) = backend.get("id").and_then(Value::as_str) else {
                continue;
            };
            let place = place_of(offer, runtime, backend);
            catalogued.push(chooser::backend_row(&place));
            if let Some(report) = place.report.as_ref().filter(|report| report.is_object()) {
                let age = capacity::Num::read(report.get("ageSeconds"));
                ages.push((place.key.clone(), age.map_or(Py::None, |age| age.py)));
                if report.get("pending") == Some(&Value::Bool(true)) {
                    pending.insert(place.key.clone());
                }
            }
            let available = backend.get("available") == Some(&Value::Bool(true));
            // Why it is not offered: as placement says it, and as the account lists it.
            let exclude = if !available {
                let reason = backend.get("reason").and_then(Value::as_str);
                Some((
                    match reason {
                        Some(r) => format!("MARS lists it unavailable: {r}"),
                        None => "MARS lists it unavailable".to_owned(),
                    },
                    format!(
                        "not available: {}",
                        reason.unwrap_or("MARS lists it unavailable")
                    ),
                ))
            } else if backend.get("authenticated") == Some(&Value::Bool(false)) {
                let why = "the runtime is not signed in, by MARS's own report";
                Some((why.to_owned(), why.to_owned()))
            } else if backend.get("authenticated") != Some(&Value::Bool(true))
                && request
                    .auth_holds
                    .iter()
                    .any(|hold| hold.node == offer.node && hold.runtime == runtime)
            {
                // HELD UNTIL READINESS CHANGES, NAMED OR NOT: the last run here ended on MARS's
                // own authentication failure. A named runtime is refused with this reason, never
                // started to fail the same way and never replaced by another. The hold ends with a
                // later success, its cooldown, or the runtime reporting itself signed in.
                let why = format!(
                    "a recorded authentication failure holds this runtime on node {}",
                    offer.node
                );
                Some((why.clone(), why))
            } else {
                None
            };
            if let Some((why, listed)) = exclude {
                let another = available
                    && request
                        .runtime
                        .as_deref()
                        .is_some_and(|asked| asked != runtime);
                considered.push(Considered {
                    node: offer.node.clone(),
                    runtime: runtime.to_owned(),
                    outcome: "excluded",
                    why: if another {
                        "a different runtime was named".to_owned()
                    } else {
                        why
                    },
                    capacity: view_of(&place, None, &request.holds, now).state.word(),
                });
                unlisted.push(chooser::excluded_row(&place, None, &listed));
                continue;
            }
            places.push(place);
            generations.push(offer.generation);
        }
    }
    Ok(Offered {
        fixed_node,
        considered,
        places,
        generations,
        unlisted,
        catalogued,
        ages,
        pending,
    })
}

fn select_with(
    offers: &[NodeOffer],
    request: &Request,
    memory: &mut chooser::Memory,
) -> Result<Decision, String> {
    let began = Instant::now();
    let now = epoch();
    let held = with_policy(offers, request, now);
    let request = &*held;
    let Offered {
        fixed_node,
        mut considered,
        places,
        generations,
        unlisted,
        catalogued,
        ages,
        pending,
    } = offered(offers, request, now)?;

    // Whether anything offered may take the work at all: the named runtime where one is named,
    // lacking nothing the work requires.
    let mut blocked = BTreeSet::new();
    // A name no runtime can declare may still be one a node declares (`--capability`): then it
    // blocks only the places of nodes that do not declare it.
    let node_declared: BTreeSet<String> = offers.iter().flat_map(node_capabilities).collect();
    for (index, place) in places.iter().enumerate() {
        for (name, verdict, _) in
            chooser::eligibility(&place.backend, &place.runtime, &request.requires)
        {
            if chooser::blocks(&name, verdict) {
                if !chooser::KNOWN_CAPABILITIES.contains(&name.as_str())
                    && !lacks(&place.backend, &name)
                    && !node_declared.contains(&name)
                {
                    return Err(format!(
                        "{name:?} is not a capability any runtime can declare"
                    ));
                }
                blocked.insert(index);
            }
        }
    }
    let wanted = |place: &Place| {
        request
            .runtime
            .as_deref()
            .is_none_or(|asked| asked == place.runtime)
    };
    if !places
        .iter()
        .enumerate()
        .any(|(index, place)| wanted(place) && !blocked.contains(&index))
    {
        for (index, place) in places.iter().enumerate() {
            if wanted(place) && blocked.contains(&index) {
                considered.push(Considered {
                    node: place.node.clone(),
                    runtime: place.runtime.clone(),
                    outcome: "excluded",
                    why: unmet(place, &request.requires),
                    capacity: view_of(place, None, &request.holds, now).state.word(),
                });
            }
        }
        return Err(refusal(&fixed_node, request, &considered));
    }

    // A name is a constraint, not permission to ask a provider for work it has already said it
    // cannot take. The policy reserve was removed above for an explicit runtime; anything still
    // exhausted here is an actual/provider limit, a recorded provider hold, or a
    // non-discretionary capacity-policy cap.
    if request.runtime.is_some()
        && !places.iter().enumerate().any(|(index, place)| {
            wanted(place)
                && !blocked.contains(&index)
                && view_of(place, request.model.as_deref(), &request.holds, now).state
                    != State::Exhausted
        })
    {
        for (index, place) in places.iter().enumerate() {
            if wanted(place) && !blocked.contains(&index) {
                let view = view_of(place, request.model.as_deref(), &request.holds, now);
                considered.push(Considered {
                    node: place.node.clone(),
                    runtime: place.runtime.clone(),
                    outcome: "excluded",
                    why: view.why,
                    capacity: view.state.word(),
                });
            }
        }
        return Err(refusal(&fixed_node, request, &considered));
    }

    // The place a held handle runs on. One not offered now is still named, so the account says it
    // was not continued; one whose node has since reconnected is not that handle's place.
    let continuing = request.prefer.as_ref().and_then(|prefer| {
        let offered = places
            .iter()
            .zip(&generations)
            .find(|(place, _)| place.node == prefer.node && place.runtime == prefer.runtime);
        match offered {
            Some((place, generation)) => {
                (*generation == prefer.generation).then(|| place.key.clone())
            }
            None => Some(chooser::key_of(&prefer.node, &prefer.runtime)),
        }
    });
    let mut weighed = request.considered.clone();
    let mut native = Vec::new();
    let mut preferred_used = false;
    let mut runtime = request.runtime.clone();
    let review = request.review.as_ref();
    let mut yielded = review.is_some_and(|review| review.yielded);
    if let (None, Some(preferred)) = (&request.runtime, &request.preferred_runtime) {
        // A PREFERENCE, judged by whether it could take the work now (`execution_usable`).
        match chooser::usable(&places, preferred, &asking(request, None, None, &[]), now)? {
            // A default that is the reviewed work's runtime yields to independent review.
            None if review.is_some_and(|review| {
                review.yields && review.author.as_deref() == Some(preferred.as_str())
            }) =>
            {
                yielded = true;
            }
            None => {
                runtime = Some(preferred.clone());
                preferred_used = true;
                native.push(format!(
                    "participant default {preferred} is eligible and has capacity, so it binds"
                ));
                if request.avoid_runtime.as_deref() == Some(preferred) {
                    native.push(format!(
                        "review runtime {preferred} could not be avoided; the participant \
                         default is kept"
                    ));
                }
            }
            Some(why) => {
                weighed.push(format!(
                    "participant default {preferred} not used: {why}; selection fell through"
                ));
                native.push(format!(
                    "participant default {preferred} could not take this work now; selection \
                     fell through"
                ));
            }
        }
    }
    let mut disclosed = None;
    if let Some(review) = review {
        weighed.push(review.said.clone());
        let author = review.author.as_deref();
        if yielded && let Some(author) = author {
            weighed.push(format!(
                "the participant's default {author} yields: the reviewed work ran on {author}"
            ));
        }
        // A runtime that stays fixed: named, continued, reassigned, or a default that bound.
        if let (Some(fixed), Some(author)) = (runtime.as_deref(), author) {
            let source = if preferred_used {
                Some("participant-default")
            } else {
                review.source.as_deref()
            };
            let said = if fixed == author {
                let said = format!(
                    "runtime {fixed} is fixed ({}) and is the runtime the reviewed work ran on, \
                     so this review is not independent by runtime",
                    source.unwrap_or("named")
                );
                disclosed = Some(said.clone());
                said
            } else {
                format!(
                    "runtime {fixed} is fixed ({}), so independence by runtime was not applied \
                     over it",
                    source.unwrap_or("None")
                )
            };
            weighed.push(said);
        }
    }
    let chosen = chooser::choose(
        &places,
        unlisted,
        &asking(request, runtime.as_deref(), continuing.as_deref(), &weighed),
        memory,
        now,
    )?;
    let mut account = chosen.inputs.clone();
    // What a fixed runtime costs the review, beside what selection itself discloses.
    if let Some(said) = disclosed {
        let mut all = account
            .get("disclosed")
            .and_then(Py::as_list)
            .map(<[Py]>::to_vec)
            .unwrap_or_default();
        if !all.iter().any(|held| held.as_str() == Some(said.as_str())) {
            all.push(Py::Str(said));
            account.set("disclosed", Py::List(all));
        }
    }
    account.set("backends", Py::List(catalogued));
    let held = account
        .get("capacity_age")
        .and_then(|age| age.get("held_s"))
        .cloned()
        .unwrap_or(Py::None);
    account.set(
        "capacity_age",
        pyjson::dict([
            ("held_s", held),
            ("mars_age_s", Py::Dict(ages)),
            (
                "pending",
                Py::List(pending.into_iter().map(Py::Str).collect()),
            ),
        ]),
    );
    account.set(
        "timing",
        pyjson::dict([
            // Selection spends nothing on either: each node's MARS is asked before it
            // (`timing.steps.offers_read`).
            ("backends_ms", Py::Float(0.0)),
            ("capacity_ms", Py::Float(0.0)),
            (
                "total_ms",
                Py::Float((began.elapsed().as_secs_f64() * 10_000.0).round() / 10.0),
            ),
        ]),
    );

    let selected = &places[chosen.place];
    let excluded: Vec<&str> = account
        .get("excluded")
        .and_then(Py::as_list)
        .into_iter()
        .flatten()
        .filter_map(Py::as_str)
        .collect();
    for (index, place) in places.iter().enumerate() {
        let view = view_of(place, request.model.as_deref(), &request.holds, now);
        let (outcome, why) = if index == chosen.place {
            (
                "selected",
                "chosen by native node-then-runtime placement".to_owned(),
            )
        } else if runtime
            .as_deref()
            .is_some_and(|asked| asked != place.runtime)
        {
            ("excluded", "a different runtime was named".to_owned())
        } else if blocked.contains(&index) {
            (
                "excluded",
                "the runtime does not meet every required capability".to_owned(),
            )
        } else if excluded.contains(&place.key.as_str()) {
            let hold = request
                .holds
                .iter()
                .find(|hold| hold.runtime == place.runtime && view.why.contains(&hold.why));
            let why = if NAMED_ONLY.contains(&place.runtime.as_str()) {
                "this runtime runs only when named".to_owned()
            } else if let Some(hold) = hold {
                format!(
                    "a recorded quota failure holds this runtime or named model: {}",
                    hold.why
                )
            } else if view.state == State::Exhausted {
                view.why.clone()
            } else {
                "review separation: the reviewed work ran on this runtime".to_owned()
            };
            ("excluded", why)
        } else {
            (
                "deferred",
                "another eligible placement was chosen".to_owned(),
            )
        };
        considered.push(Considered {
            node: place.node.clone(),
            runtime: place.runtime.clone(),
            outcome,
            why,
            capacity: view.state.word(),
        });
    }

    // The node-then-runtime facts first, then the selector's own account.
    let mut because = vec![format!(
        "execution node {} chosen before its runtime",
        selected.node
    )];
    because.extend(native);
    if let Some(avoid) = request.avoid_runtime.as_deref()
        && runtime.is_none()
        && places.iter().any(|place| place.runtime == avoid)
    {
        because.push(if selected.runtime == avoid {
            format!(
                "review runtime {avoid} could not be avoided; no other eligible placement exists"
            )
        } else {
            format!("review separation avoided runtime {avoid}, which authored the reviewed work")
        });
    }
    if continuing.as_deref() == Some(selected.key.as_str()) {
        because.push(format!(
            "continued on execution node {} runtime {}",
            selected.node, selected.runtime
        ));
    }
    because.extend(chosen.because.iter().cloned());
    let picked = chosen.picked.as_ref();
    let node_facts = placed_node(offers, &selected.node);
    Ok(Decision {
        node_facts,
        placement: Placement {
            node: selected.node.clone(),
            runtime: selected.runtime.clone(),
            generation: generations[chosen.place],
        },
        considered,
        because,
        preferred_runtime: request.preferred_runtime.clone(),
        preferred_used,
        model: Some(model::Decision {
            model: chosen.model.clone(),
            effort: chosen.effort.clone(),
            effective_model: chosen.effective_model.clone(),
            selected_effort: chosen.effort.clone(),
            attempt: chosen.attempt.then_some("unverified"),
            exploratory: chosen.exploratory,
            effort_floor_unverified: chosen.effort_floor_unverified,
            verdict: picked.map(|row| row.verdict.clone()),
            by: picked.and_then(|row| row.by.clone()),
            statement: picked.and_then(|row| row.statement.clone()),
            why: chosen.why.clone(),
            rank: picked
                .map(model::Judged::rank)
                .unwrap_or((u8::MAX, i8::MAX, true, usize::MAX)),
        }),
        account,
    })
}

/// What the chooser is asked, from the placement request.
fn asking<'a>(
    request: &'a Request,
    runtime: Option<&'a str>,
    prefer: Option<&'a str>,
    considered: &'a [String],
) -> chooser::Asked<'a> {
    chooser::Asked {
        difficulty: chooser::ORDINARY,
        runtime,
        model: request.model.as_deref(),
        effort: request.effort.as_deref(),
        requires: &request.requires,
        avoid: request.avoid_runtime.as_deref(),
        considered,
        prefer,
        holds: &request.holds,
        need: request.need.as_ref(),
        tier: request.tier.as_deref(),
        tier_sources: &request.tier_sources,
        requirements: request.requirements.as_ref(),
        exploratory: request.exploratory,
        standing: &request.standing,
        evidence: request.evidence.as_ref(),
    }
}

fn lacks(backend: &Value, name: &str) -> bool {
    match backend.get("lacks") {
        Some(Value::Object(items)) => items.contains_key(name),
        Some(Value::Array(items)) => items.iter().any(|item| item.as_str() == Some(name)),
        _ => false,
    }
}

/// Why nothing offered may take the work, per node and runtime.
fn refusal(fixed_node: &Option<String>, request: &Request, considered: &[Considered]) -> String {
    let base = match (fixed_node, &request.runtime) {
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
    for item in considered {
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
        return base;
    }
    format!("{base}: {}", reasons.join("; "))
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

    /// R1.1 (owner, 2026-12-04): work whose consent asks or refuses requires
    /// `enforce_consent`, which a runtime lacks when MARS reports tools of its own that run
    /// with no permission request. Read from the reported capability, never the runtime's
    /// name: automatic selection passes it over, a named one is refused with the reason, and
    /// work that asks nothing may still go to it.
    #[test]
    fn work_whose_consent_asks_never_goes_to_a_runtime_that_runs_tools_unasked() {
        let unasked = json!({"capabilities": {"permission_enforcement": {
            "state": "supported", "kind": "pre-turn",
            "unasked": [{"tool": "search_web", "does": "searches the web", "evidence": "live"}]}}});
        let offers = vec![offer(
            "local",
            1,
            json!([{"id": "webby", "available": true, "contract": unasked.clone()},
                   {"id": "codex", "available": true, "contract": reports_none()}]),
            json!({"webby": {"state": "available"}, "codex": {"state": "available"}}),
        )];
        let asks = vec!["enforce_consent".to_owned()];
        // automatic: never the runtime that runs tools unasked, whatever the order
        let got = select(
            &offers,
            &Request {
                requires: asks.clone(),
                ..Request::default()
            },
        )
        .unwrap();
        assert_eq!(got.placement.runtime, "codex");
        // named: refused, saying what it runs unasked
        let refused = select(
            &offers,
            &Request {
                runtime: Some("webby".into()),
                requires: asks.clone(),
                ..Request::default()
            },
        )
        .unwrap_err();
        assert!(
            refused.contains("search_web") && refused.contains("enforce_consent"),
            "{refused}"
        );
        assert!(
            declines(
                &offers,
                "webby",
                &Request {
                    requires: asks.clone(),
                    ..Request::default()
                },
                0.0
            )
            .is_some_and(|why| why.contains("search_web"))
        );
        assert!(
            declines(
                &offers,
                "codex",
                &Request {
                    requires: asks,
                    ..Request::default()
                },
                0.0
            )
            .is_none()
        );
        // a declaration never outweighs what MARS reports it runs unasked
        let declared = vec![offer(
            "local",
            1,
            json!([{"id": "webby", "available": true, "contract": unasked,
                    "capabilities": ["enforce_consent"]}]),
            json!({"webby": {"state": "available"}}),
        )];
        assert!(
            select(
                &declared,
                &Request {
                    requires: vec!["enforce_consent".into()],
                    ..Request::default()
                }
            )
            .is_err()
        );
        // work that asks nothing may still be named there
        let got = select(
            &offers,
            &Request {
                runtime: Some("webby".into()),
                ..Request::default()
            },
        )
        .unwrap();
        assert_eq!(got.placement.runtime, "webby");
    }

    /// A contract reporting that the runtime runs nothing unasked (`unasked: []`).
    fn reports_none() -> Value {
        json!({"capabilities": {"permission_enforcement": {
            "state": "supported", "kind": "forwarded", "unasked": []}}})
    }

    /// N3 (rev2 on R1.1, 2026-12-04): a node whose MARS predates the enforcement report says
    /// nothing about what its runtimes run unasked. That is not known to enforce, never held:
    /// work whose consent asks is passed over there (automatic) or refused naming why (named),
    /// whatever the runtime declares; work that asks nothing may still go there.
    #[test]
    fn a_runtime_whose_mars_does_not_report_enforcement_is_not_known_to_enforce_consent() {
        let offers = vec![
            // an older MARS: no permission_enforcement at all, or one without `unasked`
            offer(
                "node-old",
                1,
                json!([{"id": "claude", "available": true, "capabilities": ["enforce_consent"]},
                       {"id": "codex", "available": true, "contract": {"capabilities": {
                           "permission_enforcement": {"state": "supported", "kind": "forwarded"}}}}]),
                json!({"claude": {"state": "available"}, "codex": {"state": "available"}}),
            ),
            offer(
                "node-new",
                2,
                json!([{"id": "codex", "available": true, "contract": reports_none()}]),
                json!({"codex": {"state": "available"}}),
            ),
        ];
        let asks = || Request {
            requires: vec!["enforce_consent".into()],
            ..Request::default()
        };
        // automatic: only the node whose MARS reports it
        let got = select(&offers, &asks()).unwrap();
        assert_eq!(
            (got.placement.node.as_str(), got.placement.runtime.as_str()),
            ("node-new", "codex")
        );
        // named on the old node: refused, saying the report is missing
        for runtime in ["claude", "codex"] {
            let refused = select(
                &offers,
                &Request {
                    node: Some("node-old".into()),
                    runtime: Some(runtime.into()),
                    ..asks()
                },
            )
            .unwrap_err();
            assert!(
                refused.contains("does not report")
                    && refused.contains("permission_enforcement.unasked")
                    && refused.contains("not known to enforce"),
                "{runtime}: {refused}"
            );
        }
        let old_only = vec![offers[0].clone()];
        assert!(
            declines(&old_only, "claude", &asks(), 0.0)
                .is_some_and(|why| why.contains("does not report"))
        );
        assert!(declines(&offers, "codex", &asks(), 0.0).is_none());
        // work that asks nothing may still go to the old node
        let got = select(
            &offers,
            &Request {
                node: Some("node-old".into()),
                runtime: Some("claude".into()),
                ..Request::default()
            },
        )
        .unwrap();
        assert_eq!(got.placement.node, "node-old");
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
    fn actual_exhaustion_refuses_an_automatic_or_explicit_runtime() {
        let offers = vec![offer(
            "node-a",
            1,
            json!([{"id": "codex", "available": true}]),
            json!({"codex": {"windows": [{"label": "five_hour", "usedFraction": 1.0}]}}),
        )];
        assert!(
            select(&offers, &Request::default())
                .unwrap_err()
                .contains("exhausted")
        );
        let error = select(
            &offers,
            &Request {
                runtime: Some("codex".into()),
                ..Request::default()
            },
        )
        .unwrap_err();
        assert!(error.contains("exhausted"), "{error}");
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
                "claude": {"windows": [{"label": "five_hour", "usedFraction": 1.0}]},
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
    fn an_automatic_continuation_reassigns_when_its_previous_runtime_is_exhausted() {
        let offers = vec![offer(
            "node-a",
            1,
            json!([
                {"id": "claude", "available": true},
                {"id": "codex", "available": true}
            ]),
            json!({
                "claude": {"state": "available"},
                "codex": {"windows": [{"label": "five_hour", "usedFraction": 1.0}]}
            }),
        )];
        let got = select(
            &offers,
            &Request {
                prefer: Some(Placement {
                    node: "node-a".into(),
                    runtime: "codex".into(),
                    generation: 1,
                }),
                ..Request::default()
            },
        )
        .unwrap();
        assert_eq!(got.placement.runtime, "claude");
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
                json!({"codex": {"windows": [{"label": "weekly", "usedFraction": 1.0,
                    "resetsAt": future, "group": null}]}}),
            ),
            offer(
                "node-open",
                2,
                json!([{"id": "codex", "available": true}]),
                json!({"codex": {"windows": [{"label": "weekly", "usedFraction": 0.4,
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
                {"label": "weekly", "usedFraction": 1.0, "resetsAt": future, "group": "pro"},
                {"label": "weekly", "usedFraction": 0.2, "resetsAt": future, "group": "flash"}
            ]}}),
        );
        let place = place_of(&grouped, "antigravity", &grouped.backends[0]);
        assert_eq!(
            view_of(&place, None, &[], future - 3600.0).state,
            State::Available
        );
    }

    #[test]
    fn a_recorded_provider_quota_hold_refuses_an_explicit_runtime() {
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
        let error = select(
            &offers,
            &Request {
                runtime: Some("claude".into()),
                holds: vec![held],
                ..Request::default()
            },
        )
        .unwrap_err();
        assert!(error.contains("held"), "{error}");
    }

    #[test]
    fn explicit_runtime_overrides_only_the_discretionary_reserve() {
        let offers = vec![offer(
            "node-a",
            1,
            json!([{"id": "codex", "available": true}]),
            json!({"codex": {"windows": [{"label": "weekly", "usedFraction": 0.95,
                "windowSeconds": 604800, "resetsAt": epoch() + 3600.0}]}}),
        )];
        let reserve =
            super::super::capacity_policy::Policy::parse(&json!({"reserve": {"codex": 0.1}}))
                .unwrap();
        assert!(
            select(
                &offers,
                &Request {
                    capacity_policy: Some(reserve.clone()),
                    ..Request::default()
                },
            )
            .is_err(),
            "automatic selection keeps the discretionary reserve"
        );
        let named = select(
            &offers,
            &Request {
                runtime: Some("codex".into()),
                capacity_policy: Some(reserve),
                ..Request::default()
            },
        )
        .unwrap();
        assert_eq!(named.placement.runtime, "codex");

        let capped =
            super::super::capacity_policy::Policy::parse(&json!({"concurrency": {"total": 1}}))
                .unwrap();
        let error = select(
            &offers,
            &Request {
                runtime: Some("codex".into()),
                capacity_policy: Some(capped),
                live: vec![super::super::capacity_policy::Live {
                    runtime: "claude".into(),
                    node: "local".into(),
                    names: Vec::new(),
                }],
                ..Request::default()
            },
        )
        .unwrap_err();
        assert!(
            error.contains("at most 1 runs at once across all Work"),
            "{error}"
        );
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
        assert!(
            err.contains("codex on node node-devbox: MARS lists it unavailable: process stopped")
        );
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
        offer.facts = Some(
            json!({"label": label, "flavour": "posix", "commit": super::super::build_commit()}),
        );
        offer
    }

    /// Owner direction 2026-12-03 16:10 (process placement): a node at the owner's node cap takes
    /// nothing more now, and the work goes to another node; with every node at its cap nothing is
    /// placed.
    #[test]
    fn a_node_at_its_cap_takes_nothing_more_and_work_goes_elsewhere() {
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
        let policy = super::super::capacity_policy::Policy::parse(
            &json!({"concurrency": {"nodes": {"local": 1}}}),
        )
        .unwrap();
        let running = super::super::capacity_policy::Live {
            runtime: "claude".into(),
            node: "local".into(),
            names: Vec::new(),
        };
        let asked = Request {
            capacity_policy: Some(policy.clone()),
            live: vec![running.clone()],
            ..Request::default()
        };
        let got = select(&offers, &asked).unwrap();
        assert_eq!(got.placement.node, "node-devbox");
        assert!(got.considered.iter().any(|c| {
            c.node == "local"
                && c.outcome == "excluded"
                && c.why
                    .contains("at most 1 runs at once on execution node local")
        }));
        // Under the cap, local is offered as before.
        let free = Request {
            capacity_policy: Some(policy),
            ..Request::default()
        };
        assert!(select(&offers, &free).is_ok());
        assert!(
            select(&offers[..1], &asked).is_err(),
            "local alone, at its cap: nothing placed"
        );
    }

    /// accept6 D8: a linked node still on an older release (its hello names another commit, or is
    /// from before hellos carried one) is offered no work, and a request naming it is refused with
    /// the reason; a node of this server's release is placed as before.
    #[test]
    fn a_node_of_another_release_is_offered_nothing_and_says_why() {
        let ours = super::super::build_commit().expect("the test build knows its commit");
        let hello = |commit: Option<&str>| {
            let mut facts = json!({"label": "legion", "flavour": "windows", "build": "0.1.0"});
            if let Some(commit) = commit {
                facts["commit"] = json!(commit);
            }
            facts
        };
        let node = |facts: Value| {
            let mut node = offer(
                "node-legion",
                2,
                json!([{"id": "claude", "available": true}]),
                json!({"claude": {"state": "available"}}),
            );
            node.facts = Some(facts);
            node
        };
        let local = offer(
            "local",
            1,
            json!([{"id": "claude", "available": true}]),
            json!({"claude": {"state": "available"}}),
        );
        let other = "0".repeat(40);
        for (facts, words) in [
            (
                hello(Some(&other)),
                "runs build 000000000000 but this server is build",
            ),
            (
                hello(None),
                "runs an older build that does not report its commit",
            ),
        ] {
            let offers = vec![local.clone(), node(facts)];
            // Not chosen automatically: the local runtime takes it, the account saying why not there.
            let got = select(&offers, &Request::default()).unwrap();
            assert_eq!(got.placement.node, "local");
            assert!(got.considered.iter().any(|c| c.node == "node-legion"
                && c.outcome == "excluded"
                && c.why.contains(words)
                && c.why.contains("update the node's binaries")));
            // With nothing else to take it, the work is refused with the reason, not run there.
            let why = select(&offers[1..], &Request::default()).unwrap_err();
            assert!(
                why.contains(words) && why.contains("update the node's binaries"),
                "{why}"
            );
            // Named (by id or label): refused with the reason, never run there.
            for named in ["node-legion", "legion"] {
                let why = select(
                    &offers,
                    &Request {
                        node: Some(named.into()),
                        ..Request::default()
                    },
                )
                .unwrap_err();
                assert!(
                    why.contains(words) && why.contains("update the node's binaries"),
                    "{why}"
                );
            }
            // Asked directly for the node's runtime, as `Mars::place` does: refused too.
            assert!(offers[1].place("claude").unwrap_err().contains(words));
            // And `execution_usable` says it cannot take the work there.
            assert!(declines(&offers[1..], "claude", &Request::default(), epoch()).is_some());
        }
        // The same release (case aside) is placed there as before.
        let same = vec![local.clone(), node(hello(Some(&ours.to_ascii_uppercase())))];
        let named = Request {
            node: Some("legion".into()),
            ..Request::default()
        };
        assert_eq!(select(&same, &named).unwrap().placement.node, "node-legion");
        assert_eq!(same[1].place("claude").unwrap().node, "node-legion");
    }

    /// A requirement a node declares (`--capability build:rust`) places the work only there.
    #[test]
    fn a_requirement_a_node_declares_is_placed_only_on_that_node() {
        let mut devbox = offer(
            "node-devbox",
            2,
            json!([{"id": "claude", "available": true, "capabilities": ["call_mentis_tools"]}]),
            json!({"claude": {"state": "available"}}),
        );
        devbox.facts = Some(
            json!({"flavour": "posix", "capabilities": ["build:rust", "repo:mentis"],
            "commit": super::super::build_commit()}),
        );
        let offers = vec![
            offer(
                "local",
                1,
                json!([{"id": "claude", "available": true, "capabilities": ["call_mentis_tools"]}]),
                json!({"claude": {"state": "available"}}),
            ),
            devbox,
        ];
        assert_eq!(
            node_capabilities(&offers[1]),
            vec!["build:rust".to_owned(), "repo:mentis".to_owned()]
        );
        for _ in 0..3 {
            let got = select(
                &offers,
                &Request {
                    requires: vec!["build:rust".into()],
                    ..Request::default()
                },
            )
            .unwrap();
            assert_eq!(got.placement.node, "node-devbox", "{:?}", got.because);
        }
        assert!(
            select(
                &offers[..1],
                &Request {
                    requires: vec!["build:rust".into()],
                    ..Request::default()
                },
            )
            .is_err(),
            "no node declares it: nothing placed"
        );
        assert_eq!(
            super::super::node::capabilities(vec!["build:rust".into(), "build:rust".into()])
                .unwrap(),
            vec!["build:rust".to_owned()]
        );
        assert!(super::super::node::capabilities(vec!["has space".into()]).is_err());
        for name in chooser::KNOWN_CAPABILITIES {
            assert!(
                super::super::node::capabilities(vec![name.into()]).is_err(),
                "{name}: a node declared a runtime capability"
            );
        }
    }

    /// accept6 D5: a delegation that declares its repository and names a runtime was placed on a
    /// linked node that does not hold that directory (and continued there), so the start was
    /// refused although this machine's runtime could run it. Only a node holding the repository is
    /// offered; a named node without it is refused with that reason, before anything starts.
    #[test]
    fn a_declared_repository_places_the_work_only_where_the_repository_is() {
        let here = std::env::temp_dir();
        let repository = here.to_string_lossy().into_owned();
        let mut legion = offer(
            "node-legion",
            2,
            json!([{"id": "codex", "available": true, "capabilities": ["write_unattended"]}]),
            json!({"codex": {"state": "available"}}),
        );
        legion.facts = Some(json!({
            "flavour": "windows",
            "workspaces": [r"Q:\MentisTest\node-test\workspace"],
            "commit": super::super::build_commit(),
        }));
        let offers = vec![
            offer(
                "local",
                1,
                json!([{"id": "codex", "available": true, "capabilities": ["write_unattended"]}]),
                json!({"codex": {"state": "available"}}),
            ),
            legion.clone(),
        ];
        // The continued placement (the retry's) and the plain selection both go where it is.
        for prefer in [
            None,
            Some(Placement {
                node: "node-legion".into(),
                generation: 2,
                runtime: "codex".into(),
            }),
        ] {
            for _ in 0..3 {
                let got = select(
                    &offers,
                    &Request {
                        runtime: Some("codex".into()),
                        repository: Some(repository.clone()),
                        prefer: prefer.clone(),
                        ..Request::default()
                    },
                )
                .unwrap();
                assert_eq!(got.placement.node, "local", "{:?}", got.because);
            }
        }
        // A repository within the node's declared workspace goes to the node that holds it.
        let on_node = r"Q:\MentisTest\node-test\workspace\repo".to_owned();
        let got = select(
            &offers,
            &Request {
                runtime: Some("codex".into()),
                repository: Some(on_node.clone()),
                ..Request::default()
            },
        )
        .unwrap();
        assert_eq!(got.placement.node, "node-legion", "{:?}", got.because);
        // A named node without the repository is refused with the reason, not started.
        let refused = select(
            &offers,
            &Request {
                node: Some("node-legion".into()),
                runtime: Some("codex".into()),
                repository: Some(repository.clone()),
                ..Request::default()
            },
        )
        .unwrap_err();
        // The node's own reason names the directory: outside its declared workspaces (or, where
        // this machine's temporary directory is not a Windows path, not one of its paths at all).
        assert!(
            refused.contains("node node-legion: ") && refused.contains(&format!("{repository:?}")),
            "{refused}"
        );
        // No node holds it: refused, each node's reason said.
        let refused = select(
            &[legion],
            &Request {
                runtime: Some("codex".into()),
                repository: Some(repository.clone()),
                ..Request::default()
            },
        )
        .unwrap_err();
        assert!(refused.contains(&format!("{repository:?}")), "{refused}");
        // Without a declared repository, placement is unchanged (the node's own workspace).
        let got = select(
            &offers[1..],
            &Request {
                runtime: Some("codex".into()),
                ..Request::default()
            },
        )
        .unwrap();
        assert_eq!(got.placement.node, "node-legion");
    }

    /// distaccept F9: a request whose task consent approves a workspace on this machine was placed
    /// on a linked node (preferred by continuity or capacity) that does not have that directory;
    /// the node's MARS refused the session ("a consent workspace must be an existing absolute
    /// directory"), so every such run failed before start while a node was linked. Only a node
    /// holding every consent workspace is offered; a named node without one is refused with that
    /// reason, before anything starts.
    #[test]
    fn a_continuation_is_kept_on_the_node_its_work_ran_on() {
        let both = |node: &str| {
            offer(
                node,
                1,
                json!([{"id": "claude", "available": true, "capabilities": ["write_unattended"]}]),
                json!({"claude": {"state": "available"}}),
            )
        };
        let offers = vec![both("local"), both("node-legion")];
        let kept = |node: &str| WorkNode {
            node: node.into(),
            why: format!("the Work this continues last ran on execution node {node}"),
        };
        // Preferred elsewhere or not: only the Work's node is offered, the other says why.
        for prefer in [
            None,
            Some(Placement {
                node: "local".into(),
                generation: 1,
                runtime: "claude".into(),
            }),
        ] {
            let got = select(
                &offers,
                &Request {
                    work_node: Some(kept("node-legion")),
                    prefer,
                    ..Request::default()
                },
            )
            .unwrap();
            assert_eq!(got.placement.node, "node-legion", "{:?}", got.because);
            assert!(got.considered.iter().any(|c| c.node == "local"
                && c.outcome == "excluded"
                && c.why == "the Work this continues last ran on execution node node-legion"));
        }
        // Its node gone: refused with the reason, never started on another node.
        let refused = select(
            &offers,
            &Request {
                work_node: Some(kept("node-gone")),
                ..Request::default()
            },
        )
        .unwrap_err();
        assert_eq!(
            refused,
            "the Work this continues last ran on execution node node-gone; execution node \
             node-gone is not linked to this server now, so it is not started elsewhere (name a \
             node or a repository to place it there)"
        );
        // A node the request names itself is that node, whatever the Work's.
        let named = select(
            &offers,
            &Request {
                node: Some("local".into()),
                work_node: Some(kept("node-gone")),
                ..Request::default()
            },
        )
        .unwrap();
        assert_eq!(named.placement.node, "local");
    }

    #[test]
    fn consent_workspaces_place_the_work_only_where_they_are() {
        let here = std::env::temp_dir().to_string_lossy().into_owned();
        let mut legion = offer(
            "node-legion",
            2,
            json!([{"id": "claude", "available": true, "capabilities": ["write_unattended"]}]),
            json!({"claude": {"state": "available"}}),
        );
        legion.facts = Some(json!({
            "flavour": "windows",
            "workspaces": [r"Q:\MentisTest\node-test\workspace"],
            "commit": super::super::build_commit(),
        }));
        let offers = vec![
            offer(
                "local",
                1,
                json!([{"id": "claude", "available": true, "capabilities": ["write_unattended"]}]),
                json!({"claude": {"state": "available"}}),
            ),
            legion.clone(),
        ];
        for prefer in [
            None,
            Some(Placement {
                node: "node-legion".into(),
                generation: 2,
                runtime: "claude".into(),
            }),
        ] {
            for runtime in [None, Some("claude".to_owned())] {
                let got = select(
                    &offers,
                    &Request {
                        runtime: runtime.clone(),
                        consent_workspaces: vec![here.clone()],
                        prefer: prefer.clone(),
                        ..Request::default()
                    },
                )
                .unwrap();
                assert_eq!(got.placement.node, "local", "{:?}", got.because);
            }
        }
        // A consent workspace within the node's declared workspace goes to that node.
        let on_node = r"Q:\MentisTest\node-test\workspace\repo".to_owned();
        let got = select(
            &offers,
            &Request {
                runtime: Some("claude".into()),
                consent_workspaces: vec![on_node],
                ..Request::default()
            },
        )
        .unwrap();
        assert_eq!(got.placement.node, "node-legion", "{:?}", got.because);
        // A named node without it is refused with the node's reason naming the directory.
        let refused = select(
            &offers,
            &Request {
                node: Some("node-legion".into()),
                runtime: Some("claude".into()),
                consent_workspaces: vec![here.clone()],
                ..Request::default()
            },
        )
        .unwrap_err();
        assert!(
            refused.contains("node node-legion: ") && refused.contains(&format!("{here:?}")),
            "{refused}"
        );
        // No consent workspace: placement unchanged (the node may be chosen).
        let got = select(
            &offers[1..],
            &Request {
                runtime: Some("claude".into()),
                ..Request::default()
            },
        )
        .unwrap();
        assert_eq!(got.placement.node, "node-legion");
    }

    /// rev2's probe (F1 on 5c4b6082): a node's declaration never stands in for what a RUNTIME
    /// declares, even when its hello carries one (a node of another build).
    #[test]
    fn a_node_cannot_declare_a_runtime_capability() {
        for name in ["isolate_from_machine_config", "write_unattended"] {
            let mut node = offer(
                "node-x",
                2,
                json!([{"id": "claude", "available": true, "capabilities": ["call_mentis_tools"]}]),
                json!({"claude": {"state": "available"}}),
            );
            node.facts = Some(
                json!({"capabilities": [name, "build:rust"], "commit": super::super::build_commit()}),
            );
            assert_eq!(node_capabilities(&node), vec!["build:rust".to_owned()]);
            let got = select(
                &[node],
                &Request {
                    requires: vec![name.into()],
                    ..Request::default()
                },
            );
            assert!(
                got.is_err(),
                "{name}: a runtime that does not declare it was placed because its node said so: {:?}",
                got.map(|g| g.placement.node)
            );
        }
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

    /// A machine is named the ways people and hosts write it, and the server's own machine by its
    /// host name; a linked node's label still wins, and an unknown name is still refused.
    #[test]
    fn a_node_is_named_by_its_machine_name_however_written_and_the_server_by_its_own() {
        let offers = vec![
            offer("local", 1, json!([]), json!({})),
            labelled(offer("node-legion", 2, json!([]), json!({})), "Brians_Legion"),
        ];
        for named in ["Brians_Legion", "brians-legion", "BRIANS_LEGION"] {
            assert_eq!(
                named_node_among(&offers, named, Some("Brians-PC")).unwrap(),
                "node-legion",
                "{named}"
            );
        }
        for named in ["brians-pc", "BRIANS_PC"] {
            assert_eq!(
                named_node_among(&offers, named, Some("Brians-PC")).unwrap(),
                "local",
                "{named}"
            );
        }
        // Without a host name of its own, the server's machine is named only `local`.
        assert!(named_node_among(&offers, "brians-pc", None)
            .unwrap_err()
            .contains("not linked to this server now"));
        // A linked node labelled like the server's own host keeps the name.
        let twin = vec![
            offer("local", 1, json!([]), json!({})),
            labelled(offer("node-devbox", 2, json!([]), json!({})), "devbox"),
        ];
        assert_eq!(named_node_among(&twin, "devbox", Some("devbox")).unwrap(), "node-devbox");
        assert!(named_node_among(&offers, "laptop", Some("Brians-PC")).is_err());
        assert!(named_node_among(&offers, " ", Some(" ")).is_err());
    }

    fn weekly(used: f64, resets_in: f64) -> Value {
        json!({"label": "seven_day", "usedFraction": used, "windowSeconds": 604_800,
               "resetsAt": epoch() + resets_in})
    }

    #[test]
    fn a_model_scoped_window_at_its_limit_keeps_that_model_off_the_runtime() {
        // Claude's own shape: a shared weekly window with room, a Fable-only one used up.
        let mut fable = weekly(1.0, 3_600.0);
        fable["group"] = json!("Fable");
        let offers = vec![offer(
            "local",
            1,
            json!([{"id": "claude", "available": true, "modelCatalogue": {"models": [
                {"id": "claude-fable-5", "quotaGroup": "Fable", "efforts": ["high"]},
                {"id": "claude-opus-5", "efforts": ["high"]}]}}]),
            json!({"claude": {"windows": [weekly(0.2, 90_000.0), fable]}}),
        )];
        let request = Request {
            need: Some(model::Need {
                level: "deep".into(),
                open: true,
                soft: false,
                sources: vec!["stated".into()],
            }),
            tier: Some("frontier".into()),
            standing: model::legacy_standing(),
            ..Request::default()
        };
        let got = select(&offers, &request).unwrap();
        assert_eq!(
            got.model.unwrap().model.as_deref(),
            Some("claude-opus-5"),
            "{:?}",
            got.because
        );
    }

    #[test]
    fn capacity_that_would_expire_unused_is_preferred_across_nodes() {
        // The same share left; the second node's window resets sooner.
        let offers = vec![
            offer(
                "node-a",
                1,
                json!([{"id": "codex", "available": true}]),
                json!({"codex": {"windows": [weekly(0.4, 500_000.0)]}}),
            ),
            offer(
                "node-b",
                2,
                json!([{"id": "claude", "available": true}]),
                json!({"claude": {"windows": [weekly(0.4, 50_000.0)]}}),
            ),
        ];
        let history = History::default();
        let got = history.select(&offers, &Request::default()).unwrap();
        assert_eq!(got.placement.node, "node-b");
        let because = got.because.join("; ");
        assert!(
            because.contains("would otherwise expire unused"),
            "{because}"
        );
        // Passed over twice with most of its budget left, the other is not passed over for good.
        let second = history.select(&offers, &Request::default()).unwrap();
        assert_eq!(second.placement.node, "node-b");
        let third = history.select(&offers, &Request::default()).unwrap();
        assert_eq!(third.placement.node, "node-a");
        assert!(third.because.join("; ").contains("anti-starvation guard"));
    }

    #[test]
    fn a_named_runtime_on_several_nodes_ages_no_starvation_count() {
        let offers = vec![
            offer(
                "node-a",
                1,
                json!([{"id": "codex", "available": true}]),
                json!({"codex": {"windows": [weekly(0.4, 500_000.0)]}}),
            ),
            offer(
                "node-b",
                2,
                json!([{"id": "codex", "available": true}]),
                json!({"codex": {"windows": [weekly(0.4, 50_000.0)]}}),
            ),
        ];
        let history = History::default();
        let named = Request {
            runtime: Some("codex".into()),
            ..Request::default()
        };
        for _ in 0..4 {
            assert_eq!(
                history.select(&offers, &named).unwrap().placement.node,
                "node-b"
            );
        }
        assert!(history.state.lock().unwrap().missed.is_empty());
    }

    #[test]
    fn exhaustion_is_refused_in_the_words_the_record_classifies_as_quota() {
        let offers = vec![offer(
            "local",
            1,
            json!([{"id": "codex", "available": true}]),
            json!({"codex": {"windows": [weekly(1.0, 7_230.0)]}}),
        )];
        let error = select(&offers, &Request::default()).unwrap_err();
        assert!(
            error.starts_with("every eligible runtime is exhausted: codex: exhausted"),
            "{error}"
        );
        assert!(
            error.contains("the soonest back is codex, in 2h 0m"),
            "{error}"
        );
    }
}
