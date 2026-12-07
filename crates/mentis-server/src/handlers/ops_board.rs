//! Native Antigravity Operations snapshot. No HTTP client, configurable URL, path reader,
//! credential/session projection, or write. The registered FluidGet door owns authentication.
//! Work is read from the existing kept model, not re-discovered by scanning history.

use std::collections::{BTreeMap, BTreeSet};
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
        "release":{"commit":server["code"]["commit"]},"hardware":{"cpus":null,"memory_mb":null},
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
        let status = match n["linked"].as_bool() {
            Some(true) => "linked",
            Some(false) => "not linked",
            None => "unknown",
        };
        machines.push(json!({"id":id,"name":n.get("label").filter(|v|v.is_string()).unwrap_or(&n["node"]),
            "role":"Execution Node","connectivity":{"status":status},"release":{"commit":facts["build"]["commit"]},
            "hardware":{"os":jobs["platform"],"cpus":jobs["cpus"],"job_memory_cap_mb":jobs["memoryMb"]},
            "allocated":{"kind":"job_slots","slots_total":slots,"slots_used":used,"cpus_total":jobs["cpus"],
                "cpus_used":cpu_used,"slots_pct":slots.filter(|s|*s>0).zip(used).map(|(s,u)|u as f64/s as f64*100.0)},
            "measured":{"cpu_pct":null,"ram_pct":null},"active_jobs":active,"missing_telemetry":missing}));
    }
    json!({"machines":machines,"missing_telemetry":missing,
        "queued_jobs":live.jobs.as_ref().map(|j|array(&j["queued"]).iter().take(AUX_MOST).map(|j|json!({"operation":j["operation"]})).collect::<Vec<_>>()),
        "held_for_owner_jobs":live.jobs.as_ref().map(|j|array(&j["held_for_owner"]).iter().take(AUX_MOST).map(|j|json!({"operation":j["operation"]})).collect::<Vec<_>>()),
        "sources":{"nodes_reported":live.nodes.is_some(),"jobs_reported":live.jobs.is_some(),
            "runtime_catalogue_reported":live.execution.is_some(),"capacity_reported":live.capacity.is_some()}})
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

/// Record-only enrichment. Never invoke the drawer projector here: it re-derives Git
/// stages and can open a recorded repository path. The board already has the kept stage.
fn record_summary(context: &Context, item: &Value) -> Result<Value, Reply> {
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
    let workflows = {
        let mut rec = crate::artifacts::Rec::reading(scope.as_mut(), &context.brain);
        let act = rec
            .act(Some(id))
            .map_err(|_| Reply::Busy)?
            .ok_or(Reply::Busy)?;
        let mut refs =
            crate::change_workflow::governed_named(&mut rec, &act).map_err(|_| Reply::Busy)?;
        if refs.is_empty() {
            refs = mentis_ops::compose::governing_now(
                &mut rec.scope(),
                act.conversation.as_deref(),
                None,
            )
            .map_err(|_| Reply::Busy)?;
        }
        let refs =
            crate::change_workflow::workflows_of(&mut rec, &refs).map_err(|_| Reply::Busy)?;
        let mut names = Vec::new();
        for id in refs.iter().take(32) {
            if let Some(entry) = rec.entry(id).map_err(|_| Reply::Busy)? {
                if let Some(name) = entry.body.get("name").and_then(Py::as_str) {
                    names.push(name.to_owned());
                }
            }
        }
        names
    };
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
    let owner = match context
        .record
        .read_scope(ReadClass::Foreground)
        .and_then(|mut scope| mentis_ops::window::classify::owner_of(scope.as_mut()))
    {
        Ok(owner) => owner,
        Err(_) => return Reply::Busy,
    };
    let since = (hours > 0).then_some(now - f64::from(hours) * 3600.0);
    let asked = Asked {
        viewer: owner.as_deref(),
        conversation: None,
        completed_since: since,
        active_since: since,
        limit: Some((offset + limit + 1) as i64),
        runtime_why_not: None,
        observes: context.current_work.observes(),
    };
    let work = match context
        .current_work
        .current(&*context.record, WAIT, |model| overview(model, &asked))
    {
        Ok(Ok(py)) => match value(&py) {
            Ok(v) => v,
            Err(r) => return r,
        },
        _ => return Reply::Busy,
    };
    let total = work["counts"]["all"].as_u64().unwrap_or(0) as usize;
    let raw: Vec<Value> = array(&work["items"])
        .iter()
        .skip(offset)
        .take(limit)
        .cloned()
        .collect();
    let mut warnings = Vec::new();
    let mut cut = false;
    let mut limitations: Vec<String> = vec![
        "Host OS CPU/RAM and per-node measured CPU/RAM/VRAM are unreported. Local model measurements appear only when supplied by native held capacity; no filesystem or host probe is performed.".into(),
        "Security session/device/node credentials are omitted; /api/owner/security is never called or copied.".into(),
        "Snapshot detail is record-only lineage/workflow plus held active executions. Full execution history and decision text are read through native work detail on inspection.".into(),
        "External Coordinator activity is each machine's own exported metadata (lanes, job logs and scripts, CLI sessions, releases), carried by its node link or read by this server for its own machine; it is never native Work, and a machine without a report shows as such, not as zero.".into(),
        "Work pages are capped at 200, enrichment at 12 items, auxiliary lists at 500, nested arrays at 32, depth at 8, and response at 4 MiB. Counts describe this page unless labelled total.".into(),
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
    let conv_map: BTreeMap<String, Value> = array(&convs["conversations"])
        .iter()
        .take(AUX_MOST)
        .filter_map(|c| c["id"].as_str().map(|id| (id.to_owned(), c.clone())))
        .collect();
    let conv_map = serde_json::to_value(&conv_map).expect("map serializes");
    let mut work_map = serde_json::Map::new();
    let mut items = Vec::new();
    let mut workflows = BTreeSet::new();
    let mut enriched = 0;
    let mut details_unavailable = 0;
    for mut item in raw {
        let id = text(&item["expectation"]).to_owned();
        let mut detail = None;
        if enrich && enriched < DETAIL_MOST && !derive::is_load_harness_item(&item) {
            enriched += 1;
            if let Ok(mut summary) = record_summary(context, &item) {
                for dt in summary["detached"].as_array_mut().into_iter().flatten() {
                    dt["live_job"] = job_index[text(&dt["operation"])].clone();
                }
                detail = Some(summary);
            }
            if detail.is_none() {
                details_unavailable += 1;
            }
        }
        let (column, reason) = derive::classify_kanban_column(&item, detail.as_ref(), &job_index);
        let (category, label, waiting) =
            derive::classify_wait_state(&item, detail.as_ref(), &job_index, &node_labels);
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
        let names = detail
            .as_ref()
            .map(|d| d["workflow_names"].clone())
            .unwrap_or(Value::Null);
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
        item["detail"] = detail.unwrap_or(Value::Null);
        item["links"] = json!({"api_work_url":format!("/api/work/{id}")});
        let item = bounded(&item, 8, &mut cut);
        work_map.insert(id, item.clone());
        items.push(item);
    }
    if details_unavailable > 0 {
        warnings.push(format!("Detail enrichment unavailable for {details_unavailable} item(s); slim native facts remain visible"));
    }
    if items.len() > enriched {
        limitations.push("Workflow names and active review membership are unreported outside the enrichment budget; snapshot execution rows are held active observations only. Open native work detail for full history and decision text.".into());
    }
    let needs = match native(context, "needs-you-items", "/fluid/api/needs-you/items", "") {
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
            c
        })
        .collect();
    let people: Vec<Value> = array(&participants["participants"])
        .iter()
        .take(AUX_MOST)
        .map(|p| json!({"id":p.get("id").or_else(||p.get("participant")),"alias":p["alias"]}))
        .collect();
    let brain_id = context.record.corpus_id();
    let inventory = bounded(&machines(&live, working.as_ref(), &job_index), 8, &mut cut);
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
    response(
        200,
        json!({"meta":{"fetched_at":jiff::Timestamp::now().to_string(),"instance_id":instance.unwrap_or("unreported"),
        "instance_name":instance.unwrap_or("Unreported"),"brain_id":brain_id,"brain_name":brain_id,"instance_reachable":true,
        "window":window,"warnings":warnings,"limitations":limitations,"load_test_guard":guard,
        "server":{"release":live.server.as_ref().map(|s| &s["release"]["version"]),"commit":live.server.as_ref().map(|s| &s["code"]["commit"]),"draining":live.server.as_ref().map(|s| &s["draining"])},
        "pagination":{"offset":offset,"limit":limit,"returned":items.len(),"total":total,
            "next_offset":if offset+items.len()<total && offset+items.len()<=OFFSET_MOST {Some(offset+items.len())} else {None},"enriched":enriched,
            "has_more":offset+items.len()<total,"offset_bound":OFFSET_MOST},
        "evidence_truncated":cut},
        "mentis":{"items":items,"conversations":conversations,"participants":people,"workflows":workflows,"counts":counts,
            "native_counts":work["counts"],"scope":work["scope"],"needs_you_hygiene":hygiene,"guard":guard,
            "machines_inventory":inventory},
        "external": external}),
    )
}
