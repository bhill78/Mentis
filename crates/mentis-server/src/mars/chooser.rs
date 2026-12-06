//! Which runtime, model and effort a run gets among the runtimes that may take it, and the whole
//! account of why: `MentisService.execution_select` (`mentis/core/service.py`) over the places
//! native placement found eligible.
//!
//! A PLACE is one runtime on one execution node, with that node's own catalogue entry and capacity
//! reading. The server's own node is keyed by the runtime's name, so a single-node selection says
//! and records exactly what the Python selector does; another node's runtime is keyed
//! `runtime@node` and its candidates also name the node. Which places are offered at all (node
//! linked and named, runtime listed available and signed in, no authentication hold) is
//! `selection`'s; everything judged here is judged as Python judges it.
//!
//! Nothing here reads the record or asks MARS: need, standing, holds and capacity are handed in.

use std::collections::{BTreeMap, BTreeSet};

use mentis_ops::working::LocalTime;
use mentis_record::pyjson::{self, Py};
use serde_json::Value;

use super::capacity::{self, Num, Reading, State, View, percent, span};
use super::model::{self, Judged, Need};
use super::quota::{COOLDOWN, Hold};

/// The runtimes that run only when named.
pub const NAMED_ONLY: [&str; 1] = ["gemini"];
/// The share of its budget left at which a runtime may not be passed over indefinitely.
const GUARD_SUBSTANTIAL: f64 = 0.50;
/// Requirements work may be tried without when nobody has established them.
const TRIABLE: [&str; 2] = ["build_ui", "drive_browser"];
/// Whether a runtime enforces a consent that asks or refuses (R1.1): it lacks this when MARS
/// reports tools of its own that run with no permission request (`permission_enforcement.unasked`).
pub const ENFORCE_CONSENT: &str = "enforce_consent";
pub const KNOWN_CAPABILITIES: [&str; 19] = [
    "build_ui",
    "call_mentis_tools",
    "deliver_at_start",
    "deliver_to_live",
    "discover",
    "drive_browser",
    ENFORCE_CONSENT,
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
const TIERS: [&str; 3] = ["economy", "coding", "frontier"];
const EFFORTS: [&str; 7] = ["none", "minimal", "low", "medium", "high", "xhigh", "max"];
const LEVELS: [&str; 3] = ["light", "substantial", "deep"];
const UNVERIFIED_WHY: &str = "unverified attempt: no model with established suitability for this \
need was available, and this one's suitability is not established";
/// The difficulty a dispatch that states none selects with (`dispatch(difficulty="ordinary")`).
pub const ORDINARY: &str = "ordinary";

/// One runtime on one execution node that may be given work.
#[derive(Clone, Debug)]
pub struct Place {
    /// What the account's words and mappings call it: the runtime on the server's own node,
    /// `runtime@node` elsewhere.
    pub key: String,
    pub node: String,
    pub runtime: String,
    pub backend: Value,
    /// That node's capacity answer for the runtime, if it gave one.
    pub report: Option<Value>,
    /// Why the node answered no capacity question, if it did not.
    pub no_report: Option<String>,
}

pub fn key_of(node: &str, runtime: &str) -> String {
    if node == super::LOCAL {
        runtime.to_owned()
    } else {
        format!("{runtime}@{node}")
    }
}

/// What this process remembers between selections: when each place was last chosen, and how many
/// automatic choices each has missed (`_last_selected`, `_guard_missed`).
#[derive(Clone, Debug, Default)]
pub struct Memory {
    pub selections: u64,
    pub last_selected: BTreeMap<String, u64>,
    pub missed: BTreeMap<String, u64>,
}

#[derive(Clone, Debug, Default)]
pub struct Asked<'a> {
    pub difficulty: &'a str,
    pub runtime: Option<&'a str>,
    pub model: Option<&'a str>,
    pub effort: Option<&'a str>,
    pub requires: &'a [String],
    /// The runtime the reviewed work ran on.
    pub avoid: Option<&'a str>,
    /// What was weighed before selection, said first.
    pub considered: &'a [String],
    /// The place a held handle of this participant already runs on.
    pub prefer: Option<&'a str>,
    pub holds: &'a [Hold],
    pub need: Option<&'a Need>,
    pub tier: Option<&'a str>,
    pub tier_sources: &'a [String],
    /// The request's recorded requirements, which say whether it is exploratory work.
    pub requirements: Option<&'a Value>,
    /// Read where `requirements` is not given.
    pub exploratory: bool,
    pub standing: &'a [Value],
    /// Comparable recorded work, read by the caller beside holds and standing; `None` is none.
    pub evidence: Option<&'a mentis_ops::evidence::Evidence>,
}

/// What was chosen, and the account of it.
#[derive(Clone, Debug)]
pub struct Chosen {
    pub place: usize,
    /// The model to send; `None` leaves the runtime its default.
    pub model: Option<String>,
    /// The effort to send.
    pub effort: Option<String>,
    pub effective_model: Option<String>,
    /// The candidate selection picked, if any.
    pub picked: Option<Judged>,
    pub attempt: bool,
    pub exploratory: bool,
    pub effort_floor_unverified: bool,
    pub why: String,
    pub because: Vec<String>,
    /// `Selection.inputs`, key by key (timing aside, which the caller measures).
    pub inputs: Py,
}

/// One candidate, judged, with what capacity said of it.
#[derive(Clone, Debug)]
struct Row {
    j: Judged,
    view: Option<View>,
    attempt: bool,
    selected_why: Option<String>,
}

impl Row {
    fn model(&self) -> Option<&str> {
        self.j.candidate.model.as_deref()
    }

    fn exhausted(&self) -> bool {
        self.view
            .as_ref()
            .is_some_and(|view| view.state == State::Exhausted)
    }

    fn unknown(&self) -> bool {
        self.j.verdict == "unknown"
    }

    fn established(&self) -> bool {
        self.j.verdict == "established"
    }
}

/// A judged row as the route selection runs (`_sel.route_of`).
#[derive(Clone, Debug)]
struct Route {
    model: Option<String>,
    tier: Option<&'static str>,
    /// What is sent.
    effort: Option<String>,
    exploratory: bool,
    unverified: bool,
}

fn route_of(row: &Row) -> Route {
    Route {
        model: row.model().map(str::to_owned),
        tier: tier_of_row(row),
        effort: row.j.send_effort.clone(),
        exploratory: row.unknown(),
        unverified: false,
    }
}

/// An insertion-ordered mapping, as the Python selector's `dict`s are.
#[derive(Clone, Debug)]
struct Ordered<T>(Vec<(String, T)>);

impl<T> Default for Ordered<T> {
    fn default() -> Self {
        Self(Vec::new())
    }
}

impl<T> Ordered<T> {
    fn get(&self, key: &str) -> Option<&T> {
        self.0.iter().find(|(k, _)| k == key).map(|(_, v)| v)
    }

    fn get_mut(&mut self, key: &str) -> Option<&mut T> {
        self.0.iter_mut().find(|(k, _)| k == key).map(|(_, v)| v)
    }

    fn insert(&mut self, key: &str, value: T) {
        match self.get_mut(key) {
            Some(held) => *held = value,
            None => self.0.push((key.to_owned(), value)),
        }
    }

    fn setdefault(&mut self, key: &str, value: T) {
        if self.get(key).is_none() {
            self.0.push((key.to_owned(), value));
        }
    }

    fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

#[derive(Debug)]
struct Routing {
    required_tier: Option<String>,
    target_effort: Option<&'static str>,
    tier_sources: Vec<String>,
    unfulfilled: Option<&'static str>,
    unfulfilled_because: Option<String>,
    selected_tier: Option<&'static str>,
    considered: Vec<Py>,
    /// `(runtime key, model, tier, effort, why)` of each considered, for the refusal words.
    considered_words: Vec<(String, String)>,
    attempt: bool,
    effort_floor_unverified: bool,
}

impl Routing {
    fn py(&self) -> Py {
        let mut out = pyjson::dict([
            ("required_tier", Py::opt_str(self.required_tier.as_deref())),
            ("target_effort", Py::opt_str(self.target_effort)),
            ("tier_sources", strings(&self.tier_sources)),
            ("tier_unfulfilled", Py::opt_str(self.unfulfilled)),
            (
                "tier_unfulfilled_because",
                Py::opt_str(self.unfulfilled_because.as_deref()),
            ),
            ("selected_tier", Py::opt_str(self.selected_tier)),
            ("considered", Py::List(self.considered.clone())),
        ]);
        if self.attempt {
            out.set("attempt", Py::str("unverified"));
        }
        if self.effort_floor_unverified {
            out.set("effort_floor_unverified", Py::Bool(true));
        }
        out
    }

    fn has_source(&self, source: &str) -> bool {
        self.tier_sources.iter().any(|s| s == source)
    }
}

fn strings(items: &[String]) -> Py {
    Py::List(items.iter().map(Py::str).collect())
}

/// `repr(text)`.
fn repr(text: &str) -> String {
    pyjson::repr(text).unwrap_or_else(|| format!("'{text}'"))
}

/// `repr(list_of_str)`.
fn list_repr<S: AsRef<str>>(items: &[S]) -> String {
    format!(
        "[{}]",
        items
            .iter()
            .map(|item| repr(item.as_ref()))
            .collect::<Vec<_>>()
            .join(", ")
    )
}

/// `str(value)` of an optional string.
fn said(value: Option<&str>) -> &str {
    value.unwrap_or("None")
}

/// `format(value, ".6g")`.
pub fn general6(value: f64) -> String {
    if value == 0.0 {
        return if value.is_sign_negative() { "-0" } else { "0" }.into();
    }
    if !value.is_finite() {
        return if value.is_nan() {
            "nan".into()
        } else if value > 0.0 {
            "inf".into()
        } else {
            "-inf".into()
        };
    }
    // The exponent after rounding to six significant digits decides the form.
    let scientific = format!("{value:.5e}");
    let (mantissa, exponent) = scientific.split_once('e').expect("an exponent");
    let exponent: i32 = exponent.parse().expect("a number");
    let trim = |text: &str| -> String {
        if text.contains('.') {
            text.trim_end_matches('0').trim_end_matches('.').to_owned()
        } else {
            text.to_owned()
        }
    };
    if !(-4..6).contains(&exponent) {
        let sign = if exponent < 0 { '-' } else { '+' };
        format!("{}e{sign}{:02}", trim(mantissa), exponent.abs())
    } else {
        let decimals = usize::try_from(5 - exponent).unwrap_or(0);
        trim(&format!("{value:.decimals$}"))
    }
}

fn effort_rank(effort: &str) -> Option<usize> {
    EFFORTS.iter().position(|known| *known == effort)
}

fn target_effort(tier: &str) -> Option<&'static str> {
    match tier {
        "economy" => Some("low"),
        "coding" => Some("medium"),
        "frontier" => Some("high"),
        _ => None,
    }
}

fn effort_short(effort: &str, tier: &str) -> bool {
    match (
        effort_rank(effort),
        target_effort(tier).and_then(effort_rank),
    ) {
        (Some(asked), Some(target)) => asked < target,
        _ => true,
    }
}

fn tier_of(level: &str, open: bool) -> &'static str {
    if open || level == "deep" {
        "frontier"
    } else if level == "light" {
        "economy"
    } else {
        "coding"
    }
}

/// `requirements.need_of_tier`.
pub fn need_of_tier(tier: &str) -> Option<Need> {
    let (level, open) = match tier {
        "economy" => ("light", false),
        "coding" => ("substantial", false),
        "frontier" => ("deep", true),
        _ => return None,
    };
    Some(Need {
        level: level.into(),
        open,
        soft: false,
        sources: Vec::new(),
    })
}

/// `_sel.rank`: verified efforts first, then the weaker statement, then the lesser effort.
fn rank(row: &Row) -> (u8, i8, bool, usize) {
    row.j.rank()
}

fn tier_of_row(row: &Row) -> Option<&'static str> {
    let (level, open) = row.j.strength;
    let level = LEVELS.get(usize::try_from(level).ok()?)?;
    Some(tier_of(level, open))
}

// ---------------------------------------------------------------------------------------------
// What the catalogue says.

fn array(value: Option<&Value>) -> impl Iterator<Item = &Value> {
    value.and_then(Value::as_array).into_iter().flatten()
}

fn catalogue(backend: &Value) -> Option<&Value> {
    backend
        .get("modelCatalogue")
        .filter(|got| got.get("models").is_some_and(Value::is_array))
}

fn default_model(backend: &Value) -> Option<&str> {
    model::default_model(backend)
}

/// `_models_of`: every id that selects a model on this backend.
fn models_of(backend: &Value) -> BTreeSet<&str> {
    let mut out = BTreeSet::new();
    for model in array(backend.get("models")) {
        let id = model
            .as_str()
            .or_else(|| model.get("id").and_then(Value::as_str));
        if let Some(id) = id.filter(|id| !id.is_empty()) {
            out.insert(id);
        }
    }
    if let Some(cat) = catalogue(backend) {
        for model in array(cat.get("models")) {
            let Some(id) = model
                .get("id")
                .and_then(Value::as_str)
                .filter(|id| !id.is_empty())
            else {
                continue;
            };
            out.insert(id);
            out.extend(
                array(model.get("aliases"))
                    .filter_map(Value::as_str)
                    .filter(|alias| !alias.is_empty()),
            );
        }
    }
    out
}

/// `_refused_words`.
fn refused_words(backend: &Value, runtime: &str, model: &str) -> Option<String> {
    for row in array(catalogue(backend).and_then(|cat| cat.get("models"))) {
        let named = row.get("id").and_then(Value::as_str) == Some(model)
            || array(row.get("aliases")).any(|alias| alias.as_str() == Some(model));
        if named && row.get("status").and_then(Value::as_str) == Some("refused") {
            let why = row
                .get("statusWhy")
                .and_then(Value::as_str)
                .filter(|why| !why.is_empty())
                .map_or_else(String::new, |why| format!(" ({why})"));
            return Some(format!(
                "MARS saw {runtime} refuse model {}{why}",
                repr(model)
            ));
        }
    }
    None
}

/// `_effort_support`.
fn effort_support(backend: &Value, model: Option<&str>, effort: &str) -> &'static str {
    let running = model.or_else(|| default_model(backend));
    for row in array(backend.get("routingModels")) {
        let tier = row.get("tier").and_then(Value::as_str);
        let id = row
            .get("id")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty());
        if !tier.is_some_and(|tier| TIERS.contains(&tier)) || id.is_none() {
            continue;
        }
        let efforts: Vec<&str> = array(row.get("efforts"))
            .filter_map(Value::as_str)
            .filter(|effort| effort_rank(effort).is_some())
            .collect();
        if efforts.is_empty() || id != running {
            continue;
        }
        return if efforts.contains(&effort) {
            "supported"
        } else {
            "unadvertised"
        };
    }
    let listed: Vec<String> = array(backend.get("efforts"))
        .map(|e| e.as_str().map_or_else(|| e.to_string(), str::to_owned))
        .collect();
    if listed.is_empty() {
        "unknown"
    } else if listed.iter().any(|known| known == effort) {
        "supported"
    } else {
        "unadvertised"
    }
}

/// `_sel.mars_tags`: MARS's tier tags as legacy standing, for ids the table does not name.
fn mars_tags(backend: &Value, runtime: &str, statements: &[Value]) -> Vec<Value> {
    let legacy = model::legacy_standing();
    let named: BTreeSet<&str> = legacy
        .iter()
        .chain(
            statements
                .iter()
                .filter(|s| s.get("source").and_then(Value::as_str) == Some("legacy-tier")),
        )
        .filter_map(|s| s.get("pattern").and_then(Value::as_str))
        .collect();
    let mut out = Vec::new();
    for row in array(backend.get("routingModels")) {
        let Some(tier) = row.get("tier").and_then(Value::as_str) else {
            continue;
        };
        let Some(need) = need_of_tier(tier) else {
            continue;
        };
        let Some(id) = row
            .get("id")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
        else {
            continue;
        };
        if named.contains(id) {
            continue;
        }
        // an fnmatch pattern matching exactly this id
        let pattern: String = id
            .chars()
            .map(|c| {
                if "*?[]".contains(c) {
                    format!("[{c}]")
                } else {
                    c.to_string()
                }
            })
            .collect();
        out.push(serde_json::json!({
            "id": format!("legacy-tier:{runtime}:{id}"), "pattern": pattern,
            "runtimes": [runtime], "reasoning_max": need.level, "open": need.open,
            "insufficient": false, "source": "legacy-tier",
            "basis": format!("MARS tags {id} {tier} (#1401)"), "evidence": [],
            "proposed_by": null, "supersedes": null,
        }));
    }
    out
}

// ---------------------------------------------------------------------------------------------
// Eligibility.

/// One requirement judged: `(name, verdict, evidence)` (`service.eligibility`).
pub fn eligibility(
    backend: &Value,
    runtime: &str,
    requires: &[String],
) -> Vec<(String, &'static str, String)> {
    let mut declared: BTreeSet<&str> = array(backend.get("capabilities"))
        .filter_map(Value::as_str)
        .collect();
    let mut lacks: BTreeMap<String, String> = match backend.get("lacks") {
        Some(Value::Object(items)) => items
            .iter()
            .map(|(name, why)| {
                let why = match why {
                    Value::String(why) => why.clone(),
                    Value::Null | Value::Bool(false) => String::new(),
                    other => other.to_string(),
                };
                (name.clone(), why)
            })
            .collect(),
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(Value::as_str)
            .map(|name| (name.to_owned(), String::new()))
            .collect(),
        _ => BTreeMap::new(),
    };
    let mcp = backend.get("supports").and_then(|s| s.get("mcp"));
    match mcp.and_then(Value::as_array) {
        Some(items) if items.iter().any(|item| item.as_str() == Some("stdio")) => {
            declared.insert("call_mentis_tools");
        }
        Some(items) => {
            let listed: Vec<&str> = items.iter().filter_map(Value::as_str).collect();
            lacks.entry("call_mentis_tools".into()).or_insert_with(|| {
                format!(
                    "MARS lists {runtime}'s MCP transports as {}, without stdio",
                    list_repr(&listed)
                )
            });
        }
        None => {}
    }
    // WHAT THE RUNTIME RUNS WITHOUT ASKING (R1.1), as MARS reports it in its contract: such a
    // runtime cannot enforce a consent that asks or refuses what those tools do. Read from the
    // reported capability, never from the runtime's name. A report of none holds it; no report
    // at all (a MARS, or a node's MARS, older than the report) leaves it not known, so work whose
    // consent asks is kept off it too (N3): a declaration never stands in for the report.
    let reported = unasked_report(backend);
    match reported.as_deref() {
        Some(tools) if !tools.is_empty() => {
            // What the runtime is reported to run unasked wins over any declaration of it.
            declared.remove(ENFORCE_CONSENT);
            lacks.insert(
                ENFORCE_CONSENT.into(),
                format!(
                    "MARS reports {runtime} runs {} without a permission request, so a consent \
                     that asks or refuses is not enforced there",
                    tools.join(", ")
                ),
            );
        }
        Some(_) => {
            declared.insert(ENFORCE_CONSENT);
        }
        None => {
            declared.remove(ENFORCE_CONSENT);
        }
    }
    let mut out: Vec<(String, &'static str, String)> = Vec::new();
    for name in requires {
        let (verdict, evidence) = if name == ENFORCE_CONSENT && reported.is_none() {
            (
                "unknown",
                format!(
                    "MARS does not report which of {runtime}'s own tools run without a permission \
                     request (no permission_enforcement.unasked in its contract), so {runtime} is \
                     not known to enforce a consent that asks or refuses"
                ),
            )
        } else if declared.contains(name.as_str()) {
            ("supported", format!("MARS lists {runtime} with {name}"))
        } else if let Some(why) = lacks.get(name) {
            let why = if why.is_empty() {
                String::new()
            } else {
                format!(": {why}")
            };
            (
                "unsupported",
                format!("MARS reports {runtime} lacks {name}{why}"),
            )
        } else if !KNOWN_CAPABILITIES.contains(&name.as_str()) {
            (
                "unsupported",
                format!(
                    "{} is not a capability any runtime can declare, so nothing here can judge it",
                    repr(name)
                ),
            )
        } else {
            (
                "unknown",
                format!("MARS does not say whether {runtime} has {name}"),
            )
        };
        match out.iter_mut().find(|(held, _, _)| held == name) {
            Some(held) => *held = (name.clone(), verdict, evidence),
            None => out.push((name.clone(), verdict, evidence)),
        }
    }
    out
}

/// The tools a runtime's contract says it runs with no permission request
/// (`contract.capabilities.permission_enforcement.unasked`), each as `tool (does)`; `None` when
/// it reports none.
pub fn unasked_tools(backend: &Value) -> Option<Vec<String>> {
    unasked_report(backend).filter(|tools| !tools.is_empty())
}

/// What the runtime's contract reports it runs with no permission request: `Some` of the tools
/// (empty when it reports none), `None` when it does not report it at all (no contract, or a
/// `permission_enforcement` without an `unasked` list).
pub fn unasked_report(backend: &Value) -> Option<Vec<String>> {
    let listed = backend
        .get("contract")
        .and_then(|c| c.get("capabilities"))
        .and_then(|c| c.get("permission_enforcement"))
        .and_then(|p| p.get("unasked"))
        .and_then(Value::as_array)?;
    let tools: Vec<String> = listed
        .iter()
        .map(|tool| {
        let name = tool.get("tool").and_then(Value::as_str);
        let does = tool.get("does").and_then(Value::as_str);
        match (name, does) {
            (Some(name), Some(does)) => format!("{name} ({does})"),
            (Some(name), None) => name.to_owned(),
            // An entry it cannot name is still a tool it runs unasked.
            _ => "a tool it does not name".to_owned(),
        }
    })
    .collect();
    Some(tools)
}

/// Whether this verdict keeps work requiring `name` off a runtime (`_blocks`).
pub fn blocks(name: &str, verdict: &str) -> bool {
    verdict == "unsupported" || (verdict == "unknown" && !TRIABLE.contains(&name))
}

/// `requirements.exploratory_allowed`.
fn exploratory_allowed(requirements: &Value, need: &Need) -> (bool, Option<String>) {
    let asked = requirements.get("exploratory");
    let truthy = |name: &str| {
        asked.and_then(|a| a.get(name)).is_some_and(|v| match v {
            Value::Null => false,
            Value::Bool(b) => *b,
            Value::String(s) => !s.is_empty(),
            Value::Number(n) => n.as_f64() != Some(0.0),
            Value::Array(a) => !a.is_empty(),
            Value::Object(o) => !o.is_empty(),
        })
    };
    if !truthy("value") || !truthy("done_when") {
        return (false, None);
    }
    let forced: Vec<&str> = forced_sources(need);
    if !forced.is_empty() {
        return (
            false,
            Some(format!(
                "exploratory work is not run on an unproven model when it is {}",
                forced.join(" and ")
            )),
        );
    }
    if need.level == "deep" && need.open {
        return (
            false,
            Some(
                "exploratory work needing deep reasoning on an open solution is not run on an \
                 unproven model"
                    .into(),
            ),
        );
    }
    (true, None)
}

fn forced_sources(need: &Need) -> Vec<&str> {
    need.sources
        .iter()
        .map(String::as_str)
        .filter(|s| matches!(*s, "review" | "authority_sensitive"))
        .collect()
}

// ---------------------------------------------------------------------------------------------
// Refusal words.

fn unsupported(runtime: &str, note: String) -> String {
    format!("{runtime} does not support execution_select ({note})")
}

fn conflict_words(runtime: &str, model: Option<&str>, effort: &str) -> String {
    let with = model.map_or_else(
        || "with no model".to_owned(),
        |model| format!("with model {}", repr(model)),
    );
    format!(
        "effort {} {with} is a hard error on {runtime}, whose models carry their effort in their id",
        repr(effort)
    )
}

fn forced_words(forced: &[&str], why: &str) -> String {
    let what = forced
        .iter()
        .map(|f| {
            if *f == "review" {
                "review"
            } else {
                "authority-sensitive"
            }
        })
        .collect::<Vec<_>>()
        .join(" and ");
    format!(
        "{what} work is not run automatically on a model whose suitability is not established \
         (owner): {why}. Name a runtime and model to run it explicitly; it then runs exactly as \
         named, disclosed"
    )
}

fn considered_words(route: &Routing, present: &[String]) -> String {
    let mut out: Vec<String> = route
        .considered_words
        .iter()
        .map(|(_, words)| words.clone())
        .collect();
    let seen: BTreeSet<&str> = route
        .considered_words
        .iter()
        .map(|(key, _)| key.as_str())
        .collect();
    let bare: Vec<&str> = present
        .iter()
        .map(String::as_str)
        .collect::<BTreeSet<_>>()
        .into_iter()
        .filter(|key| !seen.contains(key))
        .collect();
    if !bare.is_empty() {
        out.push(format!(
            "nothing adequate is advertised by {}",
            list_repr(&bare)
        ));
    }
    if out.is_empty() {
        "nothing adequate is advertised".into()
    } else {
        out.join("; ")
    }
}

fn counted(kinds: &[(String, usize)]) -> String {
    kinds
        .iter()
        .map(|(why, n)| format!("{n} model{}: {why}", if *n > 1 { "s" } else { "" }))
        .collect::<Vec<_>>()
        .join("; ")
}

fn count(kinds: &mut Vec<(String, usize)>, why: String) {
    match kinds.iter_mut().find(|(held, _)| *held == why) {
        Some((_, n)) => *n += 1,
        None => kinds.push((why, 1)),
    }
}

fn unsuited_words(rows: &[Row]) -> String {
    if rows.is_empty() {
        return "it offers no model".into();
    }
    let mut kinds = Vec::new();
    for row in rows {
        let why = if row.j.verdict == "insufficient" {
            "insufficient by the owner's statement".to_owned()
        } else if row.established() && !row.j.usable {
            row.j.why.clone()
        } else if row.established() {
            row.view
                .as_ref()
                .map_or_else(|| "exhausted".to_owned(), |view| view.why.clone())
        } else {
            "suitability not established".to_owned()
        };
        count(&mut kinds, why);
    }
    counted(&kinds)
}

fn unusable_words(
    present: &[String],
    listed: &Ordered<Vec<Row>>,
    confirmed: Option<&BTreeSet<String>>,
) -> String {
    present
        .iter()
        .map(|key| {
            if confirmed.is_some_and(|confirmed| !confirmed.contains(key)) {
                return format!("{key}: the required capabilities are not confirmed");
            }
            let mut kinds = Vec::new();
            for row in listed.get(key).into_iter().flatten() {
                let why =
                    if !row.j.usable {
                        Some(row.j.why.clone())
                    } else if row.exhausted() {
                        Some(row.view.as_ref().map_or_else(
                            || "held or exhausted".to_owned(),
                            |view| view.why.clone(),
                        ))
                    } else if row.j.by.is_some() {
                        Some("a statement speaks of it".to_owned())
                    } else if row.j.candidate.source != "catalogue" {
                        Some("not in MARS's model catalogue".to_owned())
                    } else {
                        None
                    };
                if let Some(why) = why {
                    count(&mut kinds, why);
                }
            }
            let words = counted(&kinds);
            format!(
                "{key}: {}",
                if words.is_empty() {
                    "it offers no model".to_owned()
                } else {
                    words
                }
            )
        })
        .collect::<Vec<_>>()
        .join("; ")
}

fn local_minute(at: f64) -> String {
    let at = crate::zone::HostZone.civil(at.floor() as i64);
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}",
        at.year, at.month, at.day, at.hour, at.minute
    )
}

fn all_exhausted(views: &Ordered<View>, now: f64) -> String {
    let mut words = format!(
        "every eligible runtime is exhausted: {}",
        views
            .0
            .iter()
            .map(|(_, view)| view.why.as_str())
            .collect::<Vec<_>>()
            .join("; ")
    );
    let soonest = views
        .0
        .iter()
        .filter_map(|(key, view)| Some((view.expires_at.as_ref()?.value, key, view)))
        .min_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.cmp(b.1)));
    let Some((at, first, view)) = soonest else {
        return words + "; when any of them comes back is not known";
    };
    words.push_str(&format!(
        "; the soonest back is {first}, in {} ({})",
        span(at - now),
        local_minute(at)
    ));
    if view.cooldown {
        words.push_str(&format!(
            " -- and that rests only on the {}-minute cooldown after a quota failure that \
             reported no reset time, not on a reported reset",
            (COOLDOWN / 60.0) as i64
        ));
    }
    words
}

/// `quota_holds(cv)` as `selection_inputs.holds` keeps it: each runtime's longest hold, with every
/// scope held on it.
fn holds_py(holds: &[Hold]) -> Py {
    let scope = |hold: &Hold| {
        pyjson::dict([
            ("until", Py::Float(hold.until)),
            ("why", Py::str(&hold.why)),
            ("model", Py::opt_str(hold.model.as_deref())),
            ("since", Py::Float(hold.since)),
            ("basis", Py::str(&hold.basis)),
        ])
    };
    let mut out: Vec<(String, &Hold)> = Vec::new();
    for hold in holds {
        match out.iter_mut().find(|(runtime, _)| *runtime == hold.runtime) {
            Some((_, kept)) => {
                if hold.until > kept.until {
                    *kept = hold;
                }
            }
            None => out.push((hold.runtime.clone(), hold)),
        }
    }
    Py::Dict(
        out.into_iter()
            .map(|(runtime, longest)| {
                let mut entry = scope(longest);
                entry.set(
                    "scopes",
                    Py::List(
                        holds
                            .iter()
                            .filter(|hold| hold.runtime == runtime)
                            .map(scope)
                            .collect(),
                    ),
                );
                (runtime, entry)
            })
            .collect(),
    )
}

// ---------------------------------------------------------------------------------------------
// The selection.

struct Judge<'a> {
    places: &'a [Place],
    readings: Vec<Reading>,
    asked: &'a Asked<'a>,
    now: f64,
}

impl Judge<'_> {
    fn index(&self, key: &str) -> usize {
        self.places
            .iter()
            .position(|place| place.key == key)
            .expect("a key of a place offered")
    }

    fn place(&self, key: &str) -> &Place {
        &self.places[self.index(key)]
    }

    /// `_judged`: every candidate of this place judged for `need`.
    fn judged(
        &self,
        key: &str,
        need: &Need,
        model: Option<&str>,
        effort: Option<&str>,
    ) -> Result<Vec<Row>, String> {
        let place = self.place(key);
        let mut statements = self.asked.standing.to_vec();
        if catalogue(&place.backend).is_none() {
            statements.extend(mars_tags(
                &place.backend,
                &place.runtime,
                self.asked.standing,
            ));
        }
        Ok(
            model::judged(&place.backend, &statements, need, model, effort)?
                .into_iter()
                .map(|j| Row {
                    j,
                    view: None,
                    attempt: false,
                    selected_why: None,
                })
                .collect(),
        )
    }

    fn informed(&self, key: &str, need: &Need, explore: bool) -> Result<bool, String> {
        let rows = self.judged(key, need, None, None)?;
        Ok(rows.iter().any(|row| row.j.by.is_some())
            || (explore && rows.iter().any(|row| row.model().is_some())))
    }

    fn view(&self, key: &str, reading: &Reading, model: Option<&str>) -> View {
        let place = self.place(key);
        capacity::view(
            reading,
            &place.runtime,
            model,
            self.asked.holds,
            self.now,
            default_model(&place.backend),
        )
    }

    /// `_candidate_on`: the route this place would run for `need`, the established candidates
    /// considered, and every candidate judged with what capacity said of it.
    #[allow(clippy::type_complexity)]
    fn candidate_on(
        &self,
        key: &str,
        need: &Need,
        model: Option<&str>,
        effort: Option<&str>,
        explore: bool,
    ) -> Result<(Option<(Route, usize)>, Vec<(Py, String)>, Vec<Row>), String> {
        let index = self.index(key);
        let place = &self.places[index];
        let mut rows = self.judged(key, need, model, effort)?;
        let reading = self.readings[index].placing(rows.iter().filter_map(|row| {
            Some((
                row.model()?,
                row.j.candidate.group.as_deref().filter(|g| !g.is_empty())?,
            ))
        }));
        let mut considered = Vec::new();
        for row in &mut rows {
            // The runtime's default speaks for a candidate that names no model.
            let default = row
                .model()
                .is_none()
                .then(|| default_model(&place.backend))
                .flatten();
            let view = capacity::view(
                &reading,
                &place.runtime,
                row.j.candidate.model.as_deref(),
                self.asked.holds,
                self.now,
                default,
            );
            if row.j.verdict == "established" && row.j.usable {
                let tier = tier_of_row(row);
                let sent = row.j.send_effort.as_deref().or(row.j.effort.as_deref());
                let model = row.j.candidate.model.as_deref();
                let mut entry = pyjson::dict([
                    ("runtime", Py::str(&place.runtime)),
                    ("model", Py::opt_str(model)),
                    ("tier", Py::opt_str(tier)),
                    ("effort", Py::opt_str(sent)),
                    ("capacity", Py::str(view.state.word())),
                    ("why", Py::str(&view.why)),
                ]);
                if place.node != super::LOCAL {
                    entry.set("node", Py::str(&place.node));
                }
                considered.push((
                    entry,
                    format!(
                        "{key} {} ({}, {}): {}",
                        said(model),
                        said(tier),
                        said(sent),
                        view.why
                    ),
                ));
            }
            row.view = Some(view);
        }
        let ok = |row: &Row| row.j.usable && (model.is_some() || !row.exhausted());
        let mut got = None;
        if explore {
            // A model nothing has been said of is what exploration is for.
            let mut unknown: Vec<usize> = (0..rows.len())
                .filter(|i| rows[*i].unknown() && rows[*i].model().is_some() && ok(&rows[*i]))
                .collect();
            unknown.sort_by_key(|i| rows[*i].j.by.is_some());
            got = unknown.first().copied();
        }
        if got.is_none() {
            got = (0..rows.len()).find(|i| rows[*i].established() && ok(&rows[*i]));
        }
        let got = got.map(|i| (route_of(&rows[i]), i));
        Ok((got, considered, rows))
    }

    /// `_fallback_row`: the first eligible candidate whose suitability is not established.
    fn fallback_row(rows: &[Row]) -> Option<usize> {
        rows.iter().position(|row| {
            row.unknown() && row.model().is_some() && row.j.usable && !row.exhausted()
        })
    }

    /// `_fallback_for`.
    fn fallback_for(backend: &Value, rows: &[Row]) -> Option<usize> {
        if let Some(default) = default_model(backend) {
            let found = rows.iter().find(|row| {
                row.model() == Some(default) || row.j.candidate.aliases.iter().any(|a| a == default)
            });
            if found.is_none_or(|row| row.j.verdict != "insufficient") {
                return None;
            }
        }
        Self::fallback_row(rows)
    }

    /// `_unverified_routes`.
    fn unverified_routes(
        &self,
        present: &[String],
        listed: &mut Ordered<Vec<Row>>,
        confirmed: Option<&BTreeSet<String>>,
        capacity: bool,
    ) -> Ordered<(Route, String)> {
        let mut out = Ordered::default();
        for key in present {
            if confirmed.is_some_and(|confirmed| !confirmed.contains(key)) {
                continue;
            }
            let place = self.place(key);
            if NAMED_ONLY.contains(&place.runtime.as_str()) {
                continue;
            }
            let default = default_model(&place.backend);
            let is_default = |row: &Row| {
                default.is_some_and(|d| {
                    row.model() == Some(d) || row.j.candidate.aliases.iter().any(|a| a == d)
                })
            };
            let Some(rows) = listed.get_mut(key) else {
                continue;
            };
            let found = (0..rows.len())
                .filter(|i| {
                    let row = &rows[*i];
                    row.unknown()
                        && row.j.by.is_none()
                        && row.j.candidate.source == "catalogue"
                        && row.model().is_some()
                        && row.j.usable
                        && (!capacity || !row.exhausted())
                })
                .min_by_key(|i| (u8::from(!is_default(&rows[*i])), rows[*i].j.candidate.order));
            let Some(found) = found else {
                continue;
            };
            let words = if is_default(&rows[found]) {
                " (the runtime's own default model, sent explicitly)"
            } else {
                " (the first usable model in MARS's order)"
            };
            rows[found].attempt = true;
            rows[found].selected_why = Some(format!("{UNVERIFIED_WHY}{words}"));
            let mut route = route_of(&rows[found]);
            route.unverified = true;
            route.exploratory = false;
            let model = route.model.clone().unwrap_or_default();
            out.insert(key, (route, model));
        }
        out
    }

    fn compact_capacity(views: &Ordered<View>) -> Py {
        Py::Dict(
            views
                .0
                .iter()
                .map(|(key, view)| (key.clone(), view.compact()))
                .collect(),
        )
    }

    /// `_by_capacity`: which of the eligible, unexhausted places takes unbound work.
    fn by_capacity(
        &self,
        open: &[String],
        views: &Ordered<View>,
        memory: &mut Memory,
    ) -> (String, Vec<String>, Py, bool, bool) {
        struct Ranked<'v> {
            tier: u8,
            neg: f64,
            last: i64,
            order: usize,
            key: String,
            view: &'v View,
            pace: Option<f64>,
        }
        let now = self.now;
        let missed = memory.missed.clone();
        let mut rows: Vec<Ranked<'_>> = open
            .iter()
            .map(|key| {
                let view = views.get(key).expect("a view of each open place");
                let known = (view.state == State::Available)
                    .then(|| Some((view.expires_at.as_ref()?.value, view.budget_left?)))
                    .flatten();
                let pace =
                    known.map(|(expires, left)| left / ((expires - now) / 3600.0).max(1.0 / 60.0));
                Ranked {
                    tier: u8::from(known.is_none()),
                    neg: pace.map_or(0.0, |pace| -pace),
                    last: memory
                        .last_selected
                        .get(key)
                        .map_or(-1, |n| i64::try_from(*n).unwrap_or(i64::MAX)),
                    order: self.index(key),
                    key: key.clone(),
                    view,
                    pace,
                }
            })
            .collect();
        rows.sort_by(|a, b| {
            a.tier
                .cmp(&b.tier)
                .then_with(|| a.neg.total_cmp(&b.neg))
                .then_with(|| a.last.cmp(&b.last))
                .then_with(|| a.order.cmp(&b.order))
        });
        let normal: BTreeMap<String, usize> = rows
            .iter()
            .enumerate()
            .map(|(n, row)| (row.key.clone(), n))
            .collect();
        let leader = rows[0].key.clone();
        let known: Vec<String> = rows
            .iter()
            .filter(|row| row.tier == 0)
            .map(|row| row.key.clone())
            .collect();
        let overdue_at = u64::try_from(known.len()).unwrap_or(u64::MAX).max(2);
        let missed_by = |key: &str| missed.get(key).copied().unwrap_or(0);
        let substantial = |row: &Ranked<'_>| {
            row.tier == 0
                && row
                    .view
                    .budget_left
                    .is_some_and(|left| left >= GUARD_SUBSTANTIAL)
        };
        let (mut overdue, rest): (Vec<Ranked<'_>>, Vec<Ranked<'_>>) = rows
            .into_iter()
            .partition(|row| substantial(row) && missed_by(&row.key) >= overdue_at);
        overdue.sort_by(|a, b| {
            missed_by(&b.key)
                .cmp(&missed_by(&a.key))
                .then_with(|| a.last.cmp(&b.last))
                .then_with(|| {
                    b.view
                        .budget_left
                        .unwrap_or(0.0)
                        .total_cmp(&a.view.budget_left.unwrap_or(0.0))
                })
                .then_with(|| a.neg.total_cmp(&b.neg))
                .then_with(|| a.order.cmp(&b.order))
        });
        let late = overdue.len();
        let guarded = late > 0;
        let rows: Vec<Ranked<'_>> = overdue.into_iter().chain(rest).collect();
        let mut account = Vec::new();
        for row in &rows {
            let name = if row.tier == 0 {
                "available"
            } else {
                "capacity or budget reset unknown"
            };
            let mut line = format!("{}: {name}", row.key);
            if !row.view.figures.is_empty() {
                line.push_str(&format!(" ({})", row.view.figures.join("; ")));
            }
            if row.tier == 0 {
                let left = row.view.budget_left.unwrap_or(0.0);
                let expires = row.view.expires_at.as_ref().map_or(now, |at| at.value);
                line.push_str(&format!(
                    "; {} of its budget window unused with {} to its reset: {:.2}% of it per hour \
                     would go unused; {} left is {}substantial (>= {}), {} automatic choices \
                     missed, overdue at {overdue_at}",
                    percent(left),
                    span(expires - now),
                    row.pace.unwrap_or(0.0) * 100.0,
                    general6(left),
                    if substantial(row) { "" } else { "not " },
                    GUARD_WORDS,
                    missed_by(&row.key),
                ));
            }
            account.push(line);
        }
        let first = &rows[0];
        let chosen = first.key.clone();
        let (reason, lru_decided) = if guarded {
            let even: Vec<&Ranked<'_>> = rows[1..late]
                .iter()
                .filter(|row| missed_by(&row.key) == missed_by(&first.key))
                .collect();
            let tied: Vec<&str> = even.iter().map(|row| row.key.as_str()).collect();
            let mut reason = format!(
                "anti-starvation guard: {} of its budget left is substantial (>= {GUARD_WORDS}) \
                 and it missed {} automatic choices it was a known candidate for (overdue at \
                 {overdue_at}); by pace alone it would have been {leader}",
                general6(first.view.budget_left.unwrap_or(0.0)),
                missed_by(&first.key),
            );
            if !tied.is_empty() {
                reason.push_str(&format!(
                    "; tied with {} on those, so by the older last selection here, more budget \
                     left, pace, then MARS's catalogue order",
                    list_repr(&tied)
                ));
            }
            (reason, even.iter().any(|row| row.last != first.last))
        } else {
            let tied: Vec<&str> = rows[1..]
                .iter()
                .filter(|row| row.tier == first.tier && row.neg == first.neg)
                .map(|row| row.key.as_str())
                .collect();
            let mut reason = if first.tier == 0 {
                "the largest share of its budget would otherwise expire unused per hour left to \
                 its reset (owner, 2026-10-26: time left and amount left, together)"
                    .to_owned()
            } else {
                "no eligible runtime has a verified live budget reset".to_owned()
            };
            if !tied.is_empty() {
                reason.push_str(&format!(
                    "; tied with {} on that, so of those it is the least recently selected here, \
                     then by MARS's catalogue order",
                    list_repr(&tied)
                ));
            }
            (reason, !tied.is_empty())
        };
        let ranking = Py::List(
            rows.iter()
                .enumerate()
                .map(|(n, row)| {
                    let count = |value: u64| Py::int(value);
                    let mut entry = pyjson::dict([
                        ("runtime", Py::str(&self.place(&row.key).runtime)),
                        ("tier", Py::int(row.tier)),
                        (
                            "expires_at",
                            row.view
                                .expires_at
                                .as_ref()
                                .map_or(Py::None, |at| at.py.clone()),
                        ),
                        (
                            "budget_left",
                            row.view.budget_left.map_or(Py::None, Py::Float),
                        ),
                        ("unused_per_hour", row.pace.map_or(Py::None, Py::Float)),
                        ("last_selected", Py::int(row.last)),
                        ("catalogue_order", Py::int(row.order)),
                        ("normal_order", Py::int(normal[&row.key])),
                        ("substantial", Py::Bool(substantial(row))),
                        ("missed_opportunities", count(missed_by(&row.key))),
                        ("overdue_at", count(overdue_at)),
                        (
                            "overdue_distance",
                            Py::int(i128::from(missed_by(&row.key)) - i128::from(overdue_at)),
                        ),
                        ("overdue", Py::Bool(n < late)),
                        ("guard_selected", Py::Bool(guarded && n == 0)),
                    ]);
                    let node = &self.place(&row.key).node;
                    if node != super::LOCAL {
                        entry.set("node", Py::str(node));
                    }
                    entry
                })
                .collect(),
        );
        for key in &known {
            *memory.missed.entry(key.clone()).or_insert(0) += 1;
        }
        memory.missed.insert(chosen.clone(), 0);
        account = vec![
            format!(
                "capacity ranking, each by its own report, no score; expected task consumption \
                 unknown, only exhaustion is judged: {}",
                account.join(" | ")
            ),
            format!("runtime {chosen} chosen: {reason}"),
        ];
        (chosen, account, ranking, lru_decided, guarded)
    }

    /// `_stronger`: a stronger established candidate that expiring capacity favours (owner, D3).
    fn stronger(
        &self,
        adequate: &[String],
        least_open: &[String],
        routes: &Ordered<(Route, usize)>,
        listed: &Ordered<Vec<Row>>,
    ) -> (Option<(String, usize)>, Option<String>) {
        let pace = |view: Option<&View>| -> Option<f64> {
            let view = view.filter(|view| view.state == State::Available)?;
            let expires: &Num = view.expires_at.as_ref()?;
            Some(view.budget_left? / ((expires.value - self.now) / 3600.0).max(1.0 / 60.0))
        };
        let least: Vec<&Row> = least_open
            .iter()
            .filter_map(|key| {
                let (_, i) = routes.get(key)?;
                listed.get(key)?.get(*i)
            })
            .collect();
        let paces: Vec<Option<f64>> = least.iter().map(|row| pace(row.view.as_ref())).collect();
        if least.is_empty() || paces.iter().any(Option::is_none) {
            return (None, None);
        }
        let best_least = paces
            .into_iter()
            .flatten()
            .fold(f64::NEG_INFINITY, f64::max);
        let floor = least.iter().map(|row| rank(row)).min().expect("not empty");
        // `r["strength"] <= floor[1]`: the weakest statement among the least sufficient.
        let floor_strength = (floor.1, floor.2);
        #[allow(clippy::type_complexity)]
        let mut found: Vec<(f64, (u8, i8, bool, usize), usize, usize, String, usize)> = Vec::new();
        for key in adequate {
            for (i, row) in listed.get(key).into_iter().flatten().enumerate() {
                if !row.established()
                    || !row.j.usable
                    || row.exhausted()
                    || !row.j.effort_verified
                    || row.j.strength <= floor_strength
                {
                    continue;
                }
                let Some(p) = pace(row.view.as_ref()) else {
                    continue;
                };
                let left = row.view.as_ref().and_then(|v| v.budget_left).unwrap_or(0.0);
                if left < GUARD_SUBSTANTIAL || p <= best_least {
                    continue;
                }
                found.push((
                    -p,
                    rank(row),
                    self.index(key),
                    row.j.candidate.order,
                    key.clone(),
                    i,
                ));
            }
        }
        found.sort_by(|a, b| {
            a.0.total_cmp(&b.0)
                .then_with(|| a.1.cmp(&b.1))
                .then_with(|| a.2.cmp(&b.2))
                .then_with(|| a.3.cmp(&b.3))
        });
        let Some((neg, _, _, _, key, i)) = found.into_iter().next() else {
            return (None, None);
        };
        let row = &listed.get(&key).expect("listed")[i];
        let left = row.view.as_ref().and_then(|v| v.budget_left).unwrap_or(0.0);
        let why = format!(
            "expiring capacity favours a stronger suitable model (owner, D3): {key} {} at {} has \
             {} of its window left (>= {GUARD_WORDS}) and {:.2}% of it per hour would go unused, \
             more than the least sufficient ({:.2}% per hour)",
            said(row.model()),
            said(row.j.effort.as_deref()),
            general6(left),
            -neg * 100.0,
            best_least * 100.0
        );
        (Some((key, i)), Some(why))
    }

    /// `_recommend`: what automatic selection would have run where a field was named.
    #[allow(clippy::too_many_arguments)]
    fn recommend(
        &self,
        eligible: &[String],
        need: &Need,
        model: Option<&str>,
        effort: Option<&str>,
    ) -> Result<Option<(Py, String)>, String> {
        let mut best: Option<(Route, Row, String)> = None;
        for key in eligible {
            if NAMED_ONLY.contains(&self.place(key).runtime.as_str()) {
                continue;
            }
            let (got, _, rows) = self.candidate_on(key, need, None, None, false)?;
            if let Some((route, i)) = got
                && best
                    .as_ref()
                    .is_none_or(|(_, held, _)| rank(&rows[i]) < rank(held))
                {
                    best = Some((route, rows[i].clone(), key.clone()));
                }
        }
        let Some((route, row, key)) = best else {
            return Ok(None);
        };
        let place = self.place(&key);
        let differs: Vec<String> = [
            ("runtime", self.asked.runtime, Some(place.runtime.as_str())),
            ("model", model, row.model()),
            ("effort", effort, route.effort.as_deref()),
        ]
        .into_iter()
        .filter(|(_, named, run)| named.is_some_and(|named| Some(named) != *run))
        .map(|(field, _, _)| field.to_owned())
        .collect();
        // Python's `named` carries the caller's runtime, and the model and effort that run.
        if differs.is_empty() {
            return Ok(None);
        }
        let why = format!(
            "recommendation, not acted on: for this need automatic selection would run {key} {} at \
             {}; the named {} is kept",
            said(row.model()),
            route.effort.as_deref().unwrap_or("its default effort"),
            differs.join(", ")
        );
        let mut out = pyjson::dict([
            ("runtime", Py::str(&place.runtime)),
            ("model", Py::opt_str(row.model())),
            ("effort", Py::opt_str(route.effort.as_deref())),
            ("verdict", Py::str(&row.j.verdict)),
            ("by", Py::opt_str(row.j.by.as_deref())),
            ("statement", Py::opt_str(row.j.statement.as_deref())),
            ("differs", strings(&differs)),
            ("why", Py::str(&why)),
        ]);
        if place.node != super::LOCAL {
            out.set("node", Py::str(&place.node));
        }
        Ok(Some((out, why)))
    }

    /// `_sel.public`: what `selection.candidates` records of a row.
    fn public(&self, key: &str, row: &Row, outcome: &str, why: Option<String>) -> Py {
        let place = self.place(key);
        let why = why.unwrap_or_else(|| row.j.why.clone());
        let mut out = pyjson::dict([
            ("runtime", Py::str(&place.runtime)),
            ("model", Py::opt_str(row.model())),
            ("effort", Py::opt_str(row.j.effort.as_deref())),
            ("verdict", Py::str(&row.j.verdict)),
            ("by", Py::opt_str(row.j.by.as_deref())),
            ("statement", Py::opt_str(row.j.statement.as_deref())),
            (
                "capacity",
                Py::opt_str(row.view.as_ref().map(|view| view.state.word())),
            ),
            ("outcome", Py::str(outcome)),
            ("why", Py::str(why)),
        ]);
        if row.j.effort_floor_unverified {
            out.set("effort_floor_unverified", Py::Bool(true));
        }
        if outcome == "selected" && row.attempt {
            out.set("attempt", Py::str("unverified"));
        }
        if !row.j.candidate.source.is_empty() {
            out.set("source", Py::str(&row.j.candidate.source));
        }
        if place.node != super::LOCAL {
            out.set("node", Py::str(&place.node));
        }
        out
    }
}

const GUARD_WORDS: &str = "0.5";

/// `_sel.account`'s outcomes and `_sel.summary`'s line.
#[allow(clippy::too_many_arguments)]
fn account(
    judge: &Judge<'_>,
    listed: &Ordered<Vec<Row>>,
    unlisted: Vec<Py>,
    picked: Option<(&str, usize)>,
    chosen: &str,
    route: &Routing,
    passed_over: &Ordered<String>,
) -> Vec<Py> {
    let mut out = unlisted;
    for (key, rows) in &listed.0 {
        for (i, row) in rows.iter().enumerate() {
            let entry = if picked == Some((key.as_str(), i)) {
                let why = row.selected_why.clone().unwrap_or_else(|| {
                    if row.unknown() {
                        "not established; preferred for exploratory work (D2)".into()
                    } else {
                        "established and chosen".into()
                    }
                });
                judge.public(key, row, "selected", Some(why))
            } else if row.j.verdict == "insufficient" {
                let why = format!(
                    "insufficient by statement {}",
                    said(row.j.statement.as_deref())
                );
                judge.public(key, row, "excluded", Some(why))
            } else if !row.j.usable {
                judge.public(key, row, "excluded", None)
            } else if row.exhausted() {
                judge.public(
                    key,
                    row,
                    "excluded",
                    row.view.as_ref().map(|view| view.why.clone()),
                )
            } else if row.unknown() {
                let why = format!("suitability not established: {}", row.j.why);
                judge.public(key, row, "deferred", Some(why))
            } else if let Some(reason) = passed_over.get(key) {
                let why = format!("established; {reason}");
                judge.public(key, row, "deferred", Some(why))
            } else {
                judge.public(
                    key,
                    row,
                    "deferred",
                    Some("established; another candidate was chosen".into()),
                )
            };
            out.push(entry);
        }
    }
    if picked.is_none() {
        // The runtime's own default ran: nothing above was chosen.
        let place = judge.place(chosen);
        let mut entry = pyjson::dict([
            ("runtime", Py::str(&place.runtime)),
            ("model", Py::None),
            ("effort", Py::None),
            ("verdict", Py::None),
            ("by", Py::None),
            ("statement", Py::None),
            ("capacity", Py::None),
            ("outcome", Py::str("selected")),
            (
                "why",
                Py::str(format!(
                    "the runtime's own default: {}",
                    route
                        .unfulfilled_because
                        .as_deref()
                        .unwrap_or("no candidate was chosen")
                )),
            ),
        ]);
        if place.node != super::LOCAL {
            entry.set("node", Py::str(&place.node));
        }
        out.push(entry);
    }
    out
}

fn gist(why: &str) -> &str {
    let mut why = why;
    for cut in [":", " (", ";", ","] {
        if let Some((head, _)) = why.split_once(cut) {
            why = head;
        }
    }
    why.trim()
}

fn summary(candidates: &[Py]) -> String {
    let text = |c: &Py, name: &str| c.get(name).and_then(Py::as_str).map(str::to_owned);
    let outcome = |c: &Py| text(c, "outcome").unwrap_or_default();
    let picked: Vec<String> = candidates
        .iter()
        .filter(|c| outcome(c) == "selected")
        .map(|c| {
            let attempt = text(c, "attempt")
                .map_or_else(String::new, |attempt| format!(", {attempt} attempt"));
            format!(
                "{} {} ({}{attempt}: {})",
                text(c, "runtime").unwrap_or_default(),
                text(c, "model").unwrap_or_else(|| "(its default)".into()),
                text(c, "verdict").unwrap_or_else(|| "no verdict".into()),
                text(c, "why").unwrap_or_else(|| "None".into()),
            )
        })
        .collect();
    let picked = if picked.is_empty() {
        "nothing".to_owned()
    } else {
        picked.join("; ")
    };
    let mut parts = vec![format!("candidates: selected {picked}")];
    for wanted in ["excluded", "deferred"] {
        let mut kinds: Vec<(String, usize)> = Vec::new();
        let mut total = 0;
        for c in candidates.iter().filter(|c| outcome(c) == wanted) {
            total += 1;
            let why = text(c, "why").filter(|why| !why.is_empty());
            count(
                &mut kinds,
                gist(why.as_deref().unwrap_or("no reason recorded")).to_owned(),
            );
        }
        if total == 0 {
            continue;
        }
        parts.push(format!(
            "{wanted} {total} ({})",
            kinds
                .iter()
                .map(|(kind, n)| format!("{kind}: {n}"))
                .collect::<Vec<_>>()
                .join("; ")
        ));
    }
    parts.join(" | ")
}

fn demanding(need: &Need, route: &Routing) -> bool {
    if need.soft || route.has_source("default") {
        return false;
    }
    !(need.level == "light" && !need.open)
}

fn unfulfilled_within(
    route: &mut Routing,
    got: Option<&Route>,
    tier: &str,
    effort: Option<&str>,
    because: &mut Vec<String>,
    fixed: &str,
) {
    if got.is_some() && !effort.is_some_and(|effort| effort_short(effort, tier)) {
        return;
    }
    let why = if got.is_none() {
        format!(
            "{fixed} has no adequate model and effort for tier {tier}, so it runs with the rest \
             left to the runtime"
        )
    } else {
        format!(
            "the named effort {} is below tier {tier}'s target {}, and it is kept as named",
            repr(effort.unwrap_or_default()),
            said(target_effort(tier))
        )
    };
    route.unfulfilled = Some("fixed_binding");
    route.unfulfilled_because = Some(why.clone());
    because.push(why);
}

/// The inputs a selection records beside what it decides.
struct Inputs(Py, Vec<String>);

impl Inputs {
    fn set(&mut self, name: &str, value: Py) {
        self.0.set(name, value);
    }

    /// `inputs.setdefault("disclosed", []).append(said)`.
    fn disclose(&mut self, said: &str) {
        self.1.push(said.to_owned());
        let all = strings(&self.1);
        self.0.set("disclosed", all);
    }
}

/// `execution_select` over `places`, in catalogue order. `unlisted` is what was excluded before
/// it (`{"runtime", "model", "outcome": "excluded", "why"}` rows), recorded among the candidates.
/// `now` is the instant capacity and holds are judged at.
pub fn choose(
    places: &[Place],
    unlisted: Vec<Py>,
    asked: &Asked<'_>,
    memory: &mut Memory,
    now: f64,
) -> Result<Chosen, String> {
    let mut unlisted = unlisted;
    if places.is_empty() {
        return Err("MARS reports no available runtime".into());
    }
    let judge = Judge {
        readings: places
            .iter()
            .map(|place| {
                capacity::reading(
                    &place.key,
                    &place.runtime,
                    place.report.as_ref(),
                    place.no_report.as_deref(),
                    now,
                )
            })
            .collect(),
        places,
        asked,
        now,
    };
    let runtime = asked.runtime;
    let (model, effort) = (asked.model, asked.effort);
    let requires = asked.requires;
    let mut inputs = Inputs(
        pyjson::dict([
            ("difficulty", Py::str(asked.difficulty)),
            ("runtime", Py::opt_str(runtime)),
            ("model", Py::opt_str(model)),
            ("effort", Py::opt_str(effort)),
            ("requires", strings(requires)),
            ("avoid", Py::opt_str(asked.avoid)),
            ("considered", strings(asked.considered)),
            (
                "prefer",
                Py::opt_str(asked.prefer.map(|key| {
                    places
                        .iter()
                        .find(|place| place.key == key)
                        .map_or(key, |place| place.runtime.as_str())
                })),
            ),
            ("evaluated_at", Py::Float(now)),
            (
                "backends",
                Py::List(places.iter().map(backend_row).collect()),
            ),
            (
                "last_selected",
                Py::Dict(
                    memory
                        .last_selected
                        .iter()
                        .map(|(key, n)| (key.clone(), Py::int(n)))
                        .collect(),
                ),
            ),
        ]),
        Vec::new(),
    );
    let mut because: Vec<String> = asked.considered.to_vec();
    let mut tier: Option<String> = asked.tier.map(str::to_owned);
    let need: Option<Need> = asked
        .need
        .cloned()
        .or_else(|| tier.as_deref().and_then(need_of_tier));
    if let (Some(need), None) = (&need, &tier) {
        tier = Some(tier_of(&need.level, need.open).to_owned());
    }
    if let Some(need) = &need {
        need.validate()?;
    }
    let mut route = Routing {
        required_tier: tier.clone(),
        target_effort: tier.as_deref().and_then(target_effort),
        tier_sources: asked.tier_sources.to_vec(),
        unfulfilled: None,
        unfulfilled_because: None,
        selected_tier: None,
        considered: Vec::new(),
        considered_words: Vec::new(),
        attempt: false,
        effort_floor_unverified: false,
    };
    let tier_words = tier.clone().unwrap_or_else(|| "None".into());
    let (explore, explore_not) = match (&need, asked.requirements) {
        (Some(need), Some(requirements)) => exploratory_allowed(requirements, need),
        (Some(_), None) => (asked.exploratory, None),
        (None, _) => (false, None),
    };
    if let Some(why) = explore_not {
        because.push(why);
    }
    // Every candidate judged, whatever happens to it.
    let mut listed: Ordered<Vec<Row>> = Ordered::default();
    // Why a runtime's still-eligible candidates were not chosen.
    let mut passed_over: Ordered<String> = Ordered::default();
    let mut present: Vec<String> = places.iter().map(|place| place.key.clone()).collect();
    let runtime_of = |key: &str| judge.place(key).runtime.clone();
    let named_only_of = |key: &str| NAMED_ONLY.contains(&judge.place(key).runtime.as_str());
    let mut confirmed: BTreeSet<String> = BTreeSet::new();
    let mut unconfirmed: Ordered<Vec<String>> = Ordered::default();
    let unconfirmed_py = |items: &Ordered<Vec<String>>| {
        Py::Dict(
            items
                .0
                .iter()
                .map(|(key, names)| (key.clone(), strings(names)))
                .collect(),
        )
    };
    if !requires.is_empty() {
        #[allow(clippy::type_complexity)]
        let judged: Vec<(String, Vec<(String, &'static str, String)>)> = present
            .iter()
            .map(|key| {
                let place = judge.place(key);
                (
                    key.clone(),
                    eligibility(&place.backend, &place.runtime, requires),
                )
            })
            .collect();
        inputs.set(
            "eligibility",
            Py::Dict(
                judged
                    .iter()
                    .map(|(key, rows)| {
                        (
                            key.clone(),
                            Py::Dict(
                                rows.iter()
                                    .map(|(name, verdict, evidence)| {
                                        (
                                            name.clone(),
                                            pyjson::dict([
                                                ("verdict", Py::str(*verdict)),
                                                ("scope", Py::str(runtime_of(key))),
                                                ("evidence", Py::str(evidence)),
                                            ]),
                                        )
                                    })
                                    .collect(),
                            ),
                        )
                    })
                    .collect(),
            ),
        );
        let blocked: BTreeMap<&str, Vec<&str>> = judged
            .iter()
            .map(|(key, rows)| {
                (
                    key.as_str(),
                    rows.iter()
                        .filter(|(name, verdict, _)| blocks(name, verdict))
                        .map(|(name, _, _)| name.as_str())
                        .collect(),
                )
            })
            .collect();
        let possible: Vec<String> = present
            .iter()
            .filter(|key| blocked[key.as_str()].is_empty())
            .cloned()
            .collect();
        if possible.is_empty() {
            let words: Vec<String> = blocked
                .iter()
                .map(|(key, names)| {
                    let rows = &judged.iter().find(|(k, _)| k == key).expect("judged").1;
                    let mut names = names.clone();
                    names.sort_unstable();
                    let evidence: Vec<&str> = names
                        .iter()
                        .filter_map(|name| {
                            rows.iter()
                                .find(|(n, _, _)| n == name)
                                .map(|(_, _, e)| e.as_str())
                        })
                        .collect();
                    format!("{key}: {}", evidence.join("; "))
                })
                .collect();
            return Err(unsupported(
                &present.join(", "),
                format!(
                    "no available runtime can be given this work: {}",
                    words.join("; ")
                ),
            ));
        }
        for key in &possible {
            let rows = &judged.iter().find(|(k, _)| k == key).expect("judged").1;
            if rows.iter().all(|(_, verdict, _)| *verdict == "supported") {
                confirmed.insert(key.clone());
            } else {
                let mut names: Vec<String> = rows
                    .iter()
                    .filter(|(_, verdict, _)| *verdict == "unknown")
                    .map(|(name, _, _)| name.clone())
                    .collect();
                names.sort_unstable();
                unconfirmed.insert(key, names);
            }
        }
        let out_blocked: Vec<(&str, &Vec<&str>)> = blocked
            .iter()
            .filter(|(_, names)| !names.is_empty())
            .map(|(key, names)| (*key, names))
            .collect();
        if !out_blocked.is_empty() {
            because.push(format!(
                "cannot be given this work: {}",
                out_blocked
                    .iter()
                    .map(|(key, names)| format!("{key} ({})", names.join(", ")))
                    .collect::<Vec<_>>()
                    .join("; ")
            ));
            for (key, names) in &out_blocked {
                unlisted.push(excluded_row(
                    judge.place(key),
                    None,
                    &format!(
                        "capability gate: lacks or is not known to have {}",
                        names.join(", ")
                    ),
                ));
            }
        }
        present = possible;
    }
    let eligible_all = present.clone();
    let mut active = false;
    if let (Some(_), Some(need)) = (&tier, &need) {
        for key in &present {
            if !named_only_of(key) && judge.informed(key, need, explore)? {
                active = true;
                break;
            }
        }
    }
    let forced: Vec<&str> = need.as_ref().map_or_else(Vec::new, forced_sources);
    let forced_auto = !forced.is_empty() && runtime.is_none() && model.is_none();
    if let Some(need) = need.as_ref().filter(|_| forced_auto && !active) {
        let mut offers_models = false;
        for key in &present {
            if !named_only_of(key)
                && judge
                    .judged(key, need, None, None)?
                    .iter()
                    .any(|row| row.model().is_some())
            {
                offers_models = true;
                break;
            }
        }
        if offers_models {
            return Err(unsupported(
                &present.join(", "),
                forced_words(
                    &forced,
                    "no standing suitability statement speaks of any model a capability-eligible \
                     runtime offers",
                ),
            ));
        }
    }
    if tier.is_some() && !active {
        route.unfulfilled = Some("no_catalogue_metadata");
        let why = "no standing suitability statement speaks of any model a capability-eligible \
                   runtime offers, so the runtime's own defaults are used";
        route.unfulfilled_because = Some(why.into());
        because.push(format!("tier {tier_words} not applied: {why}"));
    }
    if let (Some(model), None) = (model, runtime) {
        let offered: Vec<String> = present
            .iter()
            .filter(|key| models_of(&judge.place(key).backend).contains(model))
            .cloned()
            .collect();
        if offered.is_empty() {
            return Err(unsupported(
                &present.join(", "),
                format!(
                    "model {} was requested explicitly and no eligible runtime's catalogue offers \
                     it; refusing rather than running a different model",
                    repr(model)
                ),
            ));
        }
        because.push(format!(
            "model {} is offered by {}",
            repr(model),
            list_repr(&offered)
        ));
        present = offered;
    }
    let mut excluded: Vec<String> = Vec::new();
    // How old what selection decided on was: native asks each node's MARS as it selects.
    {
        let reports: Vec<(&Place, &Value)> = places
            .iter()
            .filter_map(|place| Some((place, place.report.as_ref().filter(|r| r.is_object())?)))
            .collect();
        let held = !reports.is_empty() || places.iter().any(|p| p.no_report.is_none());
        let mut pending: Vec<&str> = reports
            .iter()
            .filter(|(_, r)| r.get("pending") == Some(&Value::Bool(true)))
            .map(|(place, _)| place.key.as_str())
            .collect();
        pending.sort_unstable();
        inputs.set(
            "capacity_age",
            pyjson::dict([
                ("held_s", if held { Py::Float(0.0) } else { Py::None }),
                (
                    "mars_age_s",
                    Py::Dict(
                        reports
                            .iter()
                            .map(|(place, r)| {
                                (
                                    place.key.clone(),
                                    Num::read(r.get("ageSeconds")).map_or(Py::None, |age| age.py),
                                )
                            })
                            .collect(),
                    ),
                ),
                (
                    "pending",
                    Py::List(pending.into_iter().map(Py::str).collect()),
                ),
            ]),
        );
    }
    inputs.set("holds", holds_py(asked.holds));
    let chosen: String;
    // The picked candidate: its place and its index among that place's listed rows.
    let mut picked: Option<(String, usize)> = None;
    let mut filled_model: Option<String> = None;
    let mut filled_effort: Option<String> = None;
    if let Some(runtime) = runtime {
        let named: Vec<String> = present
            .iter()
            .filter(|key| judge.place(key).runtime == runtime)
            .cloned()
            .collect();
        if named.is_empty() {
            let known = places.iter().find(|place| place.runtime == runtime);
            if let Some(place) = known {
                let words: Vec<String> = {
                    let mut rows = eligibility(&place.backend, runtime, requires);
                    rows.sort_by(|a, b| a.0.cmp(&b.0));
                    rows.iter()
                        .filter(|(name, verdict, _)| blocks(name, verdict))
                        .map(|(name, _, evidence)| format!("{name} ({evidence})"))
                        .collect()
                };
                return Err(unsupported(
                    runtime,
                    format!(
                        "it is available but cannot be given this work: {}",
                        words.join(", ")
                    ),
                ));
            }
            return Err(format!("{runtime} is not available: MARS does not list it"));
        }
        // The runtime was named, not the node: its places are ranked as automatic selection ranks
        // runtimes, and the one named for is then kept exactly as named.
        chosen = if named.len() == 1 {
            named[0].clone()
        } else if let Some(prefer) = asked.prefer.filter(|p| named.iter().any(|k| k == p)) {
            prefer.to_owned()
        } else {
            let views: Ordered<View> = Ordered(
                named
                    .iter()
                    .map(|key| {
                        let reading = &judge.readings[judge.index(key)];
                        (key.clone(), judge.view(key, reading, model))
                    })
                    .collect(),
            );
            let open: Vec<String> = named
                .iter()
                .filter(|key| {
                    views
                        .get(key)
                        .is_some_and(|view| view.state != State::Exhausted)
                })
                .cloned()
                .collect();
            let among = if open.is_empty() { &named } else { &open };
            // A named runtime ages nothing: only an automatic choice changes the guard's counts.
            let (key, account, ..) = judge.by_capacity(among, &views, &mut memory.clone());
            because.extend(account);
            key
        };
        let place = judge.place(&chosen);
        because.push(format!("runtime {runtime} was requested explicitly"));
        if model::effort_conflicts(&place.backend, model, effort) {
            return Err(unsupported(
                runtime,
                format!(
                    "{}; refused, and nothing was substituted",
                    conflict_words(runtime, model, effort.unwrap_or_default())
                ),
            ));
        }
        if !requires.is_empty() {
            let mut unsure: Vec<String> = eligibility(&place.backend, runtime, requires)
                .into_iter()
                .filter(|(_, verdict, _)| *verdict == "unknown")
                .map(|(name, _, _)| name)
                .collect();
            unsure.sort_unstable();
            if !unsure.is_empty() {
                let said = format!(
                    "{chosen} was named; whether it has {} is NOT established (MARS reports \
                     neither)",
                    list_repr(&unsure)
                );
                because.push(said.clone());
                inputs.set(
                    "unconfirmed",
                    Py::Dict(vec![(chosen.clone(), strings(&unsure))]),
                );
                inputs.disclose(&said);
            }
        }
        if active {
            let need = need.as_ref().expect("an active selection has a need");
            let (got, considered, judged) =
                judge.candidate_on(&chosen, need, model, effort, explore)?;
            for (entry, words) in considered {
                route.considered.push(entry);
                route.considered_words.push((chosen.clone(), words));
            }
            listed.insert(&chosen, judged);
            if let Some((got, i)) = &got {
                picked = Some((chosen.clone(), *i));
                filled_model = if model.is_some() {
                    None
                } else {
                    got.model.clone()
                };
                filled_effort = if effort.is_some() {
                    None
                } else {
                    got.effort.clone()
                };
                route.selected_tier = got.tier;
                because.push(format!(
                    "tier {tier_words} filled inside {chosen}: {} ({}) at {}",
                    said(got.model.as_deref()),
                    said(got.tier),
                    said(got.effort.as_deref())
                ));
            }
            unfulfilled_within(
                &mut route,
                got.as_ref().map(|(route, _)| route),
                &tier_words,
                effort,
                &mut because,
                &format!("runtime {chosen}"),
            );
            if got.is_none() && model.is_none() {
                let backend = &judge.place(&chosen).backend;
                let rows = listed.get_mut(&chosen).expect("just listed");
                if let Some(i) = Judge::fallback_for(backend, rows) {
                    picked = Some((chosen.clone(), i));
                    let row = &mut rows[i];
                    filled_model = row.j.candidate.model.clone();
                    filled_effort = if effort.is_some() {
                        None
                    } else {
                        row.j.send_effort.clone()
                    };
                    row.attempt = true;
                    row.selected_why = Some(format!(
                        "unverified attempt: runtime {chosen} was named and kept; it offers no \
                         model with established suitability for this need, and this one's \
                         suitability is not established"
                    ));
                    route.attempt = true;
                    let words = format!(
                        "runtime {chosen} was named and offers no established model for this \
                         need; {}; recorded as an unverified attempt",
                        fallback_said(row, "named runtime")
                    );
                    because.push(words.clone());
                    inputs.disclose(&words);
                }
            }
        }
        // Said, never acted on: a named runtime is not substituted.
        let backend = &judge.place(&chosen).backend;
        let reading = &judge.readings[judge.index(&chosen)];
        let view = judge.view(&chosen, reading, model.or(filled_model.as_deref()));
        let _ = backend;
        inputs.set("capacity", Py::Dict(vec![(chosen.clone(), view.compact())]));
        if view.state == State::Exhausted {
            let words = format!("{}; run as named, not substituted", view.why);
            because.push(words.clone());
            inputs.disclose(&words);
        }
    } else {
        let named_only: Vec<String> = present
            .iter()
            .filter(|key| named_only_of(key))
            .cloned()
            .collect();
        if !named_only.is_empty() {
            present.retain(|key| !named_only.contains(key));
            if present.is_empty() {
                return Err(format!(
                    "of the available runtimes only {} could take this work, and automatic \
                     selection does not use {}: it runs only when named",
                    list_repr(&named_only),
                    list_repr(&named_only)
                ));
            }
            because.push(format!(
                "{} not considered: it runs only when named",
                list_repr(&named_only)
            ));
            for key in &named_only {
                unlisted.push(excluded_row(
                    judge.place(key),
                    None,
                    "named-only: automatic selection does not use it; it runs only when named",
                ));
            }
            inputs.set("named_only", strings(&named_only));
        }
        // A conflict dies at launch, so it is not a candidate.
        let clashing: Vec<String> = present
            .iter()
            .filter(|key| model::effort_conflicts(&judge.place(key).backend, model, effort))
            .cloned()
            .collect();
        if !clashing.is_empty() {
            let mut words = conflict_words(&clashing.join(", "), model, effort.unwrap_or_default());
            present.retain(|key| !clashing.contains(key));
            if present.is_empty() {
                return Err(unsupported(
                    &clashing.join(", "),
                    format!(
                        "{words}; nothing else can take this work, so it is refused, and nothing \
                         was substituted"
                    ),
                ));
            }
            words.push_str("; not considered");
            for key in &clashing {
                unlisted.push(excluded_row(
                    judge.place(key),
                    model,
                    "the named model and effort conflict on it (they would fail at launch)",
                ));
            }
            because.push(words.clone());
            inputs.disclose(&words);
        }
        // The tuple each runtime would run, before anything is judged on it: a held model yields to
        // its sibling, so holds are asked per tuple.
        let mut routes: Ordered<(Route, usize)> = Ordered::default();
        if active {
            let need = need.as_ref().expect("an active selection has a need");
            for key in present.clone() {
                let (got, considered, judged) =
                    judge.candidate_on(&key, need, model, effort, explore)?;
                for (entry, words) in considered {
                    route.considered.push(entry);
                    route.considered_words.push((key.clone(), words));
                }
                listed.insert(&key, judged);
                if let Some(got) = got {
                    routes.insert(&key, got);
                }
            }
            if !routes.is_empty() {
                let unsuited: Vec<String> = present
                    .iter()
                    .filter(|key| routes.get(key).is_none())
                    .cloned()
                    .collect();
                if !unsuited.is_empty() {
                    because.push(format!(
                        "no suitable model for this need on {}",
                        unsuited
                            .iter()
                            .map(|key| format!(
                                "{key} ({})",
                                unsuited_words(listed.get(key).map_or(&[][..], Vec::as_slice))
                            ))
                            .collect::<Vec<_>>()
                            .join("; ")
                    ));
                    inputs.set("unsuited", strings(&unsuited));
                }
                present.retain(|key| routes.get(key).is_some());
                if routes
                    .0
                    .iter()
                    .any(|(_, (route, _))| route.exploratory && explore)
                {
                    because.push(
                        "exploratory work with a stated done_when: a model whose suitability is \
                         not established is preferred where one can take it (owner, D2)"
                            .into(),
                    );
                }
            } else if forced_auto {
                return Err(unsupported(
                    &present.join(", "),
                    forced_words(
                        &forced,
                        &format!(
                            "no candidate whose suitability is established survives: {}",
                            considered_words(&route, &present)
                        ),
                    ),
                ));
            } else if model.is_some() || effort.is_some() {
                let fixed = format!(
                    "the named {}",
                    if model.is_some() { "model" } else { "effort" }
                );
                unfulfilled_within(&mut route, None, &tier_words, effort, &mut because, &fixed);
            } else if route.has_source("default")
                || need.soft
                || (need.level == "light" && !need.open)
            {
                // Nobody asked for this tier, so missing it refuses nothing.
                let soft = route.has_source("default") || need.soft;
                let word = if soft { "soft" } else { "light" };
                for key in &present {
                    let Some(rows) = listed.get_mut(key) else {
                        continue;
                    };
                    if let Some(i) = Judge::fallback_row(rows) {
                        let mut got = route_of(&rows[i]);
                        got.exploratory = false;
                        routes.insert(key, (got, i));
                        rows[i].selected_why = Some(format!(
                            "suitability not established (fallback for {word} work)"
                        ));
                    }
                }
                let bare: Vec<String> = present
                    .iter()
                    .filter(|key| {
                        !listed
                            .get(key)
                            .is_some_and(|rows| rows.iter().any(|row| row.model().is_some()))
                    })
                    .cloned()
                    .collect();
                let before = present.clone();
                if !routes.is_empty() {
                    present.retain(|key| routes.get(key).is_some());
                } else if !bare.is_empty() {
                    present = bare;
                } else {
                    return Err(unsupported(
                        &before.join(", "),
                        format!(
                            "no adequate model and effort for the {word} need (tier {tier_words}) \
                             survives, and no model whose suitability is not established can take \
                             it either (each is insufficient by the owner's statement, refused, \
                             short of the effort floor, or held or exhausted): {}",
                            considered_words(&route, &before)
                        ),
                    ));
                }
                let used = if routes.is_empty() {
                    "; the runtime's own defaults are used, as the runtime offers no model to \
                     choose"
                        .to_owned()
                } else {
                    format!(
                        "; a model whose suitability is not established is used (fallback for \
                         {word} work): {}",
                        routes
                            .0
                            .iter()
                            .map(|(key, (got, _))| format!("{key} {}", said(got.model.as_deref())))
                            .collect::<Vec<_>>()
                            .join(", ")
                    )
                };
                let why = format!(
                    "no adequate model and effort for the {} {tier_words} survives: {}{used}",
                    if soft {
                        "default tier"
                    } else {
                        "light need, tier"
                    },
                    considered_words(&route, &present)
                );
                if !routes.is_empty() || !soft {
                    inputs.disclose(&why);
                }
                route.unfulfilled = Some("no_adequate_tuple");
                route.unfulfilled_because = Some(why.clone());
                because.push(why);
            } else {
                // Demanding, noncritical work with nothing established left: an explicit
                // discovered model as an unverified attempt, else refused.
                let tried = judge.unverified_routes(
                    &present,
                    &mut listed,
                    (!requires.is_empty()).then_some(&confirmed),
                    true,
                );
                if tried.is_empty() {
                    return Err(unsupported(
                        &present.join(", "),
                        format!(
                            "no adequate model and effort for tier {tier_words} (at least {}) \
                             survives: {}; no discovered model nothing is established for could be \
                             tried either (none usable, or the required capabilities are not \
                             confirmed); the tier is not lowered, and a coordinator may authorize \
                             a new execution",
                            said(target_effort(&tier_words)),
                            considered_words(&route, &present)
                        ),
                    ));
                }
                for (key, (got, model)) in &tried.0 {
                    let i = listed
                        .get(key)
                        .and_then(|rows| {
                            rows.iter().position(|r| r.model() == Some(model.as_str()))
                        })
                        .expect("an attempted row is listed");
                    routes.insert(key, (got.clone(), i));
                }
                present.retain(|key| routes.get(key).is_some());
                let why = format!(
                    "no model with established suitability for this need (tier {tier_words}) is \
                     available: {}; an UNVERIFIED ATTEMPT is made on {}, whose suitability for \
                     this need is not established",
                    considered_words(&route, &present),
                    tried
                        .0
                        .iter()
                        .map(|(key, (_, model))| format!("{key} {model}"))
                        .collect::<Vec<_>>()
                        .join(", ")
                );
                inputs.disclose(&why);
                route.unfulfilled = Some("no_adequate_tuple");
                route.unfulfilled_because = Some(why.clone());
                route.attempt = true;
                because.push(why);
            }
        } else if let Some(need) = need
            .as_ref()
            .filter(|need| model.is_none() && forced.is_empty() && demanding(need, &route))
        {
            // Nothing stands anywhere and the work is demanding.
            for key in &present {
                let (_, _, rows) = judge.candidate_on(key, need, None, effort, false)?;
                listed.insert(
                    key,
                    rows.into_iter()
                        .filter(|row| row.model().is_some())
                        .collect(),
                );
            }
            let tried = judge.unverified_routes(
                &present,
                &mut listed,
                (!requires.is_empty()).then_some(&confirmed),
                true,
            );
            let bare: Vec<String> = present
                .iter()
                .filter(|key| listed.get(key).is_none_or(Vec::is_empty))
                .cloned()
                .collect();
            if !tried.is_empty() {
                for (key, (got, model)) in &tried.0 {
                    let i = listed
                        .get(key)
                        .and_then(|rows| {
                            rows.iter().position(|r| r.model() == Some(model.as_str()))
                        })
                        .expect("an attempted row is listed");
                    routes.insert(key, (got.clone(), i));
                }
                present.retain(|key| routes.get(key).is_some());
                let why = format!(
                    "nothing stands for any model an eligible runtime offers; an UNVERIFIED \
                     ATTEMPT is made on {}, sent explicitly, whose suitability for this need is \
                     not established",
                    tried
                        .0
                        .iter()
                        .map(|(key, (_, model))| format!("{key} {model}"))
                        .collect::<Vec<_>>()
                        .join(", ")
                );
                inputs.disclose(&why);
                route.attempt = true;
                because.push(why);
            } else if !bare.is_empty() {
                present = bare;
                because.push(format!(
                    "{} list no model to choose, so the runtime's own default is used",
                    list_repr(&present)
                ));
            } else {
                return Err(unsupported(
                    &present.join(", "),
                    format!(
                        "nothing stands for any model an eligible runtime offers, and no \
                         discovered model can be tried for this {}{} work (tier {tier_words}): \
                         {}; it is not run on an excluded model or an implicit runtime default. \
                         Name a runtime and model, or a coordinator may authorize a new execution",
                        need.level,
                        if need.open { " open" } else { "" },
                        unusable_words(
                            &present,
                            &listed,
                            (!requires.is_empty()).then_some(&confirmed)
                        )
                    ),
                ));
            }
        }
        // Exhaustion first, before review avoidance.
        let views: Ordered<View> = Ordered(
            present
                .iter()
                .map(|key| {
                    let reading = &judge.readings[judge.index(key)];
                    let running = match routes.get(key) {
                        Some((got, _)) => got.model.as_deref(),
                        None => model,
                    };
                    (key.clone(), judge.view(key, reading, running))
                })
                .collect(),
        );
        inputs.set("capacity", Judge::compact_capacity(&views));
        because.push(format!(
            "capacity, each by its own report and the quota holds: {}",
            views
                .0
                .iter()
                .map(|(_, view)| view.why.as_str())
                .collect::<Vec<_>>()
                .join("; ")
        ));
        let exhausted = |key: &str| {
            views
                .get(key)
                .is_some_and(|view| view.state == State::Exhausted)
        };
        let mut open: Vec<String> = present
            .iter()
            .filter(|key| !exhausted(key))
            .cloned()
            .collect();
        let mut out: Vec<String> = present
            .iter()
            .filter(|key| exhausted(key))
            .cloned()
            .collect();
        if open.is_empty() {
            let Some(model) = model else {
                return Err(all_exhausted(&views, now));
            };
            // A named model is not substituted and not refused for capacity.
            let words = format!(
                "model {} was named and every runtime offering it is held or exhausted: {}; run \
                 as named, not substituted",
                repr(model),
                views
                    .0
                    .iter()
                    .map(|(_, view)| view.why.as_str())
                    .collect::<Vec<_>>()
                    .join("; ")
            );
            because.push(words.clone());
            inputs.disclose(&words);
            open = present.clone();
            out.clear();
        }
        if !out.is_empty() {
            because.push(format!("excluded as exhausted: {}", list_repr(&out)));
        }
        if let Some(avoid) = asked.avoid {
            let others: Vec<String> = open
                .iter()
                .filter(|key| judge.place(key).runtime != avoid)
                .cloned()
                .collect();
            if !others.is_empty() {
                because.push(format!(
                    "review: the reviewed work ran on {avoid}; it is avoided so the review runs on \
                     a different runtime"
                ));
                // Every place of that runtime, or its name where it was not among them, as
                // Python lists the avoided runtime whether or not it could have run.
                let mut avoided: Vec<String> = places
                    .iter()
                    .filter(|place| place.runtime == avoid)
                    .map(|place| place.key.clone())
                    .collect();
                if avoided.is_empty() {
                    avoided.push(avoid.to_owned());
                }
                for key in &avoided {
                    passed_over.insert(
                        key,
                        "review independence: the reviewed work ran on this runtime".into(),
                    );
                }
                out.extend(avoided);
                open = others;
            } else {
                let held = if named_only.is_empty() {
                    String::new()
                } else {
                    format!(" ({} run only when named)", list_repr(&named_only))
                };
                because.push(format!(
                    "review: the reviewed work ran on {avoid} and no other runtime is available \
                     and unexhausted{held}; independence by runtime was not achievable"
                ));
                inputs.disclose(&format!(
                    "this review runs on {avoid}, the runtime the reviewed work ran on: nothing \
                     else could take it, so it is not independent by runtime"
                ));
            }
        }
        for key in named_only.iter().chain(out.iter()) {
            if !excluded.contains(key) {
                excluded.push(key.clone());
            }
        }
        // Confirmed before unconfirmed, among what is left.
        if !requires.is_empty() {
            let sure: Vec<String> = open
                .iter()
                .filter(|key| confirmed.contains(*key))
                .cloned()
                .collect();
            if !sure.is_empty() {
                if sure.len() < open.len() {
                    let mut others: Vec<&str> = open
                        .iter()
                        .filter(|key| !sure.contains(key))
                        .map(String::as_str)
                        .collect();
                    others.sort_unstable();
                    because.push(format!(
                        "required {}: confirmed on {}, preferred over {}, where it is not \
                         established",
                        list_repr(requires),
                        list_repr(&sure),
                        list_repr(&others)
                    ));
                }
                for key in &open {
                    if !sure.contains(key) {
                        passed_over.insert(
                            key,
                            format!(
                                "not confirmed for {}; a runtime confirmed for them was preferred",
                                list_repr(requires)
                            ),
                        );
                    }
                }
                open = sure;
            } else {
                let left: Ordered<Vec<String>> = Ordered(
                    open.iter()
                        .map(|key| {
                            (
                                key.clone(),
                                unconfirmed.get(key).cloned().unwrap_or_default(),
                            )
                        })
                        .collect(),
                );
                let mut sorted = open.clone();
                sorted.sort_unstable();
                let words = format!(
                    "no runtime left to choose from is known to have {}; chosen among {}, so \
                     whether the chosen one can do it is NOT established",
                    list_repr(requires),
                    list_repr(&sorted)
                );
                because.push(words.clone());
                inputs.set("unconfirmed", unconfirmed_py(&left));
                inputs.disclose(&words);
            }
        }
        // The least sufficient, after every gate and preference above.
        let adequate_open = open.clone();
        if !routes.is_empty() {
            let row_of = |key: &str| -> &Row {
                let (_, i) = routes.get(key).expect("every open place has a route");
                &listed.get(key).expect("a routed place is listed")[*i]
            };
            let least = open
                .iter()
                .map(|key| rank(row_of(key)))
                .min()
                .expect("something is open");
            because.push(format!(
                "tier {tier_words}: least sufficient of {}",
                open.iter()
                    .map(|key| format!(
                        "{key} {} at {}",
                        said(routes.get(key).and_then(|(got, _)| got.model.as_deref())),
                        said(row_of(key).j.effort.as_deref())
                    ))
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
            for key in &open {
                if rank(row_of(key)) != least {
                    passed_over.insert(
                        key,
                        "a less strong sufficient candidate elsewhere was preferred (least \
                         sufficient first)"
                            .into(),
                    );
                }
            }
            open.retain(|key| rank(row_of(key)) == least);
        }
        inputs.set("candidates", Py::List(open.iter().map(Py::str).collect()));
        // A held handle's place: the exact one, else the same runtime elsewhere is not continuity.
        let continuing = asked
            .prefer
            .filter(|prefer| open.iter().any(|key| key == prefer));
        // Expiring capacity may favour a stronger suitable model (owner, D3).
        let stronger = if !routes.is_empty()
            && model.is_none()
            && continuing.is_none()
            && !routes
                .0
                .iter()
                .any(|(_, (got, _))| (got.exploratory && explore) || got.unverified)
        {
            judge.stronger(&adequate_open, &open, &routes, &listed)
        } else {
            (None, None)
        };
        if let Some(why) = &stronger.1 {
            because.push(why.clone());
        }
        if let Some(continuing) = continuing {
            chosen = continuing.to_owned();
            because.push(format!(
                "continuing on {chosen}: the runtime this participant's handle here already runs on"
            ));
        } else if let Some((key, i)) = stronger.0 {
            let row = &listed.get(&key).expect("listed")[i];
            routes.insert(&key, (route_of(row), i));
            chosen = key;
        } else {
            if let Some(prefer) = asked.prefer {
                let runtime = places
                    .iter()
                    .find(|place| place.key == prefer)
                    .map_or(prefer, |place| place.runtime.as_str());
                if named_only.iter().any(|key| key == prefer) {
                    because.push(format!(
                        "the handle here runs on {runtime}, which runs only when named; not \
                         continued"
                    ));
                } else {
                    because.push(format!(
                        "the handle here runs on {prefer}, which cannot take this work now; not \
                         continued"
                    ));
                }
            }
            // Comparable recorded work may pass over an eligible place it shows evidently worse,
            // before capacity paces the rest (`execution_select`; owner, 2026-12-03).
            if let Some(evidence) = asked.evidence.filter(|_| open.len() > 1) {
                let places: Vec<(String, String, Option<String>)> = open
                    .iter()
                    .map(|key| {
                        (
                            key.clone(),
                            judge.place(key).runtime.clone(),
                            routes.get(key).and_then(|(got, _)| got.model.clone()),
                        )
                    })
                    .collect();
                let pref = mentis_ops::evidence::prefer(&places, &evidence.tallies);
                // No comparable attempt on any place: nothing learned, recorded as before.
                if pref.places.iter().any(|(_, seen)| *seen != Py::None) {
                    inputs.set(
                        "evidence",
                        pyjson::dict([
                            ("basis", Py::str("comparable recorded work")),
                            ("comparable", evidence.profile.to_py()),
                            ("places", pref.places_py()),
                            ("deferred", pref.deferred_py()),
                        ]),
                    );
                    because.push(pref.said.clone());
                }
                for (key, why) in &pref.deferred {
                    passed_over.insert(key, why.clone());
                }
                open.retain(|key| !pref.deferred.iter().any(|(k, _)| k == key));
            }
            let (key, account, ranking, ..) = judge.by_capacity(&open, &views, memory);
            inputs.set("ranking", ranking);
            because.extend(account);
            chosen = key;
        }
        if !routes.is_empty() {
            let (got, i) = routes.get(&chosen).expect("the chosen place has a route");
            picked = Some((chosen.clone(), *i));
            filled_model = if model.is_some() {
                None
            } else {
                got.model.clone()
            };
            filled_effort = if effort.is_some() {
                None
            } else {
                got.effort.clone()
            };
            route.selected_tier = got.tier;
            unfulfilled_within(
                &mut route,
                Some(got),
                &tier_words,
                effort,
                &mut because,
                "the named effort",
            );
        }
    }
    let place = judge.place(&chosen);
    if let Some(need) = need
        .as_ref()
        .filter(|_| !active && model.is_none() && picked.is_none())
    {
        // Nothing is informed, so the runtime's own default runs -- unless it has none.
        let (_, _, rows) = judge.candidate_on(&chosen, need, None, effort, false)?;
        listed.insert(
            &chosen,
            rows.iter()
                .filter(|row| row.model().is_some())
                .cloned()
                .collect(),
        );
        let demanding_here = runtime.is_some() && demanding(need, &route);
        let tried = if demanding_here {
            judge.unverified_routes(std::slice::from_ref(&chosen), &mut listed, None, false)
        } else {
            Ordered::default()
        };
        if demanding_here
            && tried.is_empty()
            && listed.get(&chosen).is_some_and(|rows| !rows.is_empty())
        {
            return Err(unsupported(
                &chosen,
                format!(
                    "runtime {chosen} was named and nothing stands for any model it offers; none \
                     can be tried for this demanding work (tier {tier_words}): {}; it is not run \
                     on an excluded model or an implicit default. Name the model too",
                    unusable_words(std::slice::from_ref(&chosen), &listed, None)
                ),
            ));
        }
        let found = if let Some((_, model)) = tried.get(&chosen) {
            let rows = listed.get(&chosen).expect("listed");
            let i = rows
                .iter()
                .position(|row| row.model() == Some(model.as_str()))
                .expect("the attempted row is listed");
            picked = Some((chosen.clone(), i));
            filled_model = rows[i].j.candidate.model.clone();
            filled_effort = if effort.is_some() {
                None
            } else {
                rows[i].j.send_effort.clone()
            };
            let words = format!(
                "no model with established suitability for this need (tier {tier_words}) is \
                 available on the named runtime; an UNVERIFIED ATTEMPT is made on {chosen} {model}, \
                 sent explicitly, whose suitability for this need is not established"
            );
            because.push(words.clone());
            inputs.disclose(&words);
            route.attempt = true;
            None
        } else {
            // `_fallback_for` over every row, the runtime's default included.
            Judge::fallback_for(&place.backend, &rows).and_then(|i| rows[i].model())
        };
        if let Some(model) = found {
            let rows = listed.get_mut(&chosen).expect("listed");
            let i = rows
                .iter()
                .position(|row| row.model() == Some(model))
                .expect("a fallback names a model");
            picked = Some((chosen.clone(), i));
            let row = &mut rows[i];
            filled_model = row.j.candidate.model.clone();
            filled_effort = if effort.is_some() {
                None
            } else {
                row.j.send_effort.clone()
            };
            row.selected_why = Some(format!(
                "unverified attempt: no model with established suitability for this need is \
                 available on {chosen}, and its own default cannot be used (it names none, or the \
                 owner states it insufficient); this one's suitability is not established"
            ));
            let words = format!(
                "{chosen} names no default model; {}; recorded as an unverified attempt",
                fallback_said(row, "work with nothing established")
            );
            because.push(words.clone());
            inputs.disclose(&words);
        }
    }
    if runtime.is_none() {
        for key in &present {
            if *key != chosen {
                passed_over.setdefault(
                    key,
                    format!(
                        "{chosen} was chosen over it by continuity, capacity ranking, rotation or \
                         catalogue order (see because)"
                    ),
                );
            }
        }
    }
    inputs.set("eligible", Py::List(present.iter().map(Py::str).collect()));
    inputs.set("excluded", Py::List(excluded.iter().map(Py::str).collect()));
    memory.selections += 1;
    memory
        .last_selected
        .insert(chosen.clone(), memory.selections);
    let req_effort = effort.map(str::to_owned).or_else(|| filled_effort.clone());
    let running = model.map(str::to_owned).or_else(|| filled_model.clone());
    if let Some(effort) = effort {
        because.push(format!("effort {} was requested explicitly", repr(effort)));
        let support = effort_support(&place.backend, running.as_deref(), effort);
        inputs.set("effort_support", Py::str(support));
        if support != "supported" {
            let on = running
                .as_ref()
                .map_or_else(String::new, |model| format!(" for {model}"));
            let words = format!(
                "effort {} is {support} on {chosen}{on}; passed exactly as named",
                repr(effort)
            );
            because.push(words.clone());
            inputs.disclose(&words);
        }
    } else if let Some(effort) = &filled_effort {
        because.push(format!("effort {} from tier {tier_words}", repr(effort)));
    }
    if let Some(model) = model {
        because.push(format!("model {} was requested explicitly", repr(model)));
        if let Some(refused) = refused_words(&place.backend, &chosen, model) {
            let words = format!("{refused}; run exactly as named, not substituted");
            because.push(words.clone());
            inputs.disclose(&words);
        }
        if model::candidates_of(&place.backend)
            .iter()
            .any(|candidate| {
                candidate.tools == "unsupported"
                    && (candidate.model.as_deref() == Some(model)
                        || candidate.aliases.iter().any(|alias| alias == model))
            })
        {
            let words = format!(
                "MARS reports model {} cannot use tools; run exactly as named, not substituted",
                repr(model)
            );
            because.push(words.clone());
            inputs.disclose(&words);
        }
        if let Some(runtime) = runtime
            && !models_of(&place.backend).contains(model) {
                let words = format!(
                    "model {} is not in {runtime}'s catalogue; run exactly as named",
                    repr(model)
                );
                because.push(words.clone());
                inputs.disclose(&words);
            }
    } else if let Some(model) = &filled_model {
        because.push(format!("model {} from tier {tier_words}", repr(model)));
    } else {
        because.push("no model chosen: the runtime's own default is used".into());
    }
    // What will run, as far as is known before it does.
    let effective = running
        .clone()
        .or_else(|| default_model(&place.backend).map(str::to_owned));
    inputs.set("effective_model", Py::opt_str(effective.as_deref()));
    let picked_floor = picked.as_ref().is_some_and(|(key, i)| {
        listed
            .get(key)
            .and_then(|rows| rows.get(*i))
            .is_some_and(|row| row.j.effort_floor_unverified)
    });
    if picked_floor && effort.is_none() {
        route.effort_floor_unverified = true;
        let need = need.as_ref().expect("a judged row has a need");
        let model = picked
            .as_ref()
            .and_then(|(key, i)| listed.get(key)?.get(*i)?.model())
            .unwrap_or("None");
        because.push(format!(
            "effort not sent: which efforts {model} takes is not known, so the floor {} is not \
             verified (effort_floor_unverified)",
            need.effort_floor()
        ));
    }
    if let Some(need) = need.as_ref().filter(|_| !active) {
        // Nothing stands for any model here: every model offered is still recorded.
        for key in &eligible_all {
            if listed.get(key).is_none() {
                let rows = judge
                    .judged(key, need, None, None)?
                    .into_iter()
                    .filter(|row| row.model().is_some())
                    .collect();
                listed.insert(key, rows);
            }
        }
    }
    if let Some((key, i)) = &picked
        && let Some(row) = listed.get_mut(key).and_then(|rows| rows.get_mut(*i))
            && !row.established() && !(explore && row.selected_why.is_none()) {
                // Chosen for work that is not exploratory: an unverified attempt.
                row.attempt = true;
                if row.selected_why.is_none() {
                    row.selected_why = Some(UNVERIFIED_WHY.into());
                }
                route.attempt = true;
            }
    if let Some(need) = &need {
        let candidates = account(
            &judge,
            &listed,
            unlisted,
            picked.as_ref().map(|(key, i)| (key.as_str(), *i)),
            &chosen,
            &route,
            &passed_over,
        );
        let line = summary(&candidates);
        let mut needed = pyjson::dict([
            ("level", Py::str(&need.level)),
            ("open", Py::Bool(need.open)),
        ]);
        needed.set("soft", Py::Bool(need.soft));
        needed.set("sources", strings(&need.sources));
        let mut selection = pyjson::dict([("need", needed)]);
        if explore {
            selection.set("exploratory", Py::Bool(true));
        }
        if route.attempt {
            selection.set("attempt", Py::str("unverified"));
        }
        selection.set("candidates", Py::List(candidates));
        because.push(line);
        if (runtime.is_some() || model.is_some() || effort.is_some()) && active
            && let Some((recommendation, why)) = judge.recommend(
                &eligible_all,
                need,
                running.as_deref().filter(|_| model.is_some()),
                req_effort.as_deref().filter(|_| effort.is_some()),
            )? {
                selection.set("recommendation", recommendation);
                because.push(why);
            }
        inputs.set("selection", selection);
    }
    inputs.set("routing", route.py());
    let row = picked
        .as_ref()
        .and_then(|(key, i)| listed.get(key)?.get(*i).cloned());
    let why = row.as_ref().map_or_else(
        || "no catalogue model was chosen; the runtime's own default is used".to_owned(),
        |row| {
            row.selected_why.clone().unwrap_or_else(|| {
                if row.unknown() {
                    "not established; preferred for exploratory work (D2)".into()
                } else {
                    "established and chosen".into()
                }
            })
        },
    );
    Ok(Chosen {
        place: judge.index(&chosen),
        model: running,
        effort: req_effort,
        effective_model: effective,
        attempt: route.attempt,
        exploratory: explore
            && row
                .as_ref()
                .is_some_and(|row| row.unknown() && row.selected_why.is_none()),
        effort_floor_unverified: route.effort_floor_unverified,
        picked: row.map(|row| row.j),
        why,
        because,
        inputs: inputs.0,
    })
}

fn fallback_said(row: &Row, what: &str) -> String {
    format!(
        "{} is sent explicitly, whose suitability is not established (fallback for {what}){}",
        said(row.model()),
        if row.j.effort_floor_unverified {
            ", its effort floor unverified"
        } else {
            ""
        }
    )
}

/// What `selection_inputs.backends` keeps of a runtime.
pub fn backend_row(place: &Place) -> Py {
    let mut entry = pyjson::dict([
        ("id", Py::str(&place.runtime)),
        (
            "available",
            Py::Bool(place.backend.get("available") == Some(&Value::Bool(true))),
        ),
        (
            "reason",
            Py::opt_str(place.backend.get("reason").and_then(Value::as_str)),
        ),
    ]);
    if place.node != super::LOCAL {
        entry.set("node", Py::str(&place.node));
    }
    entry
}

/// An excluded `selection.candidates` row for a place judged no further.
pub fn excluded_row(place: &Place, model: Option<&str>, why: &str) -> Py {
    let mut out = pyjson::dict([
        ("runtime", Py::str(&place.runtime)),
        ("model", Py::opt_str(model)),
        ("outcome", Py::str("excluded")),
        ("why", Py::str(why)),
    ]);
    if place.node != super::LOCAL {
        out.set("node", Py::str(&place.node));
    }
    out
}

/// Why a preferred runtime could not take this work now, or `None` (`execution_usable`): what a
/// participant's default is judged by before it binds. `places` are those offered.
pub fn usable(
    places: &[Place],
    runtime: &str,
    asked: &Asked<'_>,
    now: f64,
) -> Result<Option<String>, String> {
    let judge = Judge {
        readings: places
            .iter()
            .map(|place| {
                capacity::reading(
                    &place.key,
                    &place.runtime,
                    place.report.as_ref(),
                    place.no_report.as_deref(),
                    now,
                )
            })
            .collect(),
        places,
        asked,
        now,
    };
    let own: Vec<&Place> = places.iter().filter(|p| p.runtime == runtime).collect();
    if own.is_empty() {
        return Ok(Some(format!("{runtime} is not a runtime MARS lists")));
    }
    let mut refusal = None;
    for place in own {
        match usable_on(&judge, place, now)? {
            None => return Ok(None),
            Some(why) => refusal = refusal.or(Some(why)),
        }
    }
    Ok(refusal)
}

fn usable_on(judge: &Judge<'_>, place: &Place, now: f64) -> Result<Option<String>, String> {
    let asked = judge.asked;
    let (runtime, requires, model) = (place.runtime.as_str(), asked.requires, asked.model);
    let judged = eligibility(&place.backend, runtime, requires);
    let unmet: Vec<&str> = judged
        .iter()
        .filter(|(name, verdict, _)| blocks(name, verdict))
        .map(|(name, _, _)| name.as_str())
        .collect();
    if !unmet.is_empty() {
        // R1.1's requirement says why (the tools the runtime runs unasked); the others' words
        // stay as Python says them.
        let why = judged
            .iter()
            .find(|(name, verdict, _)| name == ENFORCE_CONSENT && blocks(name, verdict))
            .map_or_else(String::new, |(_, _, evidence)| format!(": {evidence}"));
        return Ok(Some(format!(
            "{runtime} cannot be given work requiring {}{why}",
            list_repr(&unmet)
        )));
    }
    let view_of = |other: &Place| {
        let reading = &judge.readings[judge.index(&other.key)];
        // `capacity_view`: the default speaks only where a hold is there to be matched.
        capacity::view(
            reading,
            &other.runtime,
            model,
            asked.holds,
            now,
            default_model(&other.backend),
        )
    };
    let mut unsure: Vec<&str> = judged
        .iter()
        .filter(|(_, verdict, _)| *verdict == "unknown")
        .map(|(name, _, _)| name.as_str())
        .collect();
    unsure.sort_unstable();
    if !unsure.is_empty() {
        // A preference does not outrank what is confirmed.
        let sure: Vec<&str> = judge
            .places
            .iter()
            .filter(|other| {
                other.runtime != runtime
                    && !NAMED_ONLY.contains(&other.runtime.as_str())
                    && eligibility(&other.backend, &other.runtime, requires)
                        .iter()
                        .all(|(_, verdict, _)| *verdict == "supported")
                    && view_of(other).state != State::Exhausted
            })
            .map(|other| other.runtime.as_str())
            .collect();
        if !sure.is_empty() {
            return Ok(Some(format!(
                "whether {runtime} has {} is not established, and {} are confirmed for it",
                list_repr(&unsure),
                list_repr(&sure)
            )));
        }
    }
    let view = view_of(place);
    if view.state == State::Exhausted {
        return Ok(Some(view.why));
    }
    // A preference must also be able to do the work at the tier it needs.
    let Some(tier) = asked.tier else {
        return Ok(None);
    };
    let Some(need) = need_of_tier(tier) else {
        return Ok(None);
    };
    // `_tier_declines` judges against the legacy table alone.
    let legacy = model::legacy_standing();
    let table = Asked {
        standing: &legacy,
        ..asked.clone()
    };
    let table_judge = Judge {
        readings: judge.readings.clone(),
        places: judge.places,
        asked: &table,
        now,
    };
    let mut informed = false;
    for other in judge.places {
        if NAMED_ONLY.contains(&other.runtime.as_str())
            || eligibility(&other.backend, &other.runtime, requires)
                .iter()
                .any(|(name, verdict, _)| blocks(name, verdict))
        {
            continue;
        }
        if table_judge.informed(&other.key, &need, false)? {
            informed = true;
            break;
        }
    }
    if !informed {
        return Ok(None);
    }
    for row in table_judge.judged(&place.key, &need, model, None)? {
        if row.established()
            && row.j.usable
            && capacity::view(
                &judge.readings[judge.index(&place.key)],
                runtime,
                row.model(),
                asked.holds,
                now,
                default_model(&place.backend),
            )
            .state
                != State::Exhausted
        {
            return Ok(None);
        }
    }
    Ok(Some(format!(
        "{runtime} has no available model and effort adequate for tier {tier}"
    )))
}

// ---------------------------------------------------------------------------------------------
// What a delegation is told of the runtime it names or its target declares (`worker.delegate`).

/// `worker._named_runtime_lacks(svc, runtime, requires)`: why a NAMED runtime cannot be given this
/// work at all, or `None`. `backends` are every runtime the catalogue lists (available or not),
/// as `svc._backends()`; the named one is the first listed under its id. Unlisted or unavailable
/// is not this, and neither is capacity.
pub fn named_lacks(backends: &[&Value], runtime: &str, requires: &[String]) -> Option<String> {
    if requires.is_empty() {
        return None;
    }
    let id = |b: &Value| b.get("id").and_then(Value::as_str).map(str::to_owned);
    let available = |b: &Value| b.get("available").is_some_and(|a| match a {
        Value::Bool(b) => *b,
        Value::Null => false,
        Value::String(s) => !s.is_empty(),
        Value::Number(n) => n.as_f64() != Some(0.0),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    });
    let chosen = backends.iter().find(|b| id(b).as_deref() == Some(runtime))?;
    if !available(chosen) {
        return None;
    }
    let verdicts = eligibility(chosen, runtime, requires);
    let blocked: Vec<&(String, &'static str, String)> = verdicts
        .iter()
        .filter(|(name, verdict, _)| blocks(name, verdict))
        .collect();
    if blocked.is_empty() {
        return None;
    }
    let mut eligible: Vec<String> = Vec::new();
    for b in backends {
        let Some(other) = id(b) else { continue };
        if !available(b) || other == runtime || eligible.contains(&other) {
            continue;
        }
        if eligibility(b, &other, requires).iter().all(|(n, v, _)| !blocks(n, v)) {
            eligible.push(other);
        }
    }
    eligible.sort();
    let mut lacks: Vec<&str> = blocked
        .iter()
        .filter(|(_, verdict, _)| *verdict == "unsupported")
        .map(|(name, _, _)| name.as_str())
        .collect();
    lacks.sort_unstable();
    let mut unsure: Vec<&str> = blocked
        .iter()
        .map(|(name, _, _)| name.as_str())
        .filter(|name| !lacks.contains(name))
        .collect();
    unsure.sort_unstable();
    let evidence = |name: &str| {
        blocked
            .iter()
            .find(|(n, _, _)| n == name)
            .map_or(String::new(), |(_, _, e)| e.clone())
    };
    let said: Vec<String> = [("it lacks", &lacks), ("it is not confirmed to have", &unsure)]
        .into_iter()
        .filter(|(_, names)| !names.is_empty())
        .map(|(words, names)| {
            let shown: Vec<String> = names.iter().map(|n| evidence(n)).collect();
            format!("{words} {} ({})", list_repr(names), shown.join("; "))
        })
        .collect();
    let mut sorted: Vec<&str> = requires.iter().map(String::as_str).collect();
    sorted.sort_unstable();
    Some(format!(
        "the named runtime {runtime} cannot be given this work: {}. Runtimes eligible for {}: {}. \
         Name one of them, or name no runtime and let selection choose; nothing was recorded",
        said.join("; "),
        list_repr(&sorted),
        if eligible.is_empty() { "none".to_owned() } else { eligible.join(", ") }
    ))
}

/// `routing.adequate(backend, tier, model)[0]`: the least sufficient `(model, effort)` this
/// backend advertises for `tier`, the default model first among equals.
pub fn adequate_first(backend: &Value, tier: &str, model: Option<&str>) -> Option<(String, String)> {
    let floor = TIERS.iter().position(|t| *t == tier)?;
    let target_effort = match tier {
        "economy" => "low",
        "coding" => "medium",
        _ => "high",
    };
    let target = EFFORTS.iter().position(|e| *e == target_effort)?;
    let default = backend
        .get("effectiveDefaultModel")
        .and_then(Value::as_str)
        .filter(|m| !m.is_empty());
    let mut rows: Vec<(usize, usize, bool, String, String)> = Vec::new();
    for row in array(backend.get("routingModels")) {
        let Some(row_tier) = row.get("tier").and_then(Value::as_str) else { continue };
        let Some(rank) = TIERS.iter().position(|t| *t == row_tier) else { continue };
        let Some(id) = row.get("id").and_then(Value::as_str).filter(|id| !id.is_empty()) else {
            continue;
        };
        let mut efforts: Vec<usize> = array(row.get("efforts"))
            .filter_map(Value::as_str)
            .filter_map(|e| EFFORTS.iter().position(|k| *k == e))
            .collect();
        efforts.sort_unstable();
        efforts.dedup();
        if efforts.is_empty() || rank < floor || model.is_some_and(|m| m != id) {
            continue;
        }
        let Some(chosen) = efforts.into_iter().find(|e| {
            *e >= target && !model::effort_conflicts(backend, Some(id), Some(EFFORTS[*e]))
        }) else {
            continue;
        };
        rows.push((rank, chosen, default != Some(id), id.to_owned(), EFFORTS[chosen].to_owned()));
    }
    // Python's sort is stable: equal keys keep the catalogue's order.
    rows.sort_by_key(|r| (r.0, r.1, r.2));
    rows.into_iter().next().map(|r| (r.3, r.4))
}
