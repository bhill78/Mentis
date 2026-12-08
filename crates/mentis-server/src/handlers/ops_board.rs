//! Native Antigravity Operations snapshot. No HTTP client, configurable URL, path reader,
//! credential/session projection, or write. The registered FluidGet door owns authentication.
//! Work is read from the existing kept model, not re-discovered by scanning history.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use mentis_ops::ReadClass;
use mentis_ops::current_work::WAIT;
use mentis_ops::ops_view as derive;
use mentis_ops::pyjson::Py;
use serde_json::{Value, json};

use super::query::{Query, bad_request};
use super::{Ask, Context, Door, Reply, Route};
use crate::work_api::{Asked, overview};

pub const ROUTE: Route = Route {
    name: "ops-board",
    door: Door::FluidGet,
    answer,
};
pub const ITEM_MOST: usize = 200;
pub const OFFSET_MOST: usize = 10_000;
pub const DETAIL_MOST: usize = 12;
pub const RESPONSE_MOST: usize = 4 * 1024 * 1024;
const AUX_MOST: usize = 500;
/// Conversation names read beyond the conversation list, per snapshot.
const NAMES_MOST: usize = 256;
/// The most items whose owed expectations one snapshot reads (owner feedback 2026-12-07): only
/// Work that waits on the viewer or carries an open decision is read, each through the trunk's
/// own `you_owe` (`work_items::trunk_status_json`), so the inspector can offer exactly what the
/// owner owes on it.
const OWED_MOST: usize = 32;
const OWED_ROWS: usize = 32;

/// What the viewer owes under this Work, as the trunk status words it (`you_owe.value`): rows of
/// `{expectation, expects, turn, number, conversation, asked_by, asked_by_alias, because, ...}`.
/// `Null` where it could not be read: absent is never said as nothing owed.
fn owed_of(context: &Context, id: &str, viewer: Option<&str>, now: f64) -> Value {
    let Ok(mut scope) = context.record.read_scope(ReadClass::Foreground) else {
        return Value::Null;
    };
    match crate::work_items::trunk_status_json(
        scope.as_mut(),
        &context.brain,
        id,
        viewer,
        now,
        None,
    ) {
        Ok(text) => match serde_json::from_str::<Value>(&text) {
            Ok(v) => match v["you_owe"]["value"].as_array() {
                Some(rows) => Value::Array(rows.iter().take(OWED_ROWS).cloned().collect()),
                None => Value::Null,
            },
            Err(_) => Value::Null,
        },
        Err(_) => Value::Null,
    }
}

/// Held, native observations supplied by the connection after the FluidGet door. None means
/// unreported, Some(empty) means observed empty. Never pass owner/security session rows here.
/// Nodes: [{node,label,linked,facts}], where facts is the MARS hello, not session contents.
#[derive(Default)]
pub struct LiveSources {
    pub server: Option<Value>,
    pub jobs: Option<Value>,
    pub execution: Option<Value>,
    pub capacity: Option<Value>,
    pub nodes: Option<Vec<Value>>,
    /// External activity per machine, as held (`mars/external`): [{node, machine, flavour,
    /// linked, received_at, external}], where `external` is a validated report, `null` (no root
    /// configured there), `{"rejected": ..}`, or absent (that build carries none). None: unreported.
    pub external: Option<Vec<Value>>,
    /// The pairing file could not be read: paired nodes that have not linked since this server
    /// started are unreported, never "no nodes".
    pub pairing_error: Option<String>,
}

/// After how long since it arrived a machine's external report is stale: as its measurement.
pub const EXTERNAL_STALE_AFTER_S: f64 = 300.0;
/// The most bytes of external sources one snapshot carries, within the snapshot's own budget;
/// past it, further sources are left out and the view says so (`truncated`, `omitted_sources`).
pub const EXTERNAL_MOST: usize = 1024 * 1024;
const EXTERNAL_ADAPTERS: [&str; 4] = ["git_v1", "job_index_v1", "cli_index_v1", "release_index_v1"];

/// The External Coordinator view: per machine, whether and how freshly it reported, and each
/// reported source with its age. Only fields of the validated report pass; absence stays absence.
pub fn external_view(external: Option<&[Value]>, now: f64) -> Value {
    let Some(rows) = external else {
        return json!({"format": 1, "state": "unavailable"});
    };
    let mut machines = Vec::new();
    let mut sources = Vec::new();
    let (mut carried_bytes, mut omitted) = (0usize, 0usize);
    for row in rows.iter().take(AUX_MOST) {
        let node = text(&row["node"]);
        if node.is_empty() {
            continue;
        }
        let machine = row["machine"]
            .as_str()
            .filter(|m| !m.is_empty() && m.len() <= 128)
            .unwrap_or(node);
        let linked = row["linked"].as_bool() == Some(true);
        let age = row["received_at"]
            .as_f64()
            .map(|at| ((now - at).max(0.0) * 10.0).round() / 10.0);
        let freshness = match age {
            Some(a) if a >= EXTERNAL_STALE_AFTER_S => "stale",
            Some(_) => "fresh",
            None => "unknown",
        };
        let carried = row.get("external");
        let state = match carried {
            _ if !linked => "offline",
            None => "unknown",
            Some(Value::Null) => "not_configured",
            Some(v) if v.get("rejected").is_some() => "rejected",
            Some(v) if v["sources"].is_array() && age.is_some() => "reported",
            Some(_) => "unknown",
        };
        machines.push(json!({"node_id": node, "machine": machine, "flavour": row["flavour"],
            "linked": linked, "state": state, "age_s": if state == "reported" { json!(age) } else { Value::Null },
            "freshness": if state == "reported" { freshness } else { "unknown" }}));
        if state != "reported" {
            continue;
        }
        for source in array(&carried.unwrap()["sources"]).iter().take(16) {
            if !EXTERNAL_ADAPTERS.contains(&text(&source["adapter"])) {
                continue;
            }
            let label = match text(&source["source_id"]) {
                "lanes" => "Lanes",
                "jobs" => "Job logs and scripts",
                "cli" => "CLI sessions",
                "releases" => "Releases",
                _ => "Configured source",
            };
            // How old the data is: the hello's age plus the export's own age when it was read
            // (both on the reporting machine's clock). A stopped producer's export goes stale
            // however often its node says hello.
            let data_age = match (age, source["export_age_s"].as_u64()) {
                (Some(a), Some(e)) => Some(a + e as f64),
                (Some(a), None) => Some(a),
                _ => None,
            };
            let data_freshness = match data_age {
                Some(a) if a >= EXTERNAL_STALE_AFTER_S => "stale",
                Some(_) => "fresh",
                None => "unknown",
            };
            let size = serde_json::to_vec(source).map_or(usize::MAX, |b| b.len());
            if carried_bytes.saturating_add(size) > EXTERNAL_MOST {
                omitted += 1;
                continue;
            }
            carried_bytes += size;
            // The machine is as fresh as its oldest exported data.
            if let (Some(m), Some(a)) = (machines.last_mut(), data_age)
                && m["age_s"].as_f64().is_none_or(|old| a > old)
            {
                m["age_s"] = json!(a);
                m["freshness"] = json!(data_freshness);
            }
            sources.push(json!({"node_id": node, "machine": machine, "label": label,
                "age_s": data_age, "freshness": data_freshness, "report": source}));
        }
    }
    json!({"format": 1, "state": "ready", "machines": machines, "sources": sources,
        "truncated": omitted > 0, "omitted_sources": omitted})
}

fn jobs_index(jobs: Option<&Value>) -> Value {
    let mut out = serde_json::Map::new();
    if let Some(jobs) = jobs {
        for (field, state) in [
            ("queued", "queued"),
            ("running", "running"),
            ("held_for_owner", "held_for_owner"),
        ] {
            for job in array(&jobs[field]).iter().take(AUX_MOST) {
                if let Some(id) = job["operation"].as_str() {
                    // Jobs may hold commands, paths or environment. Only these fields leave this adapter.
                    out.insert(
                        id.to_owned(),
                        json!({"operation":id,"job_state":state,"node":job["node"],
                        "cpus":job["cpus"],"memory_mb":job["memory_mb"],"what":job["what"]}),
                    );
                }
            }
        }
    }
    Value::Object(out)
}

fn machines(live: &LiveSources, working: Option<&Value>, index: &Value) -> Value {
    let mut machines = Vec::new();
    let missing = [
        "Host OS and per-node CPU/RAM utilization are not reported by native MARS facts.",
        "Allocated job slots/CPU/memory are declarations and allocations, never measured utilization.",
    ];
    let mut runtimes = Vec::new();
    if let Some(exec) = &live.execution {
        for rt in array(&exec["runtimes"]).iter().take(32) {
            let kind = text(&rt["kind"]);
            let cap = live
                .capacity
                .as_ref()
                .map(|c| &c["capacity"][kind])
                .unwrap_or(&Value::Null);
            let windows: Vec<Value> = array(&cap["windows"]).iter().take(16).map(|w| json!({
                "label":w["label"],"used_pct":w["used_fraction"].as_f64().map(|n|(n*100.0).round()),"resets_at":w["resets_at"]})).collect();
            runtimes.push(json!({"kind":kind,"present":rt["present"],"version":rt["version"],
                "model_count":rt["models"].as_array().map(Vec::len),"plan":cap["plan"],
                "quota_established":cap["established"],"quota_windows":windows,"why_not":cap["why_not"]}));
        }
    }
    let local = live
        .capacity
        .as_ref()
        .map(|c| &c["capacity"]["local"]["local"])
        .unwrap_or(&Value::Null);
    let mut models = Vec::new();
    let mut servers = Vec::new();
    for server in array(&local["servers"]).iter().take(16) {
        servers.push(json!({"name":server["name"],"version":server["version"],"reachable":server["reachable"]}));
        for m in array(&server["models"]).iter().take(64) {
            models.push(json!({"id":m["id"],"parameter_size":m["parameterSize"],"quantization":m["quantization"],
                "size_gb":m["sizeBytes"].as_f64().map(|b|b/1073741824.0),"loaded":m["loaded"]}));
        }
    }
    let loaded_mb = |field: &str| {
        local["servers"].as_array().and_then(|servers| {
            servers
                .iter()
                .map(|s| s[field].as_f64())
                .collect::<Option<Vec<_>>>()
                .map(|values| values.iter().sum::<f64>() / 1048576.0)
        })
    };
    let server = live.server.as_ref().unwrap_or(&Value::Null);
    // This host's existence is observed by this process, even before MARS reports its catalogue.
    machines.push(json!({"id":"mentis-primary-server","name":"Mentis Server Host","role":"Primary Mentis Server & Coordinator Host",
        "connectivity":{"status":"connected","draining":server["draining"]},
        "release":{"commit":server["code"]["commit"],"version":if server["release"]["version"].is_string() {&server["release"]["version"]} else {&server["release"]["release"]}},"hardware":{"cpus":null,"memory_mb":null},
        "allocated":{"kind":"agent_runs","slots_used":working.and_then(|w|w["open"].as_array()).map(Vec::len)},
        "measured":{"cpu_pct":null,"ram_pct":null,"local_llm_loaded_ram_mb":loaded_mb("loadedMemoryBytes"),
            "local_llm_loaded_vram_mb":loaded_mb("loadedVramBytes")},"runtimes":runtimes,"local_models":models,
        "local_servers":servers,"missing_telemetry":missing}));
    for n in live.nodes.as_deref().unwrap_or(&[]).iter().take(AUX_MOST) {
        let id = text(&n["node"]);
        let facts = &n["facts"];
        let jobs = &facts["jobs"];
        let active: Vec<Value> = index
            .as_object()
            .into_iter()
            .flat_map(|m| m.values())
            .filter(|j| j["node"] == id && j["job_state"] == "running")
            .cloned()
            .collect();
        let slots = jobs["slots"].as_u64();
        // An explicit linked observation and a jobs declaration are needed to say '0 allocated'.
        let used = live.jobs.as_ref().map(|_| active.len());
        let cpu_used = live.jobs.as_ref().map(|_| {
            active
                .iter()
                .filter_map(|j| j["cpus"].as_u64())
                .sum::<u64>()
        });
        let link = &n["link"];
        let status = match n["linked"].as_bool() {
            Some(true) => "linked",
            Some(false) if link["not_linked_since_start"] == true => {
                "not linked since this server started"
            }
            Some(false) => "not linked",
            None => "unknown",
        };
        // What this server holds of the node's link, worded from held facts only (D-4, R2). The
        // server keeps links only since it started; it holds no evidence that a link was refused,
        // so it never advises re-pairing.
        let when = |v: &Value| v.as_f64().and_then(derive_iso);
        let stamp = |v: &Value| when(v).or_else(|| v.as_str().map(str::to_owned));
        let mut link_log = Vec::new();
        if let Some(at) = stamp(&link["paired_at"]) {
            link_log.push(format!("paired {at}"));
        }
        if link["not_linked_since_start"] == true {
            link_log.push(match when(&link["server_started_at"]) {
                Some(at) => format!("not linked since this server started ({at})"),
                None => "not linked since this server started".to_owned(),
            });
        }
        // Worded from the node's linked state, not by comparing the two times: on a relink the
        // new link's time is set first and the replaced link's end recorded a few ms later, so a
        // linked node's ended link is always an earlier one, never the node going away.
        let linked = when(&link["linked_at"]).map(|at| format!("last linked {at}"));
        if n["linked"].as_bool() == Some(true) {
            if let Some(at) = when(&link["gone_at"]) {
                link_log.push(format!("previous link ended {at}"));
            }
            link_log.extend(linked);
        } else {
            link_log.extend(linked);
            if let Some(at) = when(&link["gone_at"]) {
                link_log.push(format!("link ended {at}"));
            }
        }
        if link["owed"] == true {
            link_log.push("runs cut off when it went are owed recovery".to_owned());
        }
        machines.push(json!({"id":id,"name":n.get("label").filter(|v|v.is_string()).unwrap_or(&n["node"]),
            "role":"Execution Node","connectivity":{"status":status,"links":link["links"],"log_tail":if link_log.is_empty() {Value::Null} else {json!(link_log.join(" · "))}},"release":{"commit":if facts["build"]["commit"].is_string() {&facts["build"]["commit"]} else {&facts["commit"]},
                "version":if facts["build"]["release"].is_string() {&facts["build"]["release"]} else {&facts["release"]}},
            "hardware":{"os":if jobs["platform"].is_string() {&jobs["platform"]} else {&facts["platform"]},"cpus":jobs["cpus"],"job_memory_cap_mb":jobs["memoryMb"],
                "memory_mb":facts["machine"]["memory_total_mb"]},
            "allocated":{"kind":"job_slots","slots_total":slots,"slots_used":used,"cpus_total":jobs["cpus"],
                "cpus_used":cpu_used,"slots_pct":slots.filter(|s|*s>0).zip(used).map(|(s,u)|u as f64/s as f64*100.0)},
            "measured":{"cpu_pct":null,"ram_pct":null},"active_jobs":active,"missing_telemetry":missing}));
    }
    json!({"machines":machines,"missing_telemetry":missing,
        "queued_jobs":live.jobs.as_ref().map(|j|array(&j["queued"]).iter().take(AUX_MOST).map(|j|json!({"operation":j["operation"]})).collect::<Vec<_>>()),
        "held_for_owner_jobs":live.jobs.as_ref().map(|j|array(&j["held_for_owner"]).iter().take(AUX_MOST).map(|j|json!({"operation":j["operation"]})).collect::<Vec<_>>()),
        "sources":{"nodes_reported":live.nodes.is_some(),"paired_nodes_reported":live.pairing_error.is_none(),"jobs_reported":live.jobs.is_some(),
            "runtime_catalogue_reported":live.execution.is_some(),"capacity_reported":live.capacity.is_some()}})
}

/// Groups every board needs whole: work that still needs someone, and work returned without a
/// met outcome (the original classifies these as Verification, Blocked or Ended, so they carry
/// review and blocker signals). Only `completed` is history and paged.
pub const OPEN_GROUPS: [&str; 4] = ["needs_you", "in_flight", "returned", "unknown"];
/// How many open items one snapshot carries. Beyond it the remainder is declared, never dropped
/// silently (`pagination.open_omitted` and a warning).
pub const OPEN_MOST: usize = 500;

/// How far the kept Work model the board was read from is behind the record, measured.
#[derive(Clone, Debug, PartialEq)]
pub struct ModelLag {
    /// "behind": the model did not catch up within two waits; "failed": its last update failed
    /// and it is being rebuilt; "unchecked": the record was busy (its readers were all in use), so
    /// currency was not confirmed (the model is not known to be wrong).
    pub why: &'static str,
    pub model_at: Option<mentis_record::Position>,
    pub record_at: Option<mentis_record::Position>,
}
impl ModelLag {
    /// Record changes (entries, acts and deliveries) the model has not taken in yet.
    pub fn changes_behind(&self) -> Option<u64> {
        let (m, r) = (self.model_at?, self.record_at?);
        Some(
            r.entry.saturating_sub(m.entry)
                + r.operational.saturating_sub(m.operational)
                + r.delivery.saturating_sub(m.delivery),
        )
    }
    pub fn words(&self) -> String {
        let n = match self.changes_behind() {
            Some(n) => format!("{n} record change(s) behind the record"),
            None => "behind the record by an unmeasured amount".to_owned(),
        };
        match self.why {
            "failed" => format!(
                "The Work model's last update failed and it is being rebuilt; this snapshot shows the model as it stood, {n}."
            ),
            "unchecked" => match self.changes_behind() {
                Some(n) => format!(
                    "The record was busy (its readers were all in use), so this snapshot's currency could not be confirmed; as last measured, the Work model was {n} record change(s) behind the record."
                ),
                None => "The record was busy (its readers were all in use), so this snapshot is not confirmed current; the Work model is shown as it stands.".to_owned(),
            },
            _ => format!(
                "The record was moving faster than the Work model caught up; this snapshot shows the model as it stands, {n}."
            ),
        }
    }
    pub fn json(&self) -> Value {
        json!({"behind": true, "why": self.why,
            "model_position": self.model_at.map(|p| p.to_string()),
            "record_position": self.record_at.map(|p| p.to_string()),
            "changes_behind": self.changes_behind()})
    }
}

/// Read the kept Work model for the board. While agents work, the record can move faster than the
/// model catches up within [`WAIT`] (TEST: ~15 % of board reads refused as Busy after 2 s). A
/// monitoring board is better served by the model as it stands, said so with its measured lag,
/// than by no board: a model that is behind is waited for once more (at most 2 x [`WAIT`] in all,
/// well inside the client's 20 s), then read as it stands. Only a model never built is Busy.
pub fn read_model<T>(
    kept: &mentis_ops::current_work::CurrentWork,
    record: &dyn mentis_record::RecordReader,
    read: impl Fn(&mentis_ops::current_work::Model) -> T,
) -> (Option<T>, Option<ModelLag>) {
    let record_now = || {
        record
            .read_scope(ReadClass::Foreground)
            .ok()
            .map(|s| s.position())
    };
    settle_model_read(
        || kept.current(record, WAIT, &read),
        || kept.with(|m| m.map(|m| (read(m), m.cursor))),
        record_now,
    )
}

/// The policy of [`read_model`], over any attempt: two current reads, then the model as it
/// stands when it was behind (or its last update failed), with its lag measured; never when it
/// was never built.
pub fn settle_model_read<T>(
    mut attempt: impl FnMut() -> Result<T, mentis_ops::current_work::NotCurrent>,
    as_it_stands: impl FnOnce() -> Option<(T, mentis_record::Position)>,
    record_now: impl FnOnce() -> Option<mentis_record::Position>,
) -> (Option<T>, Option<ModelLag>) {
    use mentis_ops::current_work::NotCurrent;
    let mut last = None;
    // The latest record position any attempt measured (a Behind), kept when a later attempt
    // could not measure it.
    let mut asked_at = None;
    for _ in 0..2 {
        match attempt() {
            Ok(v) => return (Some(v), None),
            Err(e @ NotCurrent::Behind { .. }) => {
                if let NotCurrent::Behind { record_at, .. } = &e {
                    asked_at = Some(*record_at);
                }
                last = Some(e);
            }
            Err(e @ (NotCurrent::Failed(_) | NotCurrent::Unchecked(_))) => last = Some(e),
            Err(NotCurrent::NotReady) => return (None, None),
        }
    }
    let Some((v, model_at)) = as_it_stands() else {
        return (None, None);
    };
    let why = match last {
        Some(NotCurrent::Behind { .. }) => "behind",
        Some(NotCurrent::Unchecked(_)) => "unchecked",
        _ => "failed",
    };
    // The record as it stands now (it may have moved on since the ask), else as it was asked.
    let now = record_now();
    // Currency unchecked at the ask but measured NOW at or past the record: no lag at all. (An
    // earlier measurement is not enough: the record may have moved since.)
    if why == "unchecked"
        && now.is_some_and(|r| mentis_ops::current_work::tail::at_or_past(model_at, r))
    {
        return (Some(v), None);
    }
    let mut record_at = now.or(asked_at);
    // Unchecked against only an earlier position the model has since reached: nothing is
    // measured now, so no amount (never "0 behind") is said.
    if why == "unchecked"
        && record_at.is_some_and(|r| mentis_ops::current_work::tail::at_or_past(model_at, r))
    {
        record_at = None;
    }
    (
        Some(v),
        Some(ModelLag {
            why,
            model_at: Some(model_at),
            record_at,
        }),
    )
}

/// The left-out buckets, in rank order. Their names say what the board itself would show.
pub const SIGNAL_BUCKETS: [&str; 7] = [
    "needs_you",
    "moving",
    "owed",
    "blocked",
    "returned_not_met",
    "ended",
    "not_started_or_parked",
];

/// How much an open item signals, lowest first, for choosing which open items a bounded snapshot
/// keeps. It is the board's OWN classification ([`derive::classify_wait_state`], as the snapshot
/// assigns it, without enrichment), so a wider window never shows less of what the board counts:
/// Needs You / owner; Active / moving; Review / dependency (owed); Blocked; returned without its
/// outcome met; other Completed / Ended; then Queued / not started / parked.
pub fn open_signal(v: &Value) -> u8 {
    let (category, _, _) = derive::classify_wait_state(v, None, &json!({}), &json!({}));
    match category.as_str() {
        _ if text(&v["group"]) == "needs_you" => 0,
        "owner_intervention" => 0,
        "active_execution" => 1,
        "review_waiting" | "dependency_waiting" => 2,
        "infra_blocker" => 3,
        "completed_ended"
            if text(&v["group"]) == "returned"
                || matches!(
                    text(&v["state"]),
                    "returned" | "claimed-not-met" | "claimed-partly"
                ) =>
        {
            4
        }
        "completed_ended" => 5,
        _ => 6,
    }
}

/// D1: the board read pages HISTORY only. The first page carries every open item in the window
/// (up to [`OPEN_MOST`], the rest declared) plus `limit` completed items from `offset`; later
/// pages carry history only. When the open bound applies, the open items kept are the most
/// signalling ones ([`open_signal`], native order within a rank), never simply the first in
/// native order. Items are emitted in native order (GROUPS: needs_you, in_flight, completed,
/// returned, unknown), so history is not necessarily after every open item.
pub fn page_work(all: &[Value], offset: usize, limit: usize) -> (Vec<Value>, Value) {
    let is_open = |v: &Value| OPEN_GROUPS.contains(&text(&v["group"]));
    let open: Vec<usize> = (0..all.len()).filter(|i| is_open(&all[*i])).collect();
    let open_total = open.len();
    let history_total = all.len() - open_total;
    let open_kept = if offset == 0 {
        open_total.min(OPEN_MOST)
    } else {
        0
    };
    let mut ranked = open.clone();
    ranked.sort_by_key(|i| open_signal(&all[*i])); // stable: native order within a rank
    let kept: BTreeSet<usize> = ranked.into_iter().take(open_kept).collect();
    let mut omitted_by_signal = [0usize; SIGNAL_BUCKETS.len()];
    for i in &open {
        if offset == 0 && !kept.contains(i) {
            omitted_by_signal[open_signal(&all[*i]) as usize] += 1;
        }
    }
    let mut history_seen = 0;
    let mut out = Vec::new();
    for (i, v) in all.iter().enumerate() {
        if is_open(v) {
            if kept.contains(&i) {
                out.push(v.clone());
            }
        } else {
            if history_seen >= offset && history_seen < offset + limit {
                out.push(v.clone());
            }
            history_seen += 1;
        }
    }
    let history_returned = history_total.saturating_sub(offset).min(limit);
    let next = offset + history_returned;
    let page = json!({"open_total":open_total,"open_returned":open_kept,
        "open_omitted":if offset == 0 { open_total - open_kept } else { 0 },
        "open_omitted_by_signal":SIGNAL_BUCKETS.iter().zip(omitted_by_signal).map(|(k, n)| ((*k).to_owned(), json!(n))).collect::<serde_json::Map<_, _>>(),
        "history_total":history_total,"history_returned":history_returned,
        "has_more":next < history_total,
        "next_offset":if next < history_total && next <= OFFSET_MOST { Some(next) } else { None }});
    (out, page)
}

/// Where each open Needs You decision is held: the Work it was asked under -- of the Work items
/// whose tree holds the decision's expectation, the innermost (the one whose tree is smallest: a
/// delegated request is a Work item inside its parent's tree, ops-delegated review N2), the first
/// written where two are alike -- and every Work item whose tree holds it, in write order. A
/// kept-model read, no history scan.
#[derive(Debug, Default)]
pub struct DecisionsUnder {
    /// decision -> the Work it was asked under.
    pub asked: BTreeMap<String, String>,
    /// decision -> every Work item whose tree holds it (the one asked under among them).
    pub held: BTreeMap<String, Vec<String>>,
}

impl DecisionsUnder {
    pub fn get(&self, decision: &str) -> Option<&String> {
        self.asked.get(decision)
    }
}

fn decisions_under(
    model: &mentis_ops::current_work::Model,
    wanted: &BTreeSet<String>,
) -> DecisionsUnder {
    let mut under: BTreeMap<String, (usize, String)> = BTreeMap::new();
    let mut held: BTreeMap<String, Vec<String>> = BTreeMap::new();
    if wanted.is_empty() {
        return DecisionsUnder::default();
    }
    for trunk in model.trunks.in_order() {
        let Some(p) = model.items.get(&trunk.id) else {
            continue;
        };
        for below in &p.scope {
            if below.act == "expectation-recorded" && wanted.contains(&below.id) {
                held.entry(below.id.clone()).or_default().push(trunk.id.clone());
                match under.get(&below.id) {
                    Some((size, _)) if *size <= p.scope.len() => {}
                    _ => {
                        under.insert(below.id.clone(), (p.scope.len(), trunk.id.clone()));
                    }
                }
            }
        }
    }
    DecisionsUnder {
        asked: under.into_iter().map(|(d, (_, w))| (d, w)).collect(),
        held,
    }
}

/// The Work items in `needs_you` counted so that each open decision counts once (review N2): an
/// item whose tree holds an open Needs You decision counts only where that decision is asked
/// ([`decisions_under`]); one that needs you for anything else counts as itself.
fn needs_you_once(
    model: &mentis_ops::current_work::Model,
    work: &Py,
    wanted: &BTreeSet<String>,
    under: &DecisionsUnder,
) -> i64 {
    let asked_under: BTreeSet<&str> = under.asked.values().map(String::as_str).collect();
    let mut n = 0;
    for item in work.get("items").and_then(Py::as_list).unwrap_or(&[]) {
        if item.get("group").and_then(Py::as_str) != Some("needs_you") {
            continue;
        }
        let Some(id) = item.get("expectation").and_then(Py::as_str) else {
            n += 1;
            continue;
        };
        let holds_one = model.items.get(id).is_some_and(|p| {
            p.scope
                .iter()
                .any(|b| b.act == "expectation-recorded" && wanted.contains(&b.id))
        });
        if !holds_one || asked_under.contains(id) {
            n += 1;
        }
    }
    n
}

/// The question a Needs You row asks, as the hygiene surface words it.
fn needs_question(row: &Value) -> Value {
    let q0 = &row["questions"][0];
    for v in [
        &row["question"],
        &q0["question"],
        &row["lead"],
        &q0["because"],
        &row["because"],
    ] {
        if v.as_str().is_some_and(|s| !s.trim().is_empty()) {
            return v.clone();
        }
    }
    Value::Null
}

/// Seconds since the epoch as an ISO-8601 UTC time.
fn derive_iso(seconds: f64) -> Option<String> {
    jiff::Timestamp::from_microsecond((seconds * 1e6) as i64)
        .ok()
        .map(|t| t.strftime("%Y-%m-%dT%H:%M:%SZ").to_string())
}

fn array(v: &Value) -> &[Value] {
    v.as_array().map(Vec::as_slice).unwrap_or(&[])
}
fn text(v: &Value) -> &str {
    v.as_str().unwrap_or("")
}
fn value(py: &Py) -> Result<Value, Reply> {
    serde_json::from_str(&py.dumps()).map_err(|_| Reply::Busy)
}
fn response(status: u16, v: Value) -> Reply {
    let body = serde_json::to_vec(&v).expect("JSON value serializes");
    if body.len() > RESPONSE_MOST {
        return response(
            503,
            json!({"error":"Operations snapshot exceeds its byte budget; request a smaller limit", "kind":"SnapshotTooLarge"}),
        );
    }
    Reply::Answer {
        status,
        content_type: "application/json",
        body,
    }
}

/// Bound nested data too: native work items carry growing executions, reasons and evidence.
/// Every truncation is declared in meta; a full record remains at its native detail read.
fn bounded(v: &Value, depth: usize, cut: &mut bool) -> Value {
    match v {
        Value::String(s) if s.len() > 4096 => {
            *cut = true;
            Value::String(s.chars().take(1024).collect())
        }
        Value::Array(a) if depth > 0 => {
            *cut |= a.len() > 32;
            Value::Array(
                a.iter()
                    .take(32)
                    .map(|v| bounded(v, depth - 1, cut))
                    .collect(),
            )
        }
        Value::Object(o) if depth > 0 => {
            *cut |= o.len() > 64;
            Value::Object(
                o.iter()
                    .take(64)
                    .map(|(k, v)| (k.clone(), bounded(v, depth - 1, cut)))
                    .collect(),
            )
        }
        Value::Array(_) | Value::Object(_) => {
            *cut = true;
            Value::Null
        }
        _ => v.clone(),
    }
}

fn number(q: &Query, name: &str, default: usize, max: usize) -> Result<usize, Reply> {
    let Some(raw) = q.first(name) else {
        return Ok(default);
    };
    if !raw.bytes().all(|b| b.is_ascii_digit()) {
        return Err(bad_request("pagination takes non-negative integers"));
    }
    raw.parse::<usize>()
        .ok()
        .filter(|n| *n <= max)
        .ok_or_else(|| bad_request("pagination exceeds the Operations read bound"))
}

/// An internal call to an existing native adapter, not an HTTP call and not a bypass of
/// another route's authority. Only non-security read models are used, after this route's gate.
fn native(context: &Context, name: &str, path: &str, query: &str) -> Result<Value, Reply> {
    let route = super::find(name).expect("registered native source");
    let ask = Ask {
        gone: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        method: "GET".into(),
        path: path.into(),
        query: query.into(),
        headers: vec![],
    };
    match (route.answer)(context, &ask) {
        Reply::Answer {
            status: 200, body, ..
        } => serde_json::from_slice(&body).map_err(|_| Reply::Busy),
        _ => Err(Reply::Busy),
    }
}

/// What one snapshot has already read of workflows: most items share a few conversations and the
/// same governing references, so each conversation's governing references and each reference
/// set's names are read once per snapshot (the record does not move under one read scope).
#[derive(Default)]
pub struct WorkflowMemo {
    governing: HashMap<Option<String>, Vec<String>>,
    names: HashMap<Vec<String>, Vec<String>>,
}

/// Workflow names held across snapshots, per Brain and Work item, while the item's own record
/// is unchanged (its last activity, state, stage and conversation) and for at most
/// [`WORKFLOW_HELD`]: a Workflow placed on the item writes under it and changes the stamp; a change
/// to what governs its conversation, or a renamed Workflow, is seen within that bound (disclosed in
/// the snapshot's limitations). Only a read from the record starts a hold; using it does not extend
/// it. Every refresh otherwise re-read every item's workflow, which dominated the snapshot's cost.
pub const WORKFLOW_HELD: std::time::Duration = std::time::Duration::from_secs(120);
const WORKFLOW_HELD_MOST: usize = 20_000;

/// The hold itself, with the clock passed in so it can be tested.
pub struct WorkflowHold {
    held: HashMap<(String, String), (String, Instant, Vec<String>)>,
    most: usize,
}
impl WorkflowHold {
    pub fn new(most: usize) -> Self {
        Self {
            held: HashMap::new(),
            most,
        }
    }
    /// The names held for this Brain and item, if its stamp is unchanged and the hold is younger
    /// than [`WORKFLOW_HELD`] at `now`.
    pub fn get(&self, brain: &str, id: &str, stamp: &str, now: Instant) -> Option<Vec<String>> {
        self.held
            .get(&(brain.to_owned(), id.to_owned()))
            .filter(|(s, at, _)| s == stamp && now.saturating_duration_since(*at) < WORKFLOW_HELD)
            .map(|(_, _, names)| names.clone())
    }
    pub fn put(&mut self, brain: &str, id: &str, stamp: String, names: &[String], now: Instant) {
        if self.held.len() >= self.most {
            self.held
                .retain(|_, (_, at, _)| now.saturating_duration_since(*at) < WORKFLOW_HELD);
            if self.held.len() >= self.most {
                self.held.clear();
            }
        }
        self.held.insert(
            (brain.to_owned(), id.to_owned()),
            (stamp, now, names.to_vec()),
        );
    }
    pub fn len(&self) -> usize {
        self.held.len()
    }
    pub fn is_empty(&self) -> bool {
        self.held.is_empty()
    }
}
fn workflow_cache() -> &'static std::sync::Mutex<WorkflowHold> {
    static HELD: std::sync::OnceLock<std::sync::Mutex<WorkflowHold>> = std::sync::OnceLock::new();
    HELD.get_or_init(|| std::sync::Mutex::new(WorkflowHold::new(WORKFLOW_HELD_MOST)))
}
/// What must be unchanged for held names to stand: the item's last activity (a Workflow placed on
/// it writes under it), state, stage and origin conversation.
pub fn workflow_stamp(item: &Value) -> String {
    format!(
        "{}|{}|{}|{}",
        item["last_activity_at"], item["state"], item["stage"], item["origin"]["conversation"]
    )
}
fn held_workflows(brain: &str, id: &str, stamp: &str) -> Option<Vec<String>> {
    let held = workflow_cache().lock().unwrap_or_else(|e| e.into_inner());
    held.get(brain, id, stamp, Instant::now())
}
fn hold_workflows(brain: &str, id: &str, stamp: String, names: &[String]) {
    let mut held = workflow_cache().lock().unwrap_or_else(|e| e.into_inner());
    held.put(brain, id, stamp, names, Instant::now());
}

/// The named Workflows governing one Work item, read from the record only (no drawer).
/// Every item in a snapshot gets this, inside or outside the enrichment budget, so a board
/// never mistakes "not read" for "no named workflow".
fn workflow_names(
    context: &Context,
    scope: &mut dyn mentis_record::ReadScope,
    id: &str,
    memo: &mut WorkflowMemo,
) -> Result<Vec<String>, Reply> {
    let mut rec = crate::artifacts::Rec::reading(scope, &context.brain);
    let act = rec
        .act(Some(id))
        .map_err(|_| Reply::Busy)?
        .ok_or(Reply::Busy)?;
    let mut refs =
        crate::change_workflow::governed_named(&mut rec, &act).map_err(|_| Reply::Busy)?;
    if refs.is_empty() {
        let key = act.conversation.clone();
        refs = match memo.governing.get(&key) {
            Some(held) => held.clone(),
            None => {
                let read = mentis_ops::compose::governing_now(
                    &mut rec.scope(),
                    act.conversation.as_deref(),
                    None,
                )
                .map_err(|_| Reply::Busy)?;
                memo.governing.insert(key, read.clone());
                read
            }
        };
    }
    if let Some(held) = memo.names.get(&refs) {
        return Ok(held.clone());
    }
    let workflows =
        crate::change_workflow::workflows_of(&mut rec, &refs).map_err(|_| Reply::Busy)?;
    let mut names = Vec::new();
    for wid in workflows.iter().take(32) {
        if let Some(entry) = rec.entry(wid).map_err(|_| Reply::Busy)? {
            if let Some(name) = entry.body.get("name").and_then(Py::as_str) {
                names.push(name.to_owned());
            }
        }
    }
    memo.names.insert(refs, names.clone());
    Ok(names)
}

/// Record-only enrichment. Never invoke the drawer projector here: it re-derives Git
/// stages and can open a recorded repository path. The board already has the kept stage.
fn record_summary(
    context: &Context,
    item: &Value,
    memo: &mut WorkflowMemo,
) -> Result<Value, Reply> {
    let id = text(&item["expectation"]);
    let mut scope = context
        .record
        .read_scope(ReadClass::Foreground)
        .map_err(|_| Reply::Busy)?;
    let lineage = mentis_ops::lineage::lineage(scope.as_mut(), id).map_err(|_| Reply::Busy)?;
    let lineage = lineage
        .as_ref()
        .map(value)
        .transpose()?
        .unwrap_or(Value::Null);
    let workflows = workflow_names(context, scope.as_mut(), id, memo)?;
    let member_ids: BTreeSet<&str> = array(&lineage["members"])
        .iter()
        .filter_map(|m| m["request"].as_str())
        .collect();
    let review_ids: BTreeSet<&str> = array(&lineage["members"])
        .iter()
        .filter(|m| m["role"] == "review")
        .filter_map(|m| m["request"].as_str())
        .collect();
    let (active, _) = context.snapshots.runs().observed();
    let review = active.iter().any(|e| {
        e.for_expectation
            .as_deref()
            .is_some_and(|id| review_ids.contains(id))
    });
    let executions: Vec<Value> = active
        .iter()
        .filter(|e| {
            e.for_expectation
                .as_deref()
                .is_some_and(|id| member_ids.contains(id))
        })
        .take(32)
        .map(|e| {
            json!({"execution":e.reference,"agent":e.participant,"runtime":e.runtime,
            "expectation":e.for_expectation,"state":"running"})
        })
        .collect();
    let runtimes: BTreeSet<&str> = executions
        .iter()
        .filter_map(|e| e["runtime"].as_str())
        .collect();
    let detached: Vec<Value> = array(&item["detached"])
        .iter()
        .take(32)
        .map(|dt| {
            let mut dt = dt.clone();
            dt["report_because"] = dt["report"]["because"].clone();
            dt
        })
        .collect();
    Ok(
        json!({"runtimes":runtimes,"executions_list":executions,"executions_scope":"held active executions only; full history at native work detail",
        "has_active_review_member":review,"workflow_names":workflows,
        "models":lineage["tokens_by_model"],"timing":lineage["time"],"tokens":lineage["tokens"],
        "members":lineage["members"],"follows":lineage["follows"],"runs_summary":lineage["runs"],
        "requests_summary":lineage["requests"],"corrective_cycles":lineage["corrective_cycles"],
        "verdicts":lineage["verdicts"],"lineage_truncated":lineage["truncated"],"detached":detached,
        "decisions":null,"outcome":item["claim"]["summary"]}),
    )
}

fn answer(context: &Context, ask: &Ask) -> Reply {
    answer_with_live(context, ask, LiveSources::default())
}

/// Connection seam: call only after the registered route's owner/client/grant checks.
/// Sources are held observations; this function starts no probe and asks no runtime to execute.
pub fn answer_with_live(context: &Context, ask: &Ask, live: LiveSources) -> Reply {
    let deletion = crate::conversation_erasure::CommitMark::take(&context.brain);
    let reply = snapshot(context, ask, live);
    if deletion.overlapped() {
        Reply::Busy
    } else {
        reply
    }
}

fn snapshot(context: &Context, ask: &Ask, live: LiveSources) -> Reply {
    if ask.path != "/fluid/api/operations/board" || ask.method != "GET" {
        return Reply::NotOwned;
    }
    let Some(q) = Query::parse(&ask.query) else {
        return bad_request("invalid Operations query");
    };
    // In particular base_url/path/url never become inputs, and unknown options do not silently work.
    for raw in ask.query.split('&').filter(|s| !s.is_empty()) {
        let key = raw.split('=').next().unwrap_or("");
        if !["window", "limit", "offset", "enrich", "markers"].contains(&key) {
            return bad_request("unknown Operations query field");
        }
        if q.all(key).len() > 1 {
            return bad_request("duplicate Operations query field");
        }
    }
    let window = q.first("window").unwrap_or("48h");
    let hours = match window {
        "24h" => 24,
        "48h" => 48,
        "7d" => 168,
        "14d" => 336,
        "30d" => 720,
        "all" => 0,
        _ => return bad_request("window must be 24h, 48h, 7d, 14d, 30d or all"),
    };
    let limit = match number(&q, "limit", 100, ITEM_MOST) {
        Ok(n) if n > 0 => n,
        Ok(_) => return bad_request("limit must be positive"),
        Err(r) => return r,
    };
    let offset = match number(&q, "offset", 0, OFFSET_MOST) {
        Ok(n) => n,
        Err(r) => return r,
    };
    let enrich = match q.first("enrich") {
        None | Some("1") => true,
        Some("0") => false,
        _ => return bad_request("enrich must be 0 or 1"),
    };
    let mut markers = derive::TestMarkerConfig::default();
    if let Some(raw) = q.first("markers") {
        if raw.len() > 1024 {
            return bad_request("marker vocabulary exceeds 1024 bytes");
        }
        markers.phrases = raw
            .split(',')
            .filter(|s| !s.is_empty())
            .take(32)
            .map(str::to_owned)
            .collect();
        markers.numbered_prefixes.clear();
    }
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs_f64();
    let began = Instant::now();
    // A reader slot can be briefly unavailable under load: asked again once, but only after a
    // quick refusal -- one that already waited its reader patience is not waited for twice, so
    // the read stays inside the client's 20 s timeout.
    let owner_read = || {
        context
            .record
            .read_scope(ReadClass::Foreground)
            .and_then(|mut scope| mentis_ops::window::classify::owner_of(scope.as_mut()))
    };
    let owner = match owner_read().or_else(|e| {
        if began.elapsed() > std::time::Duration::from_secs(1) {
            return Err(e);
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
        owner_read()
    }) {
        Ok(owner) => owner,
        Err(_) => return Reply::Busy,
    };
    let since = (hours > 0).then_some(now - f64::from(hours) * 3600.0);
    // Needs You is read first: its open decisions name the Work they are asked under (D7), and
    // every row keeps its own conversation name when the conversation list is capped (D6).
    let needs = native(context, "needs-you-items", "/fluid/api/needs-you/items", "");
    let decision_ids: BTreeSet<String> = needs
        .as_ref()
        .map(|v| {
            array(&v["items"])
                .iter()
                .filter_map(|i| i["key"].as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default();
    // No per-group cap: every open item in the window is applicable to every board (D1). Only
    // history (completed/returned) is paged below.
    let asked = Asked {
        viewer: owner.as_deref(),
        conversation: None,
        completed_since: since,
        active_since: since,
        limit: None,
        runtime_why_not: None,
        observes: context.current_work.observes(),
    };
    let (read, model_behind) = read_model(&context.current_work, &*context.record, |model| {
        overview(model, &asked).map(|mut work| {
            let under = decisions_under(model, &decision_ids);
            let once = needs_you_once(model, &work, &decision_ids, &under);
            if let Some(mut counts) = work.get("counts").cloned() {
                counts.set("needs_you", Py::int(once));
                work.set("counts", counts);
            }
            (work, under)
        })
    });
    let (work, under) = match read {
        Some(Ok((py, under))) => match value(&py) {
            Ok(v) => (v, under),
            Err(r) => return r,
        },
        _ => return Reply::Busy,
    };
    let total = work["counts"]["all"].as_u64().unwrap_or(0) as usize;
    let (raw, page) = page_work(array(&work["items"]), offset, limit);
    let mut warnings = Vec::new();
    if let Some(lag) = &model_behind {
        warnings.push(lag.words());
    }
    // The model's lag, and -- where a round asking git again is under way -- how many items' stage
    // (merged, deployed) it has still to ask, beside it: a merge or deploy writes nothing, so it
    // reaches those items only as the round does (ops-delegated review N4)
    let mut model_label = model_behind
        .as_ref()
        .map(ModelLag::json)
        .unwrap_or(json!({"behind":false}));
    let git_left = context
        .current_work
        .with(|m| m.map_or(0, |m| m.git_left.len()));
    if git_left > 0 {
        model_label["git_items_left"] = json!(git_left);
        // said where the lag is said, so the Board's notes carry it too (review R2-N1); the same
        // words as the front's `modelLag`
        warnings.push(format!(
            "Merges and deploys are still being checked for {git_left} Work item{}; their stage may lag.",
            if git_left == 1 { "" } else { "s" }
        ));
    }
    let mut cut = false;
    let mut limitations: Vec<String> = vec![
        "Host OS CPU/RAM and per-node measured CPU/RAM/VRAM are unreported. Local model measurements appear only when supplied by native held capacity; no filesystem or host probe is performed.".into(),
        "Security session/device/node credentials are omitted; /api/owner/security is never called or copied.".into(),
        "Snapshot detail is record-only lineage/workflow plus held active executions. Full execution history and decision text are read through native work detail on inspection.".into(),
        "External Coordinator activity is each machine's own exported metadata (lanes, job logs and scripts, CLI sessions, releases), carried by its node link or read by this server for its own machine; it is never native Work, and a machine without a report shows as such, not as zero.".into(),
        format!("Every open Work item in the window is included (up to {OPEN_MOST}; any beyond are counted as omitted). Only completed history is paged (up to 200 per page). Enrichment covers 12 items, auxiliary lists 500, nested arrays 32, depth 8, and the response 4 MiB (external activity at most 1 MiB of it)."),
    ];
    if live.jobs.is_none()
        || live.nodes.is_none()
        || live.execution.is_none()
        || live.capacity.is_none()
    {
        limitations.push("Some job/node/capacity/runtime sources are unreported; their absence is not an observed zero.".into());
    }
    let job_index = jobs_index(live.jobs.as_ref());
    let node_labels = Value::Object(
        live.nodes
            .as_deref()
            .unwrap_or(&[])
            .iter()
            .take(AUX_MOST)
            .filter_map(|n| {
                n["node"]
                    .as_str()
                    .map(|id| (id.to_owned(), n.get("label").cloned().unwrap_or(json!(id))))
            })
            .collect(),
    );
    let convs = match native(
        context,
        "fluid-conversations",
        "/fluid/api/conversations",
        "activity=1&limit=500",
    ) {
        Ok(v) => v,
        Err(_) => {
            warnings.push("Conversation metadata unavailable".into());
            Value::Null
        }
    };
    let participants = match native(
        context,
        "fluid-participants",
        "/fluid/api/participants",
        "limit=500",
    ) {
        Ok(v) => v,
        Err(_) => {
            warnings.push("Participant metadata unavailable".into());
            Value::Null
        }
    };
    let mut conv_map: BTreeMap<String, Value> = array(&convs["conversations"])
        .iter()
        .take(AUX_MOST)
        .filter_map(|c| c["id"].as_str().map(|id| (id.to_owned(), c.clone())))
        .collect();
    // D6: the conversation list is capped, the Brain may hold more. Name every conversation
    // this snapshot shows Work or a decision from, so names and test markers never depend on
    // whether a conversation is among the newest 500.
    let mut unnamed: BTreeSet<String> = raw
        .iter()
        .filter_map(|i| i["origin"]["conversation"].as_str())
        .filter(|c| !conv_map.contains_key(*c))
        .map(str::to_owned)
        .collect();
    if let Ok(ny) = &needs {
        for row in array(&ny["items"]).iter().take(AUX_MOST) {
            let cid = text(&row["conversation"]);
            if !cid.is_empty() && !conv_map.contains_key(cid) {
                if let Some(name) = row["conversation_name"].as_str().filter(|n| !n.is_empty()) {
                    conv_map.insert(
                        cid.to_owned(),
                        json!({"id":cid,"name":name,"named_outside_list":true}),
                    );
                    unnamed.remove(cid);
                } else {
                    unnamed.insert(cid.to_owned());
                }
            }
        }
    }
    let wanted: Vec<String> = unnamed.into_iter().take(NAMES_MOST).collect();
    for chunk in wanted.chunks(64) {
        let ids: Vec<&str> = chunk
            .iter()
            .map(String::as_str)
            .filter(|id| {
                id.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
            })
            .collect();
        if ids.is_empty() {
            continue;
        }
        match native(
            context,
            "names",
            "/fluid/api/names",
            &format!("ids={}", ids.join(",")),
        ) {
            Ok(v) => {
                for (cid, name) in v["names"].as_object().into_iter().flatten() {
                    if let Some(name) = name.as_str().filter(|n| !n.is_empty()) {
                        conv_map.insert(
                            cid.clone(),
                            json!({"id":cid,"name":name,"named_outside_list":true}),
                        );
                    }
                }
            }
            Err(_) => warnings
                .push("Some conversation names outside the 500-row list could not be read".into()),
        }
    }
    let conv_map = serde_json::to_value(&conv_map).expect("map serializes");
    // D7: the open owner decisions each Work item is waiting on, with their questions.
    let mut decisions_of: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    if let Ok(ny) = &needs {
        let mut loose: BTreeMap<&str, Vec<&Value>> = BTreeMap::new();
        for row in array(&ny["items"]) {
            let key = text(&row["key"]);
            if let Some(work) = under.get(key) {
                // ON EVERY CARD WHOSE TREE HOLDS IT, each naming the Work it was asked under: a
                // parent that needs the owner through its delegated request shows the question
                // it waits on (review R2-N2); it is counted once, where asked (`needs_you_once`)
                let holders = under.held.get(key).cloned().unwrap_or_else(|| vec![work.clone()]);
                for holder in holders {
                    decisions_of.entry(holder).or_default().push(json!({
                        "expectation":key,"question":needs_question(row),"answered":false,
                        "owed_by_alias":Value::Null,"kind":row["kind"],"source":"needs_you",
                        "asked_under":work}));
                }
            } else if row["kind"] == "decision" {
                loose
                    .entry(text(&row["conversation"]))
                    .or_default()
                    .push(row);
            }
        }
        // A decision asked in the Work's conversation but recorded outside its tree: linked only
        // where that is unambiguous (one Work there owes decisions, and exactly that many are
        // open there). Anything else stays unlinked, as it was.
        for (conversation, rows) in loose {
            if conversation.is_empty() {
                continue;
            }
            let owing: Vec<&Value> = raw
                .iter()
                .filter(|i| {
                    i["origin"]["conversation"] == conversation
                        && i["decisions_open"].as_u64().is_some_and(|n| n > 0)
                        && !decisions_of.contains_key(text(&i["expectation"]))
                })
                .collect();
            if let [work] = owing.as_slice()
                && work["decisions_open"].as_u64() == Some(rows.len() as u64)
            {
                let list = rows
                    .iter()
                    .map(|row| json!({"expectation":row["key"],"question":needs_question(row),"answered":false,
                        "owed_by_alias":Value::Null,"kind":row["kind"],"source":"needs_you","linked_by":"conversation"}))
                    .collect();
                decisions_of.insert(text(&work["expectation"]).to_owned(), list);
            }
        }
    }
    let mut wf_scope = context.record.read_scope(ReadClass::Foreground).ok();
    let mut memo = WorkflowMemo::default();
    let mut work_map = serde_json::Map::new();
    let mut items = Vec::new();
    let mut workflows = BTreeSet::new();
    let mut enriched = 0;
    let mut details_unavailable = 0;
    let mut workflows_unread = 0;
    let mut owed_unread = 0;
    let mut workflows_held = 0;
    let mut owed_read = 0;
    for mut item in raw {
        let id = text(&item["expectation"]).to_owned();
        let open_decisions = decisions_of.remove(&id).unwrap_or_default();
        let mut detail = None;
        // The original's priority: open work, or work at a stage whose detail changes its column.
        let priority = OPEN_GROUPS.contains(&text(&item["group"]))
            || [
                "building",
                "awaiting_review",
                "ready_to_deploy",
                "blocked",
                "awaiting_owner",
            ]
            .contains(&text(&item["stage"]));
        if enrich && priority && enriched < DETAIL_MOST && !derive::is_load_harness_item(&item) {
            enriched += 1;
            if let Ok(mut summary) = record_summary(context, &item, &mut memo) {
                for dt in summary["detached"].as_array_mut().into_iter().flatten() {
                    dt["live_job"] = job_index[text(&dt["operation"])].clone();
                }
                summary["decisions"] = json!(open_decisions);
                summary["decisions_scope"] = json!(
                    "open owner decisions from Needs You; answered decisions at native work detail"
                );
                detail = Some(summary);
            }
            if detail.is_none() {
                details_unavailable += 1;
            }
        }
        let (column, reason) = derive::classify_kanban_column(&item, detail.as_ref(), &job_index);
        // A detail holding only decisions classifies exactly as no detail, except that a wait
        // on the owner is worded by the decision's own question (D7).
        let decisions_only = json!({"decisions": open_decisions});
        let wait_detail = detail
            .as_ref()
            .or((!open_decisions.is_empty()).then_some(&decisions_only));
        let (category, label, waiting) =
            derive::classify_wait_state(&item, wait_detail, &job_index, &node_labels);
        let duration = derive::compute_state_duration(&item, detail.as_ref(), now);
        item["is_load_harness"] = json!(derive::is_load_harness_item(&item));
        item["is_stale_work"] = json!(derive::is_stale_work(&item, &duration));
        let cid = text(&item["origin"]["conversation"]).to_owned();
        let name = text(&conv_map[&cid]["name"]);
        if item["origin"].is_object() && !name.is_empty() {
            item["origin"]["conversation_name"] = json!(name);
        }
        let test_markers = derive::detect_test_markers(&[name, text(&item["title"])], &markers);
        item["test_markers"] = json!(test_markers);
        item["is_test_marked"] = json!(!test_markers.is_empty());
        item["column"] = json!(column);
        item["column_reason"] = json!(reason);
        item["wait_category"] = json!(category);
        item["wait_label"] = json!(label);
        item["waiting_for"] = json!(waiting);
        item["state_duration"] = duration;
        item["source_kind"] = json!("mentis_native");
        item["matched_jobs"] = if live.jobs.is_some() {
            json!(
                array(&item["detached"])
                    .iter()
                    .filter_map(|dt| job_index.get(text(&dt["operation"])))
                    .collect::<Vec<_>>()
            )
        } else {
            Value::Null
        };
        item["owner"] = item["agents"]
            .as_array()
            .and_then(|a| a.first())
            .cloned()
            .unwrap_or(Value::Null);
        // D2: every item's workflows are read; null only where that read failed, which a board
        // shows as unknown, never as "no named workflow".
        let names = match detail.as_ref().map(|d| d["workflow_names"].clone()) {
            Some(names) if names.is_array() => names,
            _ => {
                let stamp = workflow_stamp(&item);
                let held = held_workflows(context.record.corpus_id(), &id, &stamp);
                let from_record = held.is_none();
                workflows_held += usize::from(!from_record);
                let mut read = held.map(Ok);
                if read.is_none() {
                    read = wf_scope
                        .as_mut()
                        .map(|scope| workflow_names(context, scope.as_mut(), &id, &mut memo));
                }
                if !matches!(read, Some(Ok(_))) {
                    // A read scope is bounded; a long snapshot reopens one and asks again once.
                    wf_scope = context.record.read_scope(ReadClass::Foreground).ok();
                    read = wf_scope
                        .as_mut()
                        .map(|scope| workflow_names(context, scope.as_mut(), &id, &mut memo));
                }
                match read {
                    Some(Ok(names)) => {
                        // Only a read from the record starts (or restarts) the hold.
                        if from_record {
                            hold_workflows(context.record.corpus_id(), &id, stamp, &names);
                        }
                        json!(names)
                    }
                    _ => {
                        workflows_unread += 1;
                        Value::Null
                    }
                }
            }
        };
        item["open_decisions"] = json!(open_decisions);
        for n in array(&names).iter().filter_map(Value::as_str) {
            workflows.insert(n.to_owned());
        }
        item["workflows"] = names;
        item["detail_status"] = json!(if detail.is_some() {
            "available"
        } else {
            "unreported"
        });
        let mut blockers = Vec::new();
        for (kind, value) in [
            ("stage_blocked", &item["stage_evidence"]["blocked"]["why"]),
            ("unknown", &item["why_unknown"]),
        ] {
            if value.as_str().is_some_and(|s| !s.is_empty()) {
                blockers.push(json!({"kind":kind,"text":value}));
            }
        }
        if let Some(n) = item["decisions_open"].as_u64().filter(|n| *n > 0) {
            blockers.push(
                json!({"kind":"decision","text":format!("{n} open decision(s) awaiting owner")}),
            );
        }
        for reason in array(&item["claim"]["reasons"]).iter().take(32) {
            blockers.push(json!({"kind":"claim_held","text":reason}));
        }
        if detail.is_none() {
            for decision in open_decisions.iter().take(32) {
                blockers.push(json!({"kind":"decision_detail","text":decision["question"],"owed_by":Value::Null}));
            }
        }
        if let Some(d) = &detail {
            for decision in array(&d["decisions"])
                .iter()
                .filter(|d| d["answered"] != true)
                .take(32)
            {
                blockers.push(json!({"kind":"decision_detail","text":decision["question"],"owed_by":decision["owed_by_alias"]}));
            }
            for dt in array(&d["detached"])
                .iter()
                .filter(|d| d["report_because"].is_string())
                .take(32)
            {
                blockers.push(json!({"kind":"detached_report","text":dt["report_because"],"operation":dt["operation"]}));
            }
        }
        item["blockers"] = json!(blockers);
        let waits_on_viewer = text(&item["state"]) == "waiting-on-you"
            || text(&item["group"]) == "needs_you"
            || item["decisions_open"].as_u64().is_some_and(|n| n > 0);
        if waits_on_viewer && owner.is_some() && owed_read < OWED_MOST {
            owed_read += 1;
            item["owed"] = owed_of(context, &id, owner.as_deref(), now);
            if item["owed"].is_null() {
                // Unread is said, never shown as nothing owed (review L4).
                owed_unread += 1;
                item["owed_status"] = json!("unreported");
            }
        }
        item["detail"] = detail.unwrap_or(Value::Null);
        item["links"] = json!({"api_work_url":format!("/api/work/{id}")});
        let item = bounded(&item, 8, &mut cut);
        work_map.insert(id, item.clone());
        items.push(item);
    }
    if workflows_held > 0 {
        limitations.push(format!("Workflow names for {workflows_held} item(s) were reused from a read up to {} minutes old (each item's own changes are seen at once; a change to what governs a conversation, or a renamed Workflow, within that time). Open the Work detail for its current Workflow.", WORKFLOW_HELD.as_secs() / 60));
    }
    if owed_unread > 0 {
        warnings.push(format!("What you owe under {owed_unread} Work item(s) could not be read in this snapshot; open the Work detail for it"));
    }
    if workflows_unread > 0 {
        warnings.push(format!("Workflow names could not be read for {workflows_unread} item(s); boards show their workflow as unknown"));
    }
    if details_unavailable > 0 {
        warnings.push(format!("Detail enrichment unavailable for {details_unavailable} item(s); slim native facts remain visible"));
    }
    if items.len() > enriched {
        limitations.push("Active review membership and lineage timing are unreported outside the enrichment budget (open decision questions are read for every item, and workflow names are given for every item); snapshot execution rows are held active observations only. Open native work detail for full history.".into());
    }
    let needs = match needs {
        Ok(mut v) => {
            let total = array(&v["items"]).len();
            let shown: Vec<Value> = array(&v["items"])
                .iter()
                .take(AUX_MOST)
                .map(|v| bounded(v, 8, &mut cut))
                .collect();
            if total > shown.len() {
                warnings.push(format!("Needs You is capped at {AUX_MOST} of {total} items; use the native inbox for the remainder"));
            }
            v["items"] = json!(shown);
            v
        }
        Err(_) => {
            warnings.push("Needs You unavailable; no zero actionable count is asserted".into());
            Value::Null
        }
    };
    let hygiene = if needs.is_null() {
        Value::Null
    } else {
        derive::build_needs_you_hygiene(
            &needs,
            &Value::Object(work_map),
            &conv_map,
            &conv_map,
            now,
            &markers,
        )
    };
    let working = native(context, "working", "/api/working", "").ok();
    let mut guard = derive::build_load_test_guard(
        live.server.as_ref(),
        working.as_ref(),
        live.jobs.as_ref(),
        None,
        Some(began.elapsed().as_secs_f64() * 1000.0),
        None,
    );
    guard["paused"] = guard["should_pause"].clone();
    guard["reason"] = json!(
        array(&guard["reasons"])
            .iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join("; ")
    );
    if page["open_omitted"].as_u64().is_some_and(|n| n > 0) {
        let by = &page["open_omitted_by_signal"];
        let said: Vec<String> = SIGNAL_BUCKETS
            .iter()
            .filter_map(|k| {
                by[k]
                    .as_u64()
                    .filter(|n| *n > 0)
                    .map(|n| format!("{n} {}", k.replace('_', " ")))
            })
            .collect();
        warnings.push(format!(
            "{} open Work item(s) beyond the {OPEN_MOST}-item snapshot bound are not shown ({}); the board keeps what it ranks first (Needs You, Active, Review, Blocked, returned, ended, then queued), so counts are partial; narrow the window or use the native Work list",
            page["open_omitted"],
            said.join(", ")
        ));
    }
    // D3: the live runs and jobs the Machines view counts, slimmed to what a wallboard shows.
    // Run consent, workspaces and job commands/environment never leave this adapter.
    let working_view = working.as_ref().map(|w| {
        let open: Vec<Value> = array(&w["open"])
            .iter()
            .take(AUX_MOST)
            .map(|r| {
                let mut slim = serde_json::Map::new();
                for key in [
                    "run",
                    "runtime",
                    "started_at",
                    "state",
                    "words",
                    "persona_name",
                    // the Participant running it (`/api/working`'s `name`): a delegated
                    // Participant's run is named as theirs, not by its Persona (ops-delegated)
                    "name",
                    "for_expectation",
                    "expectation",
                    "node",
                    "at",
                ] {
                    if let Some(v) = r.get(key).filter(|v| v.is_string() || v.is_number()) {
                        slim.insert(key.to_owned(), v.clone());
                    }
                }
                Value::Object(slim)
            })
            .collect();
        json!({"open":open,"ended_count":array(&w["ended"]).len(),"draining":w["draining"]})
    });
    let jobs_view = live.jobs.as_ref().map(|_| {
        let mut by_state = json!({"running":[],"queued":[],"held_for_owner":[]});
        for job in job_index.as_object().into_iter().flat_map(|m| m.values()) {
            let mut job = job.clone();
            job["node_label"] = node_labels
                .get(text(&job["node"]))
                .cloned()
                .unwrap_or(job["node"].clone());
            if let Some(list) = by_state[text(&job["job_state"])].as_array_mut() {
                list.push(job);
            }
        }
        by_state
    });
    // Per conversation: how much Work this snapshot holds from it, as the original's rail reads.
    let mut per_conv: BTreeMap<&str, (usize, usize, usize, bool)> = BTreeMap::new();
    for item in &items {
        let cid = text(&item["origin"]["conversation"]);
        if cid.is_empty() {
            continue;
        }
        let row = per_conv.entry(cid).or_insert((0, 0, 0, true));
        row.0 += 1;
        row.1 += usize::from(item["wait_category"] == "active_execution");
        row.2 += usize::from(item["wait_category"] == "infra_blocker");
        row.3 &= item["is_load_harness"] == true;
    }
    let mut counts = BTreeMap::<String, usize>::new();
    for item in &items {
        *counts
            .entry(text(&item["wait_category"]).to_owned())
            .or_default() += 1;
    }
    let conversations: Vec<Value> = array(&convs["conversations"])
        .iter()
        .take(AUX_MOST)
        .map(|c| {
            let mut c = bounded(c, 8, &mut cut);
            c["post_count"] = c["turns"].clone();
            c["last_activity_ts"] = json!(derive::parse_timestamp_s(&c["last_activity"]));
            let name = text(&c["name"]).to_owned();
            let (work, active, blocked, all_harness) = per_conv
                .get(text(&c["id"]))
                .copied()
                .unwrap_or((0, 0, 0, false));
            c["work_count"] = json!(work);
            c["active_work_count"] = json!(active);
            c["blocked_work_count"] = json!(blocked);
            c["is_load_harness"] = json!(
                (work > 0 && all_harness)
                    || derive::is_load_harness_item(
                        &json!({"title":name,"origin":{"conversation_name":name}})
                    )
            );
            c["is_test_marked"] =
                json!(!derive::detect_test_markers(&[&name], &markers).is_empty());
            c
        })
        .collect();
    let people: Vec<Value> = array(&participants["participants"])
        .iter()
        .take(AUX_MOST)
        .map(|p| json!({"id":p.get("id").or_else(||p.get("participant")),"alias":p["alias"]}))
        .collect();
    let brain_id = context.record.corpus_id();
    if live.pairing_error.is_some() {
        // Never "no nodes": the paired nodes not linked since start are unknown (review R2). The
        // underlying error is not repeated: for a corrupt file its advice would be wrong (N2).
        warnings.push("The node pairing file could not be read; paired nodes that have not linked since this server started are unreported".to_owned());
    }
    let mut inventory = machines(&live, working.as_ref(), &job_index);
    inventory["node_labels"] = node_labels.clone();
    let inventory = bounded(&inventory, 8, &mut cut);
    if cut {
        limitations.push("Some nested evidence was truncated to the snapshot bounds; native work detail retains the complete record.".into());
    }
    if convs["next"].is_string()
        || participants["matched"]
            .as_u64()
            .is_some_and(|n| n > AUX_MOST as u64)
    {
        warnings.push("Auxiliary metadata is capped at 500 rows; use native conversation/participant lists for the remainder".into());
    }
    let external = external_view(live.external.as_deref(), now);
    let instance = context
        .brain_key
        .as_ref()
        .ok()
        .and_then(|k| k.as_deref())
        .and_then(|k| k.rsplit_once('@'))
        .map(|(_, i)| i);
    // D5: the Brain's own name (its corpus manifest), as Quiet's brand shows it.
    let (corpus_name, _) = super::brain::overview_name_role(&context.brain);
    let brain_name = corpus_name
        .as_str()
        .filter(|n| !n.trim().is_empty())
        .map(str::to_owned);
    let release = live.server.as_ref().map(|s| {
        let r = &s["release"];
        if r["version"].is_string() {
            r["version"].clone()
        } else {
            r["release"].clone()
        }
    });
    let mut answer = json!({"meta":{"fetched_at":jiff::Timestamp::now().to_string(),"instance_id":instance.unwrap_or("unreported"),
        "instance_name":brain_name.as_deref().or(instance).unwrap_or("Unreported"),"brain_id":brain_id,
        "brain_name":brain_name.as_deref().unwrap_or(brain_id),"instance_reachable":true,
        "window":window,"warnings":warnings,"limitations":limitations,"load_test_guard":guard,
        "server":{"release":release,"commit":live.server.as_ref().map(|s| &s["code"]["commit"]),"draining":live.server.as_ref().map(|s| &s["draining"])},
        "pagination":{"offset":offset,"limit":limit,"returned":items.len(),"total":total,
            "open_total":page["open_total"],"open_returned":page["open_returned"],"open_omitted":page["open_omitted"],
            "open_omitted_by_signal":page["open_omitted_by_signal"],
            "history_total":page["history_total"],"history_returned":page["history_returned"],
            "pages":"history","next_offset":page["next_offset"],"enriched":enriched,
            "has_more":page["has_more"],"offset_bound":OFFSET_MOST},
        "evidence_truncated":cut,"model":model_label},
        "mentis":{"items":items,"conversations":conversations,"participants":people,"workflows":workflows,"counts":counts,
            "native_counts":work["counts"],"scope":work["scope"],"needs_you_hygiene":hygiene,"guard":guard,
            "machines_inventory":inventory,"working":working_view,"jobs":jobs_view},
        "external": external});
    fit_external(&mut answer);
    response(200, answer)
}

/// External activity yields first when a snapshot would pass its byte budget: its sources are
/// left out (the view says how many), so Work is never refused for external activity.
fn fit_external(answer: &mut Value) {
    let size = serde_json::to_vec(&*answer).map_or(usize::MAX, |b| b.len());
    if size <= RESPONSE_MOST {
        return;
    }
    let omitted = answer["external"]["omitted_sources"].as_u64().unwrap_or(0);
    let dropped = answer["external"]
        .get_mut("sources")
        .and_then(Value::as_array_mut)
        .map(|sources| std::mem::take(sources).len() as u64);
    if let Some(dropped) = dropped {
        answer["external"]["truncated"] = json!(true);
        answer["external"]["omitted_sources"] = json!(omitted + dropped);
    }
}
