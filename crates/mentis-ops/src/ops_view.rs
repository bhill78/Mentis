//! Pure Operations derivations lifted from Antigravity's `prototype/server.py`
//! (reference commit 3155da1ef4e7434a751a086ff42bcbf5609da450, lines 59–64,
//! 181–210, 795–1063, 1560–1588 and 1632–1635). No reads, writes or inference.
//!
//! Inputs retain the native work JSON shape. `detail_summary` is the prototype's
//! summary shape (`has_active_review_member`, `detached`, `decisions`), not raw
//! work detail. Jobs and node labels are objects indexed by operation/node id.
//! Callers must distinguish unavailable sources from observed empty sources.

use serde_json::{Value, json};
use std::collections::BTreeSet;

fn text(v: &Value) -> &str {
    v.as_str().unwrap_or("")
}
fn nonempty<'a>(v: &'a Value, fallback: &'a str) -> &'a str {
    let s = text(v);
    if s.is_empty() { fallback } else { s }
}
fn array(v: &Value) -> &[Value] {
    v.as_array().map(Vec::as_slice).unwrap_or(&[])
}
fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|n| n != 0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}
fn count(v: &Value) -> i64 {
    v.as_i64().unwrap_or(0)
}
fn detached<'a>(item: &'a Value, detail: Option<&'a Value>) -> &'a [Value] {
    detail
        .map(|d| array(&d["detached"]))
        .filter(|d| !d.is_empty())
        .unwrap_or_else(|| array(&item["detached"]))
}
fn live_job<'a>(dt: &'a Value, jobs: &'a Value) -> &'a Value {
    if truthy(&dt["live_job"]) {
        &dt["live_job"]
    } else {
        &jobs[text(&dt["operation"])]
    }
}
fn unreported(dt: &Value) -> bool {
    !truthy(&dt["report"]) && !truthy(&dt["report_because"]) && truthy(&dt["armed_at"])
}
fn triple(a: &str, b: &str, c: impl Into<String>) -> (String, String, String) {
    (a.into(), b.into(), c.into())
}
fn pair(a: &str, b: impl Into<String>) -> (String, String) {
    (a.into(), b.into())
}

/// Nine ordered wait rules. Completion, active execution, review, dependency,
/// owner, blockers, parked, ended, fallback deliberately have different precedence
/// from the column rules. The third field is the original `waiting_for` reason.
pub fn classify_wait_state(
    item: &Value,
    detail_summary: Option<&Value>,
    jobs_index: &Value,
    node_labels: &Value,
) -> (String, String, String) {
    let stage = nonempty(&item["stage"], "unknown").to_lowercase();
    let group = nonempty(&item["group"], "unknown").to_lowercase();
    let state = text(&item["state"]).to_lowercase();
    let failed = count(&item["executions"]["failed"]);
    let running = count(&item["executions"]["running"]);
    let decisions = count(&item["decisions_open"]);
    let review = detail_summary.is_some_and(|d| truthy(&d["has_active_review_member"]));
    let mut active_job = None;
    let mut unreported_detached = None;
    let mut failed_detached = None;
    for dt in detached(item, detail_summary) {
        let job = live_job(dt, jobs_index);
        if matches!(text(&job["job_state"]), "running" | "queued") {
            active_job = Some(job);
        }
        if unreported(dt) {
            unreported_detached = Some(dt);
        }
        if truthy(&dt["report_because"]) {
            failed_detached = Some(dt);
        }
    }
    let owner_exception = stage == "awaiting_owner" && decisions > 0;
    if stage == "deployed"
        || (group == "completed" && !owner_exception)
        || (item["objective_met"] == true && !owner_exception)
    {
        return triple("completed_ended", "Completed", "Objective met");
    }
    if running > 0 || stage == "building" || matches!(state.as_str(), "running" | "continuing") {
        if review {
            return triple("review_waiting", "In Review", "Review execution active");
        }
        return triple(
            "active_execution",
            "Active",
            format!("Agent running ({state})"),
        );
    }
    if let Some(job) = active_job.filter(|j| j["job_state"] == "running") {
        let node = text(&job["node"]);
        let label = nonempty(
            &node_labels[node],
            if node.is_empty() { "None" } else { node },
        );
        return triple(
            "active_execution",
            "Active Job",
            format!("Running on {label}"),
        );
    }
    if review {
        return triple("review_waiting", "In Review", "Review execution active");
    }
    if stage == "awaiting_review" {
        return triple(
            "review_waiting",
            "Awaiting Review",
            nonempty(&item["stage_words"], "Awaiting review"),
        );
    }
    if state == "claim-pending" || item["claim"]["recorded"] == "pending" {
        let reasons = array(&item["claim"]["reasons"])
            .iter()
            .take(2)
            .map(reason_text)
            .collect::<Vec<_>>()
            .join("; ");
        return triple(
            "review_waiting",
            "Verification",
            if reasons.is_empty() {
                "Claim pending verification".into()
            } else {
                reasons
            },
        );
    }
    if stage == "ready_to_deploy" {
        return triple(
            "review_waiting",
            "Ready to Deploy",
            nonempty(&item["stage_words"], "Merged, ready for deployment"),
        );
    }
    if let Some(job) = active_job.filter(|j| j["job_state"] == "queued") {
        return triple(
            "dependency_waiting",
            "Queued Job",
            format!("Queued for node capacity ({})", text(&job["operation"])),
        );
    }
    if matches!(state.as_str(), "waiting-on-child" | "waiting-on-work") {
        return triple(
            "dependency_waiting",
            "Dependency Wait",
            nonempty(
                &item["status_words"],
                &format!("Waiting on dependent work ({state})"),
            ),
        );
    }
    if let Some(dt) =
        unreported_detached.filter(|dt| state == "waiting-detached" && !truthy(&dt["expired"]))
    {
        return triple(
            "dependency_waiting",
            "Waiting on Job",
            nonempty(
                &dt["what"],
                nonempty(&item["status_words"], "Waiting on detached operation"),
            ),
        );
    }
    if stage == "awaiting_owner" && failed == 0 {
        let question = detail_summary
            .and_then(|d| {
                array(&d["decisions"])
                    .iter()
                    .find(|d| !truthy(&d["answered"]))
            })
            .map(|d| text(&d["question"]))
            .filter(|q| !q.is_empty());
        return triple(
            "owner_intervention",
            "Needs Owner",
            question.unwrap_or_else(|| nonempty(&item["status_words"], "Awaiting owner decision")),
        );
    }
    if state == "waiting-on-you" && failed == 0 {
        return triple(
            "owner_intervention",
            "Needs Owner",
            nonempty(&item["status_words"], "Waiting on owner"),
        );
    }
    if decisions > 0 && !matches!(stage.as_str(), "blocked" | "unknown") && failed == 0 {
        return triple(
            "owner_intervention",
            "Needs Owner",
            format!("{decisions} open decision(s) for owner"),
        );
    }
    if failed > 0
        || matches!(stage.as_str(), "blocked" | "unknown")
        || matches!(
            state.as_str(),
            "failed"
                | "stopped-no-continuation"
                | "handoff-failed"
                | "consent-stopped"
                | "not-resumed"
                | "resumable-not-resumed"
                | "started-no-end"
                | "waiting-detached"
        )
    {
        let why = nonempty(
            &item["stage_evidence"]["blocked"]["why"],
            nonempty(
                &item["why_unknown"],
                failed_detached
                    .map(|d| text(&d["report_because"]))
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| nonempty(&item["status_words"], "")),
            ),
        );
        let why = if why.is_empty() {
            format!("Blocked ({state})")
        } else {
            why.into()
        };
        let lower = why.to_lowercase();
        let infra = [
            "authenticate",
            "no linked node",
            "node-",
            "disk",
            "delivery",
            "timeout",
            "expired",
            "no process",
        ]
        .iter()
        .any(|s| lower.contains(s));
        return triple(
            "infra_blocker",
            if infra { "Infra Blocker" } else { "Blocked" },
            why,
        );
    }
    if matches!(stage.as_str(), "not_started" | "parked")
        || matches!(state.as_str(), "owed" | "unassigned")
    {
        return triple(
            "queued_parked",
            if stage == "parked" {
                "Parked"
            } else {
                "Pending"
            },
            nonempty(&item["stage_words"], &state),
        );
    }
    if stage == "ended" || group == "returned" {
        return triple(
            "completed_ended",
            "Ended",
            nonempty(
                &item["stage_words"],
                nonempty(&item["status_words"], "Ended without met claim"),
            ),
        );
    }
    triple(
        "queued_parked",
        "Other",
        nonempty(&item["stage_words"], &state),
    )
}

fn reason_text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => "None".into(),
        Value::Bool(true) => "True".into(),
        Value::Bool(false) => "False".into(),
        _ => v.to_string(),
    }
}

/// Seven SDLC columns, retaining every original `column_reason` string.
pub fn classify_kanban_column(
    item: &Value,
    detail_summary: Option<&Value>,
    jobs_index: &Value,
) -> (String, String) {
    let stage = nonempty(&item["stage"], "unknown").to_lowercase();
    let group = nonempty(&item["group"], "unknown").to_lowercase();
    let state = text(&item["state"]).to_lowercase();
    let failed = count(&item["executions"]["failed"]);
    let running = count(&item["executions"]["running"]);
    // Column classification uses the first indexed job, then the first enriched
    // live_job. Wait classification above intentionally uses the last match.
    let active_job = array(&item["detached"])
        .iter()
        .filter_map(|dt| jobs_index.get(text(&dt["operation"])))
        .find(|j| matches!(text(&j["job_state"]), "running" | "queued"))
        .or_else(|| {
            detail_summary.and_then(|d| {
                array(&d["detached"])
                    .iter()
                    .map(|dt| &dt["live_job"])
                    .find(|j| matches!(text(&j["job_state"]), "running" | "queued"))
            })
        });
    if stage == "deployed" {
        return pair("completed", "Mentis stage=deployed");
    }
    if group == "completed" || item["objective_met"] == true {
        if stage == "awaiting_owner" && count(&item["decisions_open"]) > 0 {
            return pair(
                "awaiting_review",
                "Mentis stage=awaiting_owner (objective met, open owner decision)",
            );
        }
        return pair("completed", format!("Mentis group={group}, state={state}"));
    }
    if detail_summary.is_some_and(|d| truthy(&d["has_active_review_member"])) {
        return pair("in_review", "Active running review member in work lineage");
    }
    if stage == "ready_to_deploy" {
        return pair("verification", "Mentis stage=ready_to_deploy");
    }
    if let Some(job) = active_job {
        return pair(
            "verification",
            format!(
                "Detached job {} {}",
                text(&job["operation"]),
                text(&job["job_state"])
            ),
        );
    }
    if state == "claim-pending" || item["claim"]["recorded"] == "pending" {
        return pair("verification", "Mentis state=claim-pending");
    }
    if stage == "awaiting_review" {
        return pair("awaiting_review", "Mentis stage=awaiting_review");
    }
    // Owner feedback 2026-12-07: an open owner decision does not stop execution. Work whose
    // runs are still going stays in development (its decision is shown on the card and in the
    // inspector); only work that is actually waiting moves to the owner's column.
    if stage == "awaiting_owner"
        && failed == 0
        && (running > 0 || matches!(state.as_str(), "running" | "continuing"))
    {
        return pair(
            "in_development",
            format!("Mentis stage=awaiting_owner, state={state} (running; open owner decision)"),
        );
    }
    if stage == "awaiting_owner" {
        return if failed > 0 {
            pair(
                "blocked",
                "Mentis stage=awaiting_owner with failed execution",
            )
        } else {
            pair("awaiting_review", "Mentis stage=awaiting_owner")
        };
    }
    if stage == "building"
        || matches!(
            state.as_str(),
            "running" | "continuing" | "waiting-on-child"
        )
        || running > 0
    {
        return pair(
            "in_development",
            format!("Mentis stage={stage}, state={state}"),
        );
    }
    if stage == "not_started" || matches!(state.as_str(), "owed" | "unassigned") {
        return pair("pending", format!("Mentis stage={stage}, state={state}"));
    }
    if stage == "parked"
        && !matches!(
            state.as_str(),
            "failed" | "stopped-no-continuation" | "handoff-failed"
        )
    {
        return pair("pending", format!("Mentis stage=parked, state={state}"));
    }
    if matches!(stage.as_str(), "blocked" | "unknown")
        || matches!(
            state.as_str(),
            "failed"
                | "stopped-no-continuation"
                | "handoff-failed"
                | "consent-stopped"
                | "not-resumed"
                | "resumable-not-resumed"
                | "waiting-detached"
                | "started-no-end"
        )
    {
        return pair("blocked", format!("Mentis stage={stage}, state={state}"));
    }
    if stage == "ended" || group == "returned" {
        return pair(
            "completed",
            format!("Mentis stage={stage}, group={group} (ended; not marked met)"),
        );
    }
    pair("pending", format!("Mentis stage={stage}, state={state}"))
}

/// Epoch seconds/milliseconds and ISO datetimes. Naive ISO is explicitly UTC,
/// fixing the prototype's dependence on the observer machine's local timezone.
pub fn parse_timestamp_s(value: &Value) -> Option<f64> {
    if let Some(n) = value.as_f64() {
        return n
            .is_finite()
            .then_some(if n > 1e12 { n / 1000.0 } else { n });
    }
    let s = value.as_str()?.trim();
    if s.is_empty() {
        return None;
    }
    let ts = s
        .parse::<jiff::Timestamp>()
        .ok()
        .or_else(|| {
            s.parse::<jiff::civil::DateTime>()
                .ok()?
                .to_zoned(jiff::tz::TimeZone::UTC)
                .ok()
                .map(|z| z.timestamp())
        })
        .or_else(|| {
            s.parse::<jiff::civil::Date>()
                .ok()?
                .at(0, 0, 0, 0)
                .to_zoned(jiff::tz::TimeZone::UTC)
                .ok()
                .map(|z| z.timestamp())
        })?;
    Some(ts.as_second() as f64 + f64::from(ts.subsec_nanosecond()) / 1e9)
}
fn iso_utc(seconds: f64) -> Option<String> {
    if !seconds.is_finite() {
        return None;
    }
    let nanos = (seconds * 1e9).round() as i128;
    let ts = jiff::Timestamp::from_nanosecond(nanos).ok()?;
    Some(ts.to_string())
}
fn age_seconds(now: f64, then: f64) -> Option<f64> {
    (now.is_finite() && then.is_finite()).then(|| (now - then).round_ties_even().max(0.0))
}

/// First unreported detached arm, then objective-met timestamp, then last activity.
/// Missing/invalid evidence returns null, never zero or a guessed start time.
pub fn compute_state_duration(item: &Value, detail_summary: Option<&Value>, now_ts: f64) -> Value {
    for dt in detached(item, detail_summary) {
        if unreported(dt) {
            if let Some(at) = parse_timestamp_s(&dt["armed_at"]) {
                if let Some(seconds) = age_seconds(now_ts, at) {
                    return json!({"seconds":seconds,"since":iso_utc(at),"basis":"detached.armed_at","label":"Armed"});
                }
            }
        }
    }
    if item["objective_met"] == true && truthy(&item["met_at"]) {
        if let Some(at) = parse_timestamp_s(&item["met_at"]) {
            if let Some(seconds) = age_seconds(now_ts, at) {
                return json!({"seconds":seconds,"since":item["met_at"],"basis":"met_at","label":"Met"});
            }
        }
    }
    parse_timestamp_s(&item["last_activity_at"]).and_then(|at| age_seconds(now_ts, at))
        .map(|seconds| json!({"seconds":seconds,"since":item["last_activity_at"],"basis":"last_activity_at","label":"In state"}))
        .unwrap_or(Value::Null)
}

/// Vocabulary is supplied by the caller, not a global regex. Defaults reproduce
/// the source's ordered alternatives, including its non-overlapping matches.
#[derive(Clone, Debug)]
pub struct TestMarkerConfig {
    pub phrases: Vec<String>,
    pub numbered_prefixes: Vec<(String, usize)>,
}
impl Default for TestMarkerConfig {
    fn default() -> Self {
        Self {
            phrases: [
                "disposable",
                "load harness",
                "perf check",
                "nativecoord e2e",
                "demoe",
                "e2e",
                "cliconv",
                "evaluation only",
                "test only",
                "disposable test",
                "boundary probe",
                "fictional sample",
            ]
            .into_iter()
            .map(String::from)
            .collect(),
            numbered_prefixes: vec![("lh".into(), 6)],
        }
    }
}
fn word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}
// Python's regex \d means Unicode decimal digits, not all numeric characters
// (for example superscripts/fractions). Unicode 15 decimal blocks, as used by
// the preserved application's Python 3.12; vocabulary itself remains configured.
fn decimal_digit(c: char) -> bool {
    let cp = c as u32;
    [
        0x30, 0x660, 0x6f0, 0x7c0, 0x966, 0x9e6, 0xa66, 0xae6, 0xb66, 0xbe6, 0xc66, 0xce6, 0xd66,
        0xde6, 0xe50, 0xed0, 0xf20, 0x1040, 0x1090, 0x17e0, 0x1810, 0x1946, 0x19d0, 0x1a80, 0x1a90,
        0x1b50, 0x1bb0, 0x1c40, 0x1c50, 0xa620, 0xa8d0, 0xa900, 0xa9d0, 0xa9f0, 0xaa50, 0xabf0,
        0xff10, 0x104a0, 0x10d30, 0x11066, 0x110f0, 0x11136, 0x111d0, 0x112f0, 0x11450, 0x114d0,
        0x11650, 0x116c0, 0x11730, 0x118e0, 0x11950, 0x11c50, 0x11d50, 0x11da0, 0x11f50, 0x16a60,
        0x16ac0, 0x16b50, 0x1d7ce, 0x1d7d8, 0x1d7e2, 0x1d7ec, 0x1d7f6, 0x1e140, 0x1e2f0, 0x1e4f0,
        0x1e950, 0x1fbf0,
    ]
    .iter()
    .any(|start| cp >= *start && cp < *start + 10)
}
pub fn detect_test_markers(texts: &[&str], config: &TestMarkerConfig) -> Vec<String> {
    let chars: Vec<char> = texts.join(" ").to_lowercase().chars().collect();
    let phrases: Vec<Vec<char>> = config
        .phrases
        .iter()
        .map(|s| s.to_lowercase().chars().collect())
        .collect();
    let prefixes: Vec<(Vec<char>, usize)> = config
        .numbered_prefixes
        .iter()
        .map(|(s, n)| (s.to_lowercase().chars().collect(), *n))
        .collect();
    let mut hits = BTreeSet::new();
    let mut i = 0;
    while i < chars.len() {
        let mut end = None;
        if i == 0 || !word(chars[i - 1]) {
            for phrase in &phrases {
                let j = i + phrase.len();
                if !phrase.is_empty()
                    && chars.get(i..j) == Some(phrase.as_slice())
                    && (j == chars.len() || !word(chars[j]))
                {
                    end = Some(j);
                    break;
                }
            }
            if end.is_none() {
                for (prefix, minimum) in &prefixes {
                    let start = i + prefix.len();
                    if prefix.is_empty() || chars.get(i..start) != Some(prefix.as_slice()) {
                        continue;
                    }
                    let mut j = start;
                    while j < chars.len() && decimal_digit(chars[j]) {
                        j += 1;
                    }
                    if j - start >= *minimum && (j == chars.len() || !word(chars[j])) {
                        end = Some(j);
                        break;
                    }
                }
            }
        }
        if let Some(j) = end {
            hits.insert(chars[i..j].iter().collect::<String>());
            i = j;
        } else {
            i += 1;
        }
    }
    hits.into_iter().collect()
}
pub fn is_load_harness_item(item: &Value) -> bool {
    let name = text(&item["origin"]["conversation_name"]).to_lowercase();
    let title = text(&item["title"]).to_lowercase();
    name.starts_with("load harness ")
        || name.contains("load harness lh")
        || title.contains("[r11 load")
}
pub fn is_stale_work(item: &Value, state_duration: &Value) -> bool {
    item["state"] == "started-no-end"
        || (matches!(text(&item["group"]), "in_flight" | "needs_you")
            && state_duration["seconds"]
                .as_f64()
                .is_some_and(|n| n > 86400.0))
}

/// Fixes the prototype's `kanban_column`/`column` typo. Use on derived records.
pub fn blocked_work_count(items: &[Value]) -> usize {
    items.iter().filter(|w| w["column"] == "blocked").count()
}

/// No HTTP or host probing here. Unknown optional observations stay null.
/// `work_status` is only supplied if an adapter actually observed a status.
pub fn build_load_test_guard(
    server: Option<&Value>,
    working: Option<&Value>,
    jobs: Option<&Value>,
    work_status: Option<u16>,
    work_ms: Option<f64>,
    local_host: Option<&Value>,
) -> Value {
    let mut reasons = Vec::new();
    let draining = server.map(|s| truthy(&s["draining"])).unwrap_or(false)
        || working.map(|w| truthy(&w["draining"])).unwrap_or(false);
    let open = working.and_then(|w| w["open"].as_array());
    if draining {
        reasons.push("Mentis server is draining".to_string());
    }
    if let Some(status @ (0 | 503)) = work_status {
        reasons.push(format!(
            "Mentis /api/work busy or unreachable (status={status})"
        ));
    }
    if let Some(open) = open {
        if open.len() >= 6 {
            reasons.push(format!("High concurrent load ({} open runs)", open.len()));
        }
        if open.iter().any(|r| {
            let blob = r.to_string().to_lowercase();
            ["load harness", "r11", "lh12"]
                .iter()
                .any(|s| blob.contains(s))
        }) {
            reasons.push("Active R11 / load harness run observed in /api/working".into());
        }
    }
    if let Some(free) = local_host
        .and_then(|h| h["memory"]["free_gb"].as_f64())
        .filter(|n| *n < 0.35)
    {
        reasons.push(format!("Local free RAM critically low ({free} GB free)"));
    }
    json!({"should_pause":!reasons.is_empty(),"reasons":reasons,"open_runs":open.map(Vec::len),
        "running_jobs":jobs.and_then(|j| j["running"].as_array()).map(Vec::len),
        "draining":if draining {Some(true)} else if server.and_then(|s|s["draining"].as_bool()).is_some()
            && working.and_then(|w|w["draining"].as_bool()).is_some() {Some(false)} else {None},
        "local_host":local_host,"work_api_ms":work_ms})
}

fn url_component(s: &str) -> String {
    s.bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
                (b as char).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect()
}

/// All unresolved items stay visible, even when their parent work is absent.
/// Maps are keyed by native id. Links use the native query-addressed shell;
/// a turn id opens its record because `at` requires a post number, not an id.
pub fn build_needs_you_hygiene(
    ny_data: &Value,
    work_items_by_id: &Value,
    conv_map: &Value,
    fconv_map: &Value,
    now_ts: f64,
    markers: &TestMarkerConfig,
) -> Value {
    let raw = array(&ny_data["items"]);
    let mut buckets = json!({"actionable":[],"parked":[],"historical_legacy":[],"test_related":[]});
    for item in raw {
        let q0 = &item["questions"][0];
        let key = &item["key"];
        let cid = if truthy(&q0["conversation"]) {
            &q0["conversation"]
        } else {
            &item["conversation"]
        };
        let turn = if truthy(&q0["turn"]) {
            &q0["turn"]
        } else {
            &item["turn"]
        };
        let conv = &conv_map[text(cid)];
        let fconv = &fconv_map[text(cid)];
        // A row names its own conversation; that name stands where the capped list has none.
        let name = nonempty(
            &conv["name"],
            nonempty(
                &fconv["name"],
                nonempty(
                    &item["conversation_name"],
                    nonempty(cid, "(unknown conversation)"),
                ),
            ),
        );
        let conv_state = &fconv["state"];
        let pres = &q0["presentation_status"]["state"];
        let question = nonempty(
            &item["question"],
            nonempty(
                &q0["question"],
                nonempty(&q0["because"], "(no question text recorded)"),
            ),
        );
        let at = parse_timestamp_s(if truthy(&item["at"]) {
            &item["at"]
        } else {
            &q0["at"]
        });
        let age = at.and_then(|at| age_seconds(now_ts, at));
        let matched = work_items_by_id
            .get(text(key))
            .filter(|w| truthy(w))
            .or_else(|| {
                work_items_by_id.as_object()?.values().find(|w| {
                    truthy(cid)
                        && w["origin"]["conversation"] == *cid
                        && array(&w["detail"]["decisions"])
                            .iter()
                            .chain(array(&w["open_decisions"]))
                            // the Work it was asked under, where a decision is shown on every
                            // card whose tree holds it (ops-delegated review R2-N2)
                            .any(|d| {
                                d["expectation"] == *key
                                    && (d["asked_under"].is_null()
                                        || d["asked_under"] == w["expectation"])
                            })
                })
            });
        let null = Value::Null;
        let work = matched.unwrap_or(&null);
        let test_hits = detect_test_markers(&[name, text(&work["title"]), question], markers);
        let mut signals = Vec::new();
        if !test_hits.is_empty() {
            signals.push(format!(
                "Test marker: {}",
                test_hits
                    .iter()
                    .take(3)
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
        if work["stage"] == "parked" {
            signals.push("Parent Work stage=parked".into());
        }
        let historical_conv = matches!(text(conv_state), "archived" | "trashed");
        if historical_conv {
            signals.push(format!("Conversation {}", text(conv_state)));
        }
        if matches!(text(pres), "legacy" | "incomplete") {
            signals.push(format!("presentation_status={}", text(pres)));
        }
        let old = age.is_some_and(|s| s > 7.0 * 86400.0);
        if let Some(age) = age.filter(|_| old) {
            signals.push(format!(
                "Open {:.1}d (unresolved — not inferred abandoned)",
                (age / 86400.0 * 10.0).round_ties_even() / 10.0
            ));
        }
        let bucket = if work["stage"] == "parked" {
            "parked"
        } else if !test_hits.is_empty() {
            "test_related"
        } else if historical_conv || *pres == "legacy" || old {
            "historical_legacy"
        } else {
            "actionable"
        };
        let conversation_url = truthy(cid).then(|| format!("/?c={}", url_component(text(cid))));
        let turn_url = truthy(cid).then_some(()).filter(|_| truthy(turn)).map(|_| {
            format!(
                "/?c={}&record={}",
                url_component(text(cid)),
                url_component(text(turn))
            )
        });
        buckets[bucket].as_array_mut().expect("fixed bucket").push(json!({
            "key":key,"kind":nonempty(&item["kind"],"decision"),"expects":item["expects"],
            "question":question,"options":if truthy(&q0["options"]) {q0["options"].clone()} else {json!([])},
            "presentation_status":pres,"conversation":cid,"conversation_name":name,"conversation_state":conv_state,
            "turn":turn,"at":at.and_then(iso_utc),"age_s":age,
            "work_expectation":work["expectation"],"work_stage":work["stage"],"work_title":work["title"],
            "bucket":bucket,"signals":signals,"links":{"turn_url":turn_url,"conversation_url":conversation_url}
        }));
    }
    let counts: serde_json::Map<String, Value> = buckets
        .as_object()
        .expect("fixed buckets")
        .iter()
        .map(|(k, v)| (k.clone(), json!(array(v).len())))
        .collect();
    json!({"source":"/fluid/api/needs-you/items","server_counts":ny_data["counts"],"server_words":ny_data["words"],
        "total":raw.len(),"bucket_counts":counts,"buckets":buckets,"hygiene_policy":
        "All unresolved items from /fluid/api/needs-you/items remain visible. Separation uses explicit record markers (stage=parked, archived/trashed, legacy, age > 7d, or explicit TEST/DISPOSABLE/e2e wording). Historical Work is never inferred abandoned."})
}
