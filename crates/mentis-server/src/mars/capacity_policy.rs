//! The owner's capacity policy for native runtime selection: a per-model WEIGHT inside a runtime's
//! shared quota window, a RESERVE of that window kept unused, and CONCURRENCY CAPS across all Work.
//!
//! The policy is the Brain's, not a file's: the owner records it as one operational act,
//! `capacity-policy-set` (`POST /api/capacity/policy`), and the latest such act by the owner is
//! the policy in force. With none recorded nothing here changes selection: the chooser sees
//! exactly the holds it saw before.
//!
//! What the policy says is judged in two places, and both are the same judgement ([`judge`]):
//! - at SELECTION, as holds laid beside the record's quota holds ([`holds`]), so the chooser passes
//!   over a runtime or model the policy does not admit now and says why in its own account, as it
//!   does for a quota hold; and
//! - at REGISTRATION of the run in this process (`Control::register_charged`), atomically under
//!   one lock, so two dispatches selected at once cannot both take the last place under a cap.
//!   A run refused there ends before it starts and its work stays open, as a quota refusal does.
//!
//! Weights: a run of `runtime/model` counts `weight` (default 1.0) against that runtime's
//! concurrency cap, and needs `reserve * weight` of the runtime's shared window still unused.
//! Counts: `total` caps live runs across all Work; `models` caps live runs of one `runtime/model`;
//! `nodes` caps live runs on one execution node (`local` is the server's own machine), so the
//! owner can keep the server's machine for light work and let other nodes take the rest.
//!
//! Pure: nothing here reads the record or asks MARS, starts anything or owns a timer. A reading
//! that established nothing about a window is not zero: no reserve is judged on it.

use std::collections::BTreeMap;

use mentis_record::pyjson::{self, Py};
use mentis_record::write::{Txn, WriteError};
use mentis_record::{Flow, Param};
use serde_json::{Map, Value, json};

use super::NodeOffer;
use super::capacity;
use super::quota::Hold;

/// The act that records the policy.
pub const ACT: &str = "capacity-policy-set";
/// The basis a policy hold carries in the selection account.
pub const BASIS: &str = "capacity-policy";
/// How long a policy hold stands. It is judged afresh at every dispatch; this only words it.
pub const HOLD_S: f64 = 60.0;
/// Bounds on what an owner may state, so a typo cannot make every runtime unusable silently.
pub const WEIGHT_MOST: f64 = 100.0;
pub const CAP_MOST: u64 = 1000;
pub const NAMES_MOST: usize = 200;

/// The newest policy act by the owner (index `idx_operational_act`, newest first, the first match).
pub const READ: &str = "SELECT id, detail FROM operational \
     WHERE act = 'capacity-policy-set' AND +actor = ?1 ORDER BY seq DESC LIMIT 1";
pub const READ_AT: &str = "SELECT id, detail, at FROM operational \
     WHERE act = 'capacity-policy-set' AND +actor = ?1 ORDER BY seq DESC LIMIT 1";
/// Every statement this module runs (planned by `tests/door_query_plans.rs`).
pub const STATEMENTS: [&str; 2] = [READ, READ_AT];
/// The owner the record names (`turns::OWNER`'s statement).
const OWNER: &str = crate::turns::OWNER;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Policy {
    /// The act it was read from, when it was read from the record.
    pub act: Option<String>,
    /// `runtime/model` -> weight.
    pub weights: BTreeMap<String, f64>,
    /// `runtime` -> fraction of its shared window kept unused.
    pub reserve: BTreeMap<String, f64>,
    /// Live runs across all Work.
    pub total: Option<u64>,
    /// `runtime` -> the most its live runs may weigh together.
    pub runtimes: BTreeMap<String, f64>,
    /// `runtime/model` -> the most live runs of it.
    pub models: BTreeMap<String, u64>,
    /// Weights the owner did NOT state, measured from recorded runs (evidsel (C); [`measure`]):
    /// never written, never shown as the owner's, consulted only where `weights` says nothing.
    pub measured: Measured,
    /// Execution node (`local`, or a `node-...` id) -> the most live runs on it.
    pub nodes: BTreeMap<String, u64>,
}

/// What recorded runs say a run of a `runtime/model` draws against its runtime's typical run, with
/// the basis in words: `work` for runs of the work being placed, `model` for any work.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Measured {
    pub work: BTreeMap<String, (f64, String)>,
    pub model: BTreeMap<String, (f64, String)>,
}

fn median(values: &mut [f64]) -> Option<f64> {
    if values.is_empty() {
        return None;
    }
    values.sort_by(f64::total_cmp);
    let mid = values.len() / 2;
    Some(if values.len().is_multiple_of(2) {
        (values[mid - 1] + values[mid]) / 2.0
    } else {
        values[mid]
    })
}

/// Measured weights (evidsel (C), LEARNING-FROM-WORK recommendation 8): for each runtime, its
/// reported unit (cost where at least `MIN_DRAWS` of its recent runs report one, else tokens), the
/// median of its recent runs in that unit, and for each model the median of its runs against it --
/// of the work being placed where there are `MIN_DRAWS` such runs, else of any work. Fewer runs
/// measure nothing, and the default (1.0) stands. A capacity input only: no quality is read.
pub fn measure(draws: &[mentis_ops::evidence::Draw]) -> Measured {
    use mentis_ops::evidence::MIN_DRAWS;
    let mut out = Measured::default();
    let mut runtimes: BTreeMap<&str, Vec<&mentis_ops::evidence::Draw>> = BTreeMap::new();
    for draw in draws {
        runtimes.entry(draw.runtime.as_str()).or_default().push(draw);
    }
    for (runtime, runs) in runtimes {
        let by_cost = runs.iter().filter(|d| d.cost.is_some()).count() >= MIN_DRAWS;
        let (unit, value): (&str, fn(&mentis_ops::evidence::Draw) -> Option<f64>) = if by_cost {
            ("reported cost", |d| d.cost)
        } else {
            ("reported tokens", |d| d.tokens)
        };
        let mut all: Vec<f64> = runs.iter().filter_map(|d| value(d)).collect();
        let n_all = all.len();
        if n_all < MIN_DRAWS {
            continue;
        }
        let Some(base) = median(&mut all).filter(|b| *b > 0.0) else {
            continue;
        };
        let mut models: Vec<&str> = runs.iter().filter_map(|d| d.model.as_deref()).collect();
        models.sort_unstable();
        models.dedup();
        for model in models {
            let of = |work: bool| -> Vec<f64> {
                runs.iter()
                    .filter(|d| d.model.as_deref() == Some(model) && (!work || d.comparable))
                    .filter_map(|d| value(d))
                    .collect()
            };
            for (work, slot) in [(true, &mut out.work), (false, &mut out.model)] {
                let mut mine = of(work);
                let n = mine.len();
                if n < MIN_DRAWS {
                    continue;
                }
                let Some(m) = median(&mut mine) else {
                    continue;
                };
                let w = ((m / base) * 100.0).round().clamp(1.0, WEIGHT_MOST * 100.0) / 100.0;
                slot.insert(
                    key(runtime, model),
                    (
                        w,
                        format!(
                            "measured: the median {unit} of {n} recent runs of {}{runtime}/{model}                              against {n_all} of {runtime}",
                            if work { "this kind of work on " } else { "" }
                        ),
                    ),
                );
            }
        }
    }
    out
}

/// One run this process holds live, as the policy counts it.
#[derive(Clone, Debug, PartialEq)]
pub struct Live {
    pub runtime: String,
    /// The execution node it runs on (`local` for the server's own).
    pub node: String,
    /// The names of the model it runs (id first, then aliases), where known: the selected model,
    /// else the runtime's default. Empty counts weight 1.0.
    pub names: Vec<String>,
}

fn key(runtime: &str, model: &str) -> String {
    format!("{runtime}/{model}")
}

fn name_ok(name: &str) -> bool {
    !name.trim().is_empty() && name.len() <= 200 && !name.chars().any(char::is_control)
}

fn number(value: &Value, what: &str) -> Result<f64, String> {
    value
        .as_f64()
        .filter(|n| n.is_finite())
        .ok_or_else(|| format!("{what} is a number"))
}

fn count(value: &Value, what: &str) -> Result<u64, String> {
    let n = value
        .as_u64()
        .ok_or_else(|| format!("{what} is a whole number of runs"))?;
    if n == 0 || n > CAP_MOST {
        return Err(format!("{what} is at least 1 and at most {CAP_MOST}"));
    }
    Ok(n)
}

fn object<'a>(body: &'a Map<String, Value>, field: &str) -> Result<Option<&'a Map<String, Value>>, String> {
    match body.get(field) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Object(map)) if map.len() <= NAMES_MOST => Ok(Some(map)),
        Some(Value::Object(_)) => Err(format!("`{field}` names at most {NAMES_MOST} entries")),
        Some(_) => Err(format!("`{field}` is an object")),
    }
}

fn model_key(name: &str, field: &str) -> Result<String, String> {
    let Some((runtime, model)) = name.split_once('/') else {
        return Err(format!("`{field}` names `runtime/model`, and {name:?} names no model"));
    };
    if !name_ok(runtime) || !name_ok(model) {
        return Err(format!("`{field}` names `runtime/model`, and {name:?} is not one"));
    }
    Ok(key(runtime.trim(), model.trim()))
}

impl Policy {
    /// Read what an owner states (`{weights, reserve, concurrency: {total, runtimes, models}}`),
    /// refusing anything it cannot hold exactly. Unknown fields are refused, not ignored.
    pub fn parse(value: &Value) -> Result<Self, String> {
        let Value::Object(body) = value else {
            return Err("a capacity policy is a JSON object".into());
        };
        for field in body.keys() {
            if !matches!(field.as_str(), "weights" | "reserve" | "concurrency") {
                return Err(format!(
                    "a capacity policy says `weights`, `reserve` and `concurrency`; {field:?} is none of them"
                ));
            }
        }
        let mut policy = Self::default();
        if let Some(weights) = object(body, "weights")? {
            for (name, weight) in weights {
                let at = model_key(name, "weights")?;
                let w = number(weight, &format!("the weight of {name}"))?;
                if w <= 0.0 || w > WEIGHT_MOST {
                    return Err(format!(
                        "the weight of {name} is more than 0 and at most {WEIGHT_MOST}"
                    ));
                }
                policy.weights.insert(at, w);
            }
        }
        if let Some(reserve) = object(body, "reserve")? {
            for (runtime, share) in reserve {
                if !name_ok(runtime) || runtime.contains('/') {
                    return Err(format!("`reserve` names runtimes, and {runtime:?} is not one"));
                }
                let r = number(share, &format!("the reserve of {runtime}"))?;
                if !(0.0..1.0).contains(&r) {
                    return Err(format!(
                        "the reserve of {runtime} is a share of its window: at least 0, less than 1"
                    ));
                }
                policy.reserve.insert(runtime.trim().to_owned(), r);
            }
        }
        match body.get("concurrency") {
            None | Some(Value::Null) => {}
            Some(Value::Object(caps)) => {
                for field in caps.keys() {
                    if !matches!(field.as_str(), "total" | "runtimes" | "models" | "nodes") {
                        return Err(format!(
                            "`concurrency` says `total`, `runtimes`, `models` and `nodes`; {field:?} is none of them"
                        ));
                    }
                }
                if let Some(total) = caps.get("total").filter(|v| !v.is_null()) {
                    policy.total = Some(count(total, "`concurrency.total`")?);
                }
                if let Some(runtimes) = object(caps, "runtimes")? {
                    for (runtime, cap) in runtimes {
                        if !name_ok(runtime) || runtime.contains('/') {
                            return Err(format!(
                                "`concurrency.runtimes` names runtimes, and {runtime:?} is not one"
                            ));
                        }
                        let c = number(cap, &format!("the cap of {runtime}"))?;
                        if c < 1.0 || c > CAP_MOST as f64 {
                            return Err(format!(
                                "the cap of {runtime} is at least 1 and at most {CAP_MOST}"
                            ));
                        }
                        policy.runtimes.insert(runtime.trim().to_owned(), c);
                    }
                }
                if let Some(nodes) = object(caps, "nodes")? {
                    for (node, cap) in nodes {
                        if !name_ok(node) || node.contains('/') {
                            return Err(format!(
                                "`concurrency.nodes` names execution nodes, and {node:?} is not one"
                            ));
                        }
                        policy
                            .nodes
                            .insert(node.trim().to_owned(), count(cap, &format!("the cap of node {node}"))?);
                    }
                }
                if let Some(models) = object(caps, "models")? {
                    for (name, cap) in models {
                        let at = model_key(name, "concurrency.models")?;
                        policy
                            .models
                            .insert(at, count(cap, &format!("the cap of {name}"))?);
                    }
                }
            }
            Some(_) => return Err("`concurrency` is an object".into()),
        }
        Ok(policy)
    }

    /// The policy as it is recorded and shown: the same shape [`Policy::parse`] reads.
    pub fn to_json(&self) -> Value {
        let mut concurrency = Map::new();
        if let Some(total) = self.total {
            concurrency.insert("total".into(), json!(total));
        }
        if !self.runtimes.is_empty() {
            concurrency.insert("runtimes".into(), json!(self.runtimes));
        }
        if !self.models.is_empty() {
            concurrency.insert("models".into(), json!(self.models));
        }
        if !self.nodes.is_empty() {
            concurrency.insert("nodes".into(), json!(self.nodes));
        }
        json!({
            "weights": self.weights,
            "reserve": self.reserve,
            "concurrency": concurrency,
        })
    }

    pub fn is_empty(&self) -> bool {
        self.weights.is_empty()
            && self.reserve.is_empty()
            && self.total.is_none()
            && self.runtimes.is_empty()
            && self.models.is_empty()
            && self.nodes.is_empty()
    }

    /// Whether one more run on execution node `node` is admitted now, said as the reason it is
    /// not, or `None`.
    pub fn judge_node(&self, live: &[Live], node: &str) -> Option<String> {
        let cap = *self.nodes.get(node)?;
        let running = live.iter().filter(|run| run.node == node).count() as u64;
        (running >= cap).then(|| {
            format!(
                "the owner's capacity policy allows at most {cap} runs at once on execution node \
                 {node}, and {running} are running there"
            )
        })
    }

    /// The weight of a run of `model` (any of its names) on `runtime`: what the owner states, else
    /// what recorded runs measure ([`Measured`]), else 1.0.
    pub fn weight(&self, runtime: &str, names: &[&str]) -> f64 {
        self.weighed(runtime, names, true).0
    }

    /// [`Policy::weight`] and its basis (`None` for the owner's or the default). `work` reads the
    /// measure of the work being placed first; a live run of other work is weighed by model alone.
    pub fn weighed(&self, runtime: &str, names: &[&str], work: bool) -> (f64, Option<String>) {
        if let Some(w) = names
            .iter()
            .find_map(|model| self.weights.get(&key(runtime, model)).copied())
        {
            return (w, None);
        }
        let measured = |map: &BTreeMap<String, (f64, String)>| {
            names
                .iter()
                .find_map(|model| map.get(&key(runtime, model)).cloned())
        };
        let got = if work {
            measured(&self.measured.work).or_else(|| measured(&self.measured.model))
        } else {
            measured(&self.measured.model)
        };
        match got {
            Some((w, basis)) => (w, Some(basis)),
            None => (1.0, None),
        }
    }

    fn model_cap(&self, runtime: &str, names: &[&str]) -> Option<(String, u64)> {
        names.iter().find_map(|model| {
            let at = key(runtime, model);
            self.models.get(&at).map(|cap| (at, *cap))
        })
    }

    /// What a run of `model` on `runtime` would do to the policy now, said as the reason it is held,
    /// or `None` when the policy admits it. `names` are the model's id and aliases (empty when the
    /// model is unknown); `left` is the runtime's shared window still unused, where established.
    pub fn judge(&self, live: &[Live], runtime: &str, names: &[&str], left: Option<f64>) -> Option<String> {
        judge(self, live, runtime, names, None, left, false)
    }
}

fn general(n: f64) -> String {
    let rounded = (n * 1000.0).round() / 1000.0;
    if rounded.fract() == 0.0 {
        format!("{rounded:.0}")
    } else {
        format!("{rounded}")
    }
}

fn live_weight(policy: &Policy, run: &Live) -> f64 {
    let names: Vec<&str> = run.names.iter().map(String::as_str).collect();
    policy.weighed(&run.runtime, &names, false).0
}

/// The one judgement. `weight` overrides the weight read from `names` (the runtime-wide check uses
/// the cheapest model's weight).
fn judge(
    policy: &Policy,
    live: &[Live],
    runtime: &str,
    names: &[&str],
    weight: Option<f64>,
    left: Option<f64>,
    ignore_reserve: bool,
) -> Option<String> {
    let (w, basis) = match weight {
        Some(w) => (w, None),
        None => policy.weighed(runtime, names, true),
    };
    let said_w = match &basis {
        Some(basis) => format!("{} ({basis})", general(w)),
        None => general(w),
    };
    if let Some(total) = policy.total {
        let running = live.len() as u64;
        if running >= total {
            return Some(format!(
                "the owner's capacity policy allows at most {total} runs at once across all Work, \
                 and {running} are running"
            ));
        }
    }
    if weight.is_none()
        && let Some((at, cap)) = policy.model_cap(runtime, names)
    {
        let running = live
            .iter()
            .filter(|run| {
                run.runtime == runtime && run.names.iter().any(|m| names.contains(&m.as_str()))
            })
            .count() as u64;
        if running >= cap {
            return Some(format!(
                "the owner's capacity policy allows at most {cap} runs of {at} at once, and \
                 {running} are running"
            ));
        }
    }
    if let Some(cap) = policy.runtimes.get(runtime) {
        let load: f64 = live
            .iter()
            .filter(|run| run.runtime == runtime)
            .map(|run| live_weight(policy, run))
            .sum();
        if load + w > cap + 1e-9 {
            return Some(format!(
                "the owner's capacity policy lets {runtime}'s runs weigh at most {} at once; the \
                 running ones weigh {} and this one would weigh {}",
                general(*cap),
                general(load),
                said_w
            ));
        }
    }
    if !ignore_reserve
        && let (Some(reserve), Some(left)) = (policy.reserve.get(runtime), left)
        && *reserve > 0.0
        && left < reserve * w
    {
        return Some(format!(
            "the owner's capacity policy keeps {} of {runtime}'s shared window unused; a run of \
             weight {} needs {} of it left, and {} is left",
            general(*reserve),
            said_w,
            general(reserve * w),
            general(left)
        ));
    }
    None
}

/// The newest owner-recorded policy, or `None` (no owner, no policy, or one this cannot read,
/// which is said once on stderr and otherwise judged as no policy).
pub(crate) fn read(tx: &mut Txn<'_>, owner: Option<&str>) -> Result<Option<Policy>, WriteError> {
    let Some(owner) = owner.filter(|o| !o.is_empty()) else {
        return Ok(None);
    };
    let mut found: Option<(String, Option<String>)> = None;
    tx.query(READ, &[Param::Text(owner)], &mut |row| {
        let id = row.value(0)?.text().map(str::to_owned).unwrap_or_default();
        let detail = row.value(1)?.text().map(str::to_owned);
        found = Some((id, detail));
        Ok(Flow::Stop)
    })?;
    let Some((id, detail)) = found else {
        return Ok(None);
    };
    Ok(parse_detail(&id, detail.as_deref()))
}

/// A recorded act's detail (`{"policy": {...}}`) as the policy it states.
pub fn parse_detail(id: &str, detail: Option<&str>) -> Option<Policy> {
    let stated = detail
        .and_then(|d| serde_json::from_str::<Value>(d).ok())
        .and_then(|d| d.get("policy").cloned());
    match stated.as_ref().map(Policy::parse) {
        Some(Ok(mut policy)) => {
            policy.act = Some(id.to_owned());
            Some(policy)
        }
        _ => {
            eprintln!("capacity policy {id} could not be read; selection judges as if none were recorded");
            None
        }
    }
}

/// The detail a `capacity-policy-set` act records.
pub fn detail(policy: &Policy) -> Py {
    let text = json!({"policy": policy.to_json()}).to_string();
    pyjson::loads(&text).unwrap_or_else(|| pyjson::dict([]))
}

fn array(value: Option<&Value>) -> impl Iterator<Item = &Value> {
    value.and_then(Value::as_array).into_iter().flatten()
}

/// Every model a runtime's catalogue lists, each as its names (id first, then aliases).
fn models_of(backend: &Value) -> Vec<Vec<String>> {
    let mut out: Vec<Vec<String>> = Vec::new();
    let mut push = |names: Vec<String>| {
        if !names.is_empty() && !out.iter().any(|known| known[0] == names[0]) {
            out.push(names);
        }
    };
    if let Some(cat) = backend
        .get("modelCatalogue")
        .filter(|got| got.get("models").is_some_and(Value::is_array))
    {
        for model in array(cat.get("models")) {
            let Some(id) = model.get("id").and_then(Value::as_str).filter(|id| !id.is_empty()) else {
                continue;
            };
            let mut names = vec![id.to_owned()];
            names.extend(
                array(model.get("aliases"))
                    .filter_map(Value::as_str)
                    .filter(|alias| !alias.is_empty())
                    .map(str::to_owned),
            );
            push(names);
        }
    }
    for model in array(backend.get("models")) {
        if let Some(id) = model
            .as_str()
            .or_else(|| model.get("id").and_then(Value::as_str))
            .filter(|id| !id.is_empty())
        {
            push(vec![id.to_owned()]);
        }
    }
    if let Some(default) = super::model::default_model(backend) {
        push(vec![default.to_owned()]);
    }
    out
}

/// The names of `model` on this runtime's catalogue (id first, then aliases); the model alone when
/// the catalogue does not list it.
pub fn names_on(backend: &Value, model: &str) -> Vec<String> {
    models_of(backend)
        .into_iter()
        .find(|names| names.iter().any(|name| name == model))
        .unwrap_or_else(|| vec![model.to_owned()])
}

/// What is left of `runtime`'s shared window, the least any offering node reports (a reading that
/// established nothing says nothing).
fn left_of(offers: &[NodeOffer], runtime: &str, now: f64) -> Option<f64> {
    offers
        .iter()
        .filter(|offer| offer.backends_error.is_none())
        .filter_map(|offer| {
            let report = offer.capacity.get(runtime);
            let reading = capacity::reading(runtime, runtime, report, None, now);
            capacity::view(&reading, runtime, None, &[], now, None).budget_left
        })
        .reduce(f64::min)
}

/// The holds the policy lays on what the nodes offer now: a runtime-wide hold when even its
/// cheapest model is not admitted, else one per model that is not.
pub fn holds(policy: &Policy, offers: &[NodeOffer], live: &[Live], now: f64) -> Vec<Hold> {
    holds_for(policy, offers, live, now, false)
}

/// Capacity-policy holds for one selection. An explicitly named runtime may spend the owner's
/// discretionary reserve, but it still meets every concurrency cap. Provider quota and actual
/// exhaustion are separate inputs and are never changed here.
pub fn holds_for(
    policy: &Policy,
    offers: &[NodeOffer],
    live: &[Live],
    now: f64,
    ignore_reserve: bool,
) -> Vec<Hold> {
    if policy.is_empty() {
        return Vec::new();
    }
    let mut runtimes: BTreeMap<String, Vec<Vec<String>>> = BTreeMap::new();
    for offer in offers.iter().filter(|offer| offer.backends_error.is_none()) {
        for backend in &offer.backends {
            if backend.get("available") != Some(&Value::Bool(true)) {
                continue;
            }
            let Some(runtime) = backend.get("id").and_then(Value::as_str) else {
                continue;
            };
            let listed = runtimes.entry(runtime.to_owned()).or_default();
            for names in models_of(backend) {
                if !listed.iter().any(|known| known[0] == names[0]) {
                    listed.push(names);
                }
            }
        }
    }
    let hold = |runtime: &str, model: Option<&str>, why: String| Hold {
        runtime: runtime.to_owned(),
        model: model.map(str::to_owned),
        until: now + HOLD_S,
        since: now,
        basis: BASIS.to_owned(),
        why,
    };
    let mut out = Vec::new();
    for (runtime, models) in runtimes {
        let left = left_of(offers, &runtime, now);
        let weights: Vec<f64> = models
            .iter()
            .map(|names| {
                let names: Vec<&str> = names.iter().map(String::as_str).collect();
                policy.weight(&runtime, &names)
            })
            .collect();
        let cheapest = weights.iter().copied().fold(1.0_f64, f64::min);
        if let Some(why) = judge(policy, live, &runtime, &[], Some(cheapest), left, ignore_reserve) {
            out.push(hold(&runtime, None, why));
            continue;
        }
        for names in &models {
            let names: Vec<&str> = names.iter().map(String::as_str).collect();
            if let Some(why) = judge(policy, live, &runtime, &names, None, left, ignore_reserve) {
                for name in &names {
                    out.push(hold(&runtime, Some(name), why.clone()));
                }
            }
        }
    }
    out
}

/// The newest owner-recorded policy as `GET /api/capacity/policy` says it: `{policy, act, at}`, or
/// `{policy: null}` when none is recorded (selection then applies none).
pub fn owner_read(writer: &mentis_record::write::Writer) -> Result<Value, String> {
    writer
        .run(|tx| {
            let mut owner: Option<String> = None;
            tx.query(OWNER, &[], &mut |row| {
                owner = row.value(0)?.text().map(str::to_owned);
                Ok(Flow::Stop)
            })?;
            let Some(owner) = owner.filter(|o| !o.is_empty()) else {
                return Ok(json!({"policy": null, "why": "this Brain has no owner yet"}));
            };
            let mut found: Option<(String, Option<String>, Option<f64>)> = None;
            tx.query(READ_AT, &[Param::Text(&owner)], &mut |row| {
                let id = row.value(0)?.text().map(str::to_owned).unwrap_or_default();
                let detail = row.value(1)?.text().map(str::to_owned);
                let at = match row.value(2)? {
                    mentis_record::Value::Real(x) => Some(x),
                    mentis_record::Value::Integer(n) => Some(n as f64),
                    _ => None,
                };
                found = Some((id, detail, at));
                Ok(Flow::Stop)
            })?;
            Ok(match found {
                None => json!({"policy": null, "why": "no capacity policy is recorded; selection applies none"}),
                Some((id, detail, at)) => match parse_detail(&id, detail.as_deref()) {
                    Some(policy) => json!({"policy": policy.to_json(), "act": id, "at": at}),
                    None => json!({"policy": null, "act": id, "why": "the recorded policy cannot be read; selection applies none"}),
                },
            })
        })
        .map_err(|error| format!("the capacity policy was not read: {error}"))
}

/// `POST /api/capacity/policy` (`{policy, because}`): the owner records the policy in force. An
/// empty policy (`{}`) records that none applies. `Ok(Err((status, refusal)))` writes nothing.
pub fn owner_set(
    writer: &mentis_record::write::Writer,
    body: &Value,
    at: f64,
    id: String,
) -> Result<Result<Value, (u16, Value)>, String> {
    let refusal = |why: String| Ok(Err((400, json!({"error": why, "kind": "arguments"}))));
    let Some(fields) = body.as_object() else {
        return refusal("a capacity policy request is a JSON object".into());
    };
    if let Some(other) = fields.keys().find(|k| !matches!(k.as_str(), "policy" | "because")) {
        return refusal(format!("a capacity policy request says `policy` and `because`; {other:?} is neither"));
    }
    let policy = match fields.get("policy").map(Policy::parse) {
        Some(Ok(policy)) => policy,
        Some(Err(why)) => return refusal(why),
        None => return refusal("say the policy (`policy`; `{}` records that none applies)".into()),
    };
    let because = fields
        .get("because")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|b| !b.is_empty())
        .unwrap_or("the owner set the capacity policy")
        .to_owned();
    if because.chars().count() > 2000 {
        return refusal("the reason is longer than 2000 characters".into());
    }
    if id.is_empty() || !at.is_finite() {
        return Err("a capacity policy needs its act id and a finite clock".into());
    }
    let recorded = policy.to_json();
    writer
        .run(move |tx| {
            let mut owner: Option<String> = None;
            tx.query(OWNER, &[], &mut |row| {
                owner = row.value(0)?.text().map(str::to_owned);
                Ok(Flow::Stop)
            })?;
            let Some(owner) = owner.filter(|o| !o.is_empty()) else {
                return Ok(Err((409, json!({"error": "this Brain has no owner yet, so no capacity policy can be recorded", "kind": "owner"}))));
            };
            tx.append_act(&mentis_record::write::ActRecord {
                id: id.clone(),
                at,
                actor: owner,
                act: ACT.into(),
                because: Some(because),
                detail: Some(detail(&policy)),
                ..mentis_record::write::ActRecord::default()
            })?;
            Ok(Ok(json!({
                "ok": true,
                "act": id,
                "policy": recorded,
                "note": "recorded. Every dispatch from now on is selected and admitted under this policy; runs already going are not stopped."
            })))
        })
        .map_err(|error| format!("the capacity policy was not recorded: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn offer(backends: Vec<Value>, capacity: Value) -> NodeOffer {
        NodeOffer {
            node: super::super::LOCAL.into(),
            generation: 1,
            facts: None,
            backends,
            capacity,
            backends_error: None,
            capacity_error: None,
        }
    }

    fn claude() -> Value {
        json!({
            "id": "claude",
            "available": true,
            "effectiveDefaultModel": "sonnet",
            "modelCatalogue": {"models": [
                {"id": "sonnet", "aliases": ["claude-sonnet-5-5"]},
                {"id": "opus", "aliases": ["claude-opus-5-5"]},
                {"id": "haiku"}
            ]}
        })
    }

    fn live(runtime: &str, model: &str) -> Live {
        Live {
            runtime: runtime.into(),
            node: super::super::LOCAL.into(),
            names: names_on(&claude(), model),
        }
    }

    #[test]
    fn a_node_cap_keeps_a_machine_to_its_share() {
        let p = policy(json!({"concurrency": {"nodes": {"local": 1}}}));
        assert!(!p.is_empty());
        assert_eq!(Policy::parse(&p.to_json()).unwrap().nodes, p.nodes);
        assert_eq!(p.judge_node(&[], "local"), None);
        let one = vec![live("claude", "sonnet")];
        let why = p.judge_node(&one, "local").expect("local is at its cap");
        assert!(why.contains("at most 1 runs at once on execution node local"), "{why}");
        // Another node is not capped, and the runtime-wide judgement is unchanged.
        assert_eq!(p.judge_node(&one, "node-devbox"), None);
        assert_eq!(p.judge(&one, "claude", &["sonnet"], None), None);
        assert!(Policy::parse(&json!({"concurrency": {"nodes": {"local": 0}}})).is_err());
        assert!(Policy::parse(&json!({"concurrency": {"nodes": {"a/b": 1}}})).is_err());
    }

    fn policy(value: Value) -> Policy {
        Policy::parse(&value).expect("a policy")
    }

    fn draw(runtime: &str, model: &str, cost: Option<f64>, tokens: Option<f64>, comparable: bool)
        -> mentis_ops::evidence::Draw {
        mentis_ops::evidence::Draw {
            runtime: runtime.into(),
            model: Some(model.into()),
            cost,
            tokens,
            comparable,
        }
    }

    #[test]
    fn measured_weights_need_enough_runs_and_never_override_the_owner() {
        // Four runs of opus: too few to measure; the default stands.
        let few: Vec<_> = (0..4)
            .map(|_| draw("claude", "opus", Some(5.0), None, false))
            .chain((0..6).map(|_| draw("claude", "sonnet", Some(2.0), None, false)))
            .collect();
        let m = measure(&few);
        assert!(!m.model.contains_key("claude/opus"));
        assert_eq!(m.model["claude/sonnet"].0, 1.0);
        // Enough: opus's median 5 against the runtime's median 2 (11 runs: 6x2, 5x5) is 2.5.
        let enough: Vec<_> = (0..5)
            .map(|_| draw("claude", "opus", Some(5.0), None, false))
            .chain((0..6).map(|_| draw("claude", "sonnet", Some(2.0), None, false)))
            .collect();
        let mut p = policy(json!({"reserve": {"claude": 0.1}}));
        p.measured = measure(&enough);
        let (w, basis) = p.weighed("claude", &["opus"], true);
        assert_eq!(w, 2.5);
        assert!(basis.unwrap().starts_with("measured: the median reported cost of 5 recent runs"));
        // The owner's stated weight always wins over a measure.
        let mut stated = policy(json!({"weights": {"claude/opus": 1.5}}));
        stated.measured = measure(&enough);
        assert_eq!(stated.weighed("claude", &["opus"], true), (1.5, None));
        // Unknown model, nothing measured: the default.
        assert_eq!(p.weighed("claude", &["haiku"], true), (1.0, None));
        // A measure is never part of the owner's policy as stated or shown.
        assert!(!p.to_json().to_string().contains("measured"));
        assert!(policy(json!({})).is_empty());
    }

    #[test]
    fn this_kind_of_work_is_measured_first_and_live_runs_by_model() {
        let draws: Vec<_> = (0..5)
            .map(|_| draw("codex", "gpt", None, Some(4000.0), true))
            .chain((0..5).map(|_| draw("codex", "gpt", None, Some(1000.0), false)))
            .chain((0..5).map(|_| draw("codex", "mini", None, Some(1000.0), false)))
            .collect();
        let mut p = policy(json!({"reserve": {"codex": 0.2}}));
        p.measured = measure(&draws);
        // Runtime median 1000 (15 runs); this kind of work on gpt: 4000 -> 4; gpt over all: 2500 -> 2.5.
        let (w, basis) = p.weighed("codex", &["gpt"], true);
        assert_eq!(w, 4.0);
        assert!(basis.unwrap().contains("this kind of work on codex/gpt"));
        assert_eq!(p.weighed("codex", &["gpt"], false).0, 2.5);
        assert!(p.weighed("codex", &["gpt"], false).1.unwrap().contains("reported tokens"));
        // The hold says the weight's basis.
        let why = p.judge(&[], "codex", &["gpt"], Some(0.5)).expect("0.5 left < 0.2 x 4");
        assert!(why.contains("weight 4 (measured: the median reported tokens"), "{why}");
        assert!(p.judge(&[], "codex", &["mini"], Some(0.5)).is_none());
    }

    #[test]
    fn no_policy_lays_no_hold() {
        let offers = [offer(vec![claude()], json!({}))];
        let busy = vec![live("claude", "opus"); 50];
        assert!(holds(&Policy::default(), &offers, &busy, 100.0).is_empty());
    }

    #[test]
    fn parse_round_trips_and_refuses_what_it_cannot_hold() {
        let stated = json!({
            "weights": {"claude/opus": 2.5},
            "reserve": {"claude": 0.1},
            "concurrency": {"total": 12, "runtimes": {"claude": 8}, "models": {"claude/claude-fable-5-2": 1}}
        });
        let p = policy(stated.clone());
        assert_eq!(Policy::parse(&p.to_json()).unwrap(), p);
        for bad in [
            json!([]),
            json!({"weight": {}}),
            json!({"weights": {"opus": 2}}),
            json!({"weights": {"claude/opus": 0}}),
            json!({"weights": {"claude/opus": 101}}),
            json!({"reserve": {"claude": 1.0}}),
            json!({"reserve": {"claude/opus": 0.1}}),
            json!({"concurrency": {"total": 0}}),
            json!({"concurrency": {"total": 2.5}}),
            json!({"concurrency": {"runtime": {}}}),
            json!({"concurrency": {"runtimes": {"claude": 0.5}}}),
            json!({"concurrency": {"models": {"claude/opus": 1001}}}),
        ] {
            assert!(Policy::parse(&bad).is_err(), "{bad} should be refused");
        }
    }

    #[test]
    fn weighted_runtime_cap_holds_the_expensive_model_first() {
        let p = policy(json!({
            "weights": {"claude/opus": 2.5},
            "concurrency": {"runtimes": {"claude": 4}}
        }));
        let offers = [offer(vec![claude()], json!({}))];
        // Two sonnet runs weigh 2: one more sonnet (3) or haiku fits, opus (4.5) does not.
        let running = [live("claude", "sonnet"), live("claude", "sonnet")];
        let got = holds(&p, &offers, &running, 100.0);
        let held: Vec<_> = got.iter().map(|h| h.model.as_deref()).collect();
        assert_eq!(held, [Some("opus"), Some("claude-opus-5-5")]);
        assert!(got[0].why.contains("weigh at most 4"), "{}", got[0].why);
        assert_eq!(got[0].basis, BASIS);
        assert_eq!(got[0].until, 100.0 + HOLD_S);
        // One opus running (2.5) and a sonnet (1): 3.5 + 1 > 4, so the whole runtime is held.
        let running = [live("claude", "opus"), live("claude", "sonnet")];
        let got = holds(&p, &offers, &running, 100.0);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].model, None);
    }

    #[test]
    fn total_cap_counts_runs_across_all_work_and_runtimes() {
        let p = policy(json!({"concurrency": {"total": 2}}));
        let codex = json!({"id": "codex", "available": true, "models": ["gpt"]});
        let offers = [offer(vec![claude(), codex], json!({}))];
        assert!(holds(&p, &offers, &[live("codex", "gpt")], 0.0).is_empty());
        let got = holds(&p, &offers, &[live("codex", "gpt"), live("claude", "opus")], 0.0);
        let runtimes: Vec<_> = got.iter().map(|h| (h.runtime.as_str(), h.model.is_none())).collect();
        assert_eq!(runtimes, [("claude", true), ("codex", true)]);
        assert!(got[0].why.contains("at most 2 runs at once across all Work"));
    }

    #[test]
    fn model_cap_counts_its_aliases() {
        let p = policy(json!({"concurrency": {"models": {"claude/opus": 1}}}));
        let offers = [offer(vec![claude()], json!({}))];
        let got = holds(&p, &offers, &[live("claude", "claude-opus-5-5")], 0.0);
        let held: Vec<_> = got.iter().map(|h| h.model.clone().unwrap()).collect();
        assert_eq!(held, ["opus", "claude-opus-5-5"]);
        assert!(p.judge(&[live("claude", "opus")], "claude", &["sonnet"], None).is_none());
    }

    #[test]
    fn reserve_scales_with_weight_and_unknown_capacity_is_not_zero() {
        let p = policy(json!({"weights": {"claude/opus": 3}, "reserve": {"claude": 0.1}}));
        assert!(p.judge(&[], "claude", &["opus"], Some(0.25)).is_some());
        assert!(p.judge(&[], "claude", &["sonnet"], Some(0.25)).is_none());
        assert!(p.judge(&[], "claude", &["sonnet"], Some(0.05)).is_some());
        // NOT ESTABLISHED IS NOT ZERO
        assert!(p.judge(&[], "claude", &["opus"], None).is_none());
    }

    #[test]
    fn reserve_reads_the_shared_window_from_the_capacity_report() {
        let p = policy(json!({"weights": {"claude/opus": 3}, "reserve": {"claude": 0.1}}));
        let report = json!({"claude": {"windows": [
            {"label": "seven_day", "usedFraction": 0.75, "windowSeconds": 604800, "resetsAt": 10_000.0}
        ]}});
        let offers = [offer(vec![claude()], report)];
        let left = left_of(&offers, "claude", 100.0);
        assert!(left.is_some_and(|l| (l - 0.25).abs() < 1e-9), "{left:?}");
        let got = holds(&p, &offers, &[], 100.0);
        let held: Vec<_> = got.iter().map(|h| h.model.clone().unwrap()).collect();
        assert_eq!(held, ["opus", "claude-opus-5-5"]);
    }

    #[test]
    fn names_follow_the_catalogue() {
        assert_eq!(names_on(&claude(), "claude-opus-5-5"), ["opus", "claude-opus-5-5"]);
        assert_eq!(names_on(&claude(), "unlisted"), ["unlisted"]);
    }

    #[test]
    fn a_detail_that_cannot_be_read_is_no_policy() {
        assert_eq!(parse_detail("opr-1", Some("{\"policy\": {\"nope\": 1}}")), None);
        assert_eq!(parse_detail("opr-1", None), None);
        let p = parse_detail("opr-2", Some("{\"policy\": {\"concurrency\": {\"total\": 3}}}")).unwrap();
        assert_eq!((p.act.as_deref(), p.total), (Some("opr-2"), Some(3)));
    }
}
