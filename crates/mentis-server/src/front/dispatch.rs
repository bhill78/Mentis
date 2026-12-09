//! The private Python-to-native hand-off during the M4 launch transition.

use std::time::Duration;

use serde_json::{Map, Value, json};
use tokio::net::TcpStream;

use super::answers::{self, Written};
use super::door::read_body;
use super::head::Head;
use super::{Shared, say};
use crate::mars::Cancellation;
use crate::mars::handoff::{self, CallerSaid};
use crate::mars::production::{self, PromptAdmission, PromptRequest};
use crate::mars::stale::Restart;

pub const PATH: &str = "/private/dispatch";
pub const DRAIN_PATH: &str = "/api/server/drain";
const BODY_MOST: u64 = 16 * 1024;
/// A hand-off carries the caller's words for the task: as much as a post may be, and no more.
const HANDOFF_MOST: u64 = 1024 * 1024;
const OPEN_TIMEOUT: Duration = Duration::from_secs(20);
const CLEANUP_TIMEOUT: Duration = Duration::from_secs(2);
const PERMISSION_WAIT: Duration = Duration::from_secs(24 * 60 * 60);

#[derive(Clone)]
struct ReleaseLaunch {
    mars: std::sync::Arc<crate::mars::Mars>,
    control: crate::mars::control::Control,
    drain: crate::mars::drain::Drain,
    grants: super::native_grants::NativeGrants,
    selection: crate::mars::selection::History,
    root: std::path::PathBuf,
    workspace: std::path::PathBuf,
    bridge: String,
    via: String,
    process: String,
    /// The server's Window, for the render check of a reply a run's end writes, and for the
    /// objects a request references (`objectref::prepare`).
    window: std::sync::Arc<mentis_ops::window::Window>,
    /// The server's record reader, for what the engine is asked about those objects.
    record: std::sync::Arc<dyn mentis_record::RecordReader>,
}

impl ReleaseLaunch {
    fn from_shared(shared: &Shared) -> Self {
        Self {
            mars: shared.mars.clone(),
            control: shared.native_control.clone(),
            drain: shared.native_drain.clone(),
            grants: shared.native_grants.clone(),
            selection: shared.native_selection.clone(),
            root: shared.mirror.brain().to_path_buf(),
            workspace: shared.workspace.clone(),
            bridge: shared.native_bridge.clone(),
            via: shared.native_via.clone(),
            process: shared.native_process.clone(),
            window: shared.context.window.clone(),
            record: shared.context.record.clone(),
        }
    }
}

/// The owner's capacity policy (`mars::capacity_policy`): POST records it, GET reads it.
pub const POLICY_PATH: &str = "/api/capacity/policy";

/// The owner's liveness supervision (`supervision`): turn it on or off, or ask for one pass now.
pub const SUPERVISION_PATH: &str = "/api/supervision";

/// The request `/api/work/<request>/coordinate` names (one segment, percent-decoded).
pub(super) fn coordinate_work_path(path: &str) -> Option<String> {
    let raw = path.strip_prefix("/api/work/")?.strip_suffix("/coordinate")?;
    let id = percent_decode(raw)?;
    (!raw.contains('/') && !id.is_empty()).then_some(id)
}

/// The Work `/api/work/<request>/coordinator` names (one segment, percent-decoded).
pub(super) fn coordinator_work(path: &str) -> Option<String> {
    let raw = path.strip_prefix("/api/work/")?.strip_suffix("/coordinator")?;
    let id = percent_decode(raw)?;
    (!raw.contains('/') && !id.is_empty()).then_some(id)
}

pub(super) fn control_path(path: &str) -> bool {
    path == DRAIN_PATH
        || path == POLICY_PATH
        || coordinator_work(path).is_some()
        || coordinate_work_path(path).is_some()
        || path == SUPERVISION_PATH
        || (path.starts_with("/api/work/") && path.ends_with("/stop"))
        || (path.starts_with("/api/runs/") && path.ends_with("/stop"))
        || consent_run(path).is_some()
}

/// The run `/api/runs/<run>/consent` names (one segment, percent-decoded).
pub(super) fn consent_run(path: &str) -> Option<String> {
    let raw = path.strip_prefix("/api/runs/")?.strip_suffix("/consent")?;
    let id = percent_decode(raw)?;
    (!raw.contains('/') && !id.is_empty()).then_some(id)
}

/// `GET /api/runs/<run>/consent`: the consent in force and what became of every question.
pub(super) async fn answer_consent_read(run: String, shared: &Shared) -> Written {
    let Some(writer) = shared.writer() else {
        return refuse(503, "the native consent reader could not open the Brain writer");
    };
    let root = shared.mirror.brain().to_path_buf();
    let runs = shared.context.snapshots.runs().clone();
    let result = tokio::task::spawn_blocking(move || {
        let (_, observed) = runs.observed();
        let held = crate::run_consent::Held::of(observed.get(&run));
        crate::run_consent::get(&writer, &root, &run, &held)
    })
    .await;
    consent_answer(result)
}

/// What an owner write's task gives back: recorded, refused with a status, or failed.
type OwnerWritten = Result<Result<Result<Value, (u16, Value)>, String>, tokio::task::JoinError>;

/// An owner write's answer: what was recorded (200), why nothing was (its status), or a failure.
fn owner_write_answer(
    result: OwnerWritten,
    what: &str,
) -> Written {
    match result {
        Ok(Ok(Ok(body))) => answers::send_json(200, &body.to_string(), false, true),
        Ok(Ok(Err((status, body)))) => answers::send_json(status, &body.to_string(), false, true),
        Ok(Err(error)) => {
            say(&format!("native {what} failed: {error}"));
            refuse(503, &error)
        }
        Err(error) => {
            say(&format!("native {what} task panicked: {error}"));
            refuse(500, &format!("the native {what} task failed"))
        }
    }
}

/// `GET /api/capacity/policy`: the owner's capacity policy in force.
pub(super) async fn answer_policy_read(shared: &Shared) -> Written {
    let Some(writer) = shared.writer() else {
        return refuse(503, "the native capacity policy reader could not open the Brain writer");
    };
    let result =
        tokio::task::spawn_blocking(move || crate::mars::capacity_policy::owner_read(&writer)).await;
    match result {
        Ok(Ok(body)) => answers::send_json(200, &body.to_string(), false, true),
        Ok(Err(error)) => refuse(503, &error),
        Err(error) => {
            say(&format!("native capacity policy read panicked: {error}"));
            refuse(500, "the native capacity policy read failed")
        }
    }
}

fn consent_answer(result: Result<Result<String, crate::run_consent::Refused>, tokio::task::JoinError>) -> Written {
    match result {
        Ok(Ok(body)) => answers::send_json(200, &body, false, true),
        Ok(Err((status, error))) => answers::send_json(
            status,
            &crate::run_consent::refusal_body(status, &error),
            false,
            true,
        ),
        Err(error) => {
            say(&format!("native consent task panicked: {error}"));
            refuse(500, "the native consent task failed")
        }
    }
}

pub(super) async fn answer_control(
    client: &mut TcpStream,
    head: &Head,
    path: &str,
    buffer: &mut Vec<u8>,
    still_unread: &mut bool,
    shared: &Shared,
) -> Written {
    let length = head.content_length_if_framed();
    if length > BODY_MOST {
        return refuse(400, "a native stop body is one small JSON object");
    }
    let length = length as usize;
    if head.get(crate::front::checks::GRANT_HEADER).is_some() {
        return refuse(403, "a worker grant cannot stop owner work");
    }
    if head.get(crate::front::checks::CLIENT_HEADER) != Some("1") {
        return refuse(403, "missing X-Mentis-Client");
    }
    if length > 0 {
        let content_type = head
            .get("Content-Type")
            .unwrap_or("")
            .split(';')
            .next()
            .unwrap_or("")
            .trim();
        if !content_type.eq_ignore_ascii_case("application/json") {
            return refuse(415, "a JSON route takes Content-Type: application/json");
        }
    }
    if length > 0 && !read_body(client, buffer, length).await {
        return refuse(400, "the native stop request ended before its body");
    }
    let body: Vec<u8> = buffer.drain(..length).collect();
    *still_unread = false;
    let body = if body.is_empty() {
        Value::Object(Map::new())
    } else {
        match serde_json::from_slice::<Value>(&body) {
            Ok(Value::Object(fields)) => Value::Object(fields),
            _ => return refuse(400, "a native stop body is a JSON object"),
        }
    };
    let Some(writer) = shared.writer() else {
        return refuse(503, "the native stop owner could not open the Brain writer");
    };
    if path == DRAIN_PATH {
        return answer_drain(&body, writer, shared).await;
    }
    if let Some(named) = head.get("X-Mentis-Brain") {
        match brain_key(&writer, shared.mirror.brain()) {
            Ok(expected) if named == expected => {}
            Ok(_) => {
                return refuse(
                    409,
                    "Nothing was recorded: this page was opened on another Brain than the one this server serves now. Reload the page to see this Brain's own requests; what you typed is still on the page.",
                );
            }
            Err(_) => {
                return refuse(
                    409,
                    "Nothing was recorded: the server could not confirm which Brain it serves. Try again in a moment.",
                );
            }
        }
    }
    if path == POLICY_PATH {
        let at = epoch();
        let id = fresh("opr");
        let result = tokio::task::spawn_blocking(move || {
            crate::mars::capacity_policy::owner_set(&writer, &body, at, id)
        })
        .await;
        return owner_write_answer(result, "capacity policy");
    }
    if let Some(work) = coordinator_work(path) {
        let root = shared.mirror.brain().to_path_buf();
        let at = epoch();
        let result = tokio::task::spawn_blocking(move || {
            crate::coordination::owner_transfer(&writer, &root, work, &body, at, Box::new(fresh))
        })
        .await;
        return owner_write_answer(result, "coordinator transfer");
    }
    if path == SUPERVISION_PATH {
        let at = epoch();
        let id = fresh("opr");
        let set_writer = writer.clone();
        let result = tokio::task::spawn_blocking(move || {
            crate::supervision::owner_set(&set_writer, &body, at, id)
        })
        .await;
        let answer = owner_write_answer(result, "supervision");
        supervise_once(shared, writer).await;
        return answer;
    }
    if let Some(request) = coordinate_work_path(path) {
        let root = shared.mirror.brain().to_path_buf();
        let at = epoch();
        let result = tokio::task::spawn_blocking(move || {
            crate::dependency::owner_coordinate(&writer, &root, request, &body, at, Box::new(fresh))
        })
        .await;
        return match result {
            Ok(Ok(Ok(done))) => {
                for run in &done.cancel {
                    if shared.native_control.cancel_run(run).is_none() {
                        say(&format!("the held run {run} is not one this server holds"));
                    }
                }
                if let Some(writer) = shared.writer() {
                    for (request, because) in done.dispatch {
                        hand_off(
                            shared,
                            writer.clone(),
                            request,
                            CallerSaid {
                                because: Some(because),
                                work: None,
                                question: None,
                                deadline_s: None,
                            },
                        );
                    }
                }
                answers::send_json(200, &done.body.to_string(), false, true)
            }
            Ok(Ok(Err((status, refusal)))) => {
                answers::send_json(status, &refusal.to_string(), false, true)
            }
            Ok(Err(error)) => refuse(500, &error),
            Err(error) => {
                say(&format!("native coordinate task panicked: {error}"));
                refuse(500, "the native coordinate task failed")
            }
        };
    }
    if let Some(run) = consent_run(path) {
        let root = shared.mirror.brain().to_path_buf();
        let runs = shared.context.snapshots.runs().clone();
        let at = epoch();
        let result = tokio::task::spawn_blocking(move || {
            let (_, observed) = runs.observed();
        let held = crate::run_consent::Held::of(observed.get(&run));
            crate::run_consent::post(&writer, &root, &run, &held, &body, &mut || fresh("opr"), at)
        })
        .await;
        return consent_answer(result);
    }
    let Some(raw) = path.strip_suffix("/stop") else {
        return refuse(404, "no native stop route");
    };
    let (kind, raw) = if let Some(raw) = raw.strip_prefix("/api/work/") {
        ("work", raw)
    } else if let Some(raw) = raw.strip_prefix("/api/runs/") {
        ("run", raw)
    } else {
        return refuse(404, "no native stop route");
    };
    let Some(id) = percent_decode(raw) else {
        return refuse(400, "the native stop path has invalid percent encoding");
    };
    if id.is_empty() || id.contains('/') {
        return refuse(400, "the native stop path needs one record id");
    }
    let because = body
        .get(if kind == "work" { "because" } else { "why" })
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let control = shared.native_control.clone();
    let root = shared.mirror.brain().to_path_buf();
    let (changed_writer, changed_root) = (writer.clone(), root.clone());
    let resume_writer = writer.clone();
    let result = tokio::task::spawn_blocking(move || {
        if kind == "work" {
            crate::mars::stop::NativeOwnerStop {
                writer,
                control,
                root,
                request: id,
                at: epoch(),
                because,
                new_id: Box::new(fresh),
            }
            .commit()
            .map(|stopped| {
                // What waited on the stopped work, or on any work under it, is asked once
                // whether it resumes: no run of it may end to ask (`resumption::after_change`).
                let resumed = release_changed(
                    &changed_writer,
                    &changed_root,
                    &stopped.held,
                    crate::resumption::Change::OwnerStopped,
                );
                let held = stopped.held.clone();
                (json!({
                    "ok": true,
                    "request": stopped.request,
                    "parked": stopped.parked,
                    "requests_held": stopped.requests_held,
                    "runs": stopped.runs.iter().map(|run| json!({
                        "run": run.run, "request": run.request, "asked": run.asked
                    })).collect::<Vec<_>>(),
                    "evidence_error": stopped.evidence_error,
                    "note": "stopped: nothing under this request starts, resumes or is delegated until the owner records a new request continuing it."
                }), resumed, held)
            })
        } else {
            crate::mars::stop::NativeRunStop {
                writer,
                control,
                root,
                run: id,
                at: epoch(),
                because,
                id: fresh("opr"),
            }
            .commit()
            .map(|stopped| {
                (json!({
                    "run": stopped.run,
                    "asked": stopped.asked,
                    "state": if stopped.asked { "stopping" } else { "not-held-here" },
                    "asked_act": stopped.asked_act,
                    "evidence_error": stopped.evidence_error,
                    "note": "the session is asked to stop; the work it was doing is not marked done"
                }), Vec::new(), Vec::new())
            })
        }
    })
    .await;
    match result {
        Ok(Ok((value, resumed, held))) => {
            // Jobs of the stopped work stop with it (`jobs.rs`).
            super::jobs::stop_requests(shared, &held);
            dispatch_resumed(
                &resume_writer,
                &ReleaseLaunch::from_shared(shared),
                resumed,
                "owner stopped what it waited on",
            );
            answers::send_json(200, &value.to_string(), false, true)
        }
        Ok(Err(error)) if error.ends_with(" is not a recorded run") => bad_request(400, &error),
        Ok(Err(error)) => refuse(400, &error),
        Err(error) => {
            say(&format!("native stop task panicked: {error}"));
            refuse(500, "the native stop task failed")
        }
    }
}

async fn answer_drain(
    body: &Value,
    writer: mentis_record::write::Writer,
    shared: &Shared,
) -> Written {
    let Some(fields) = body.as_object() else {
        return refuse(400, "a native drain body is a JSON object");
    };
    let Some(on) = fields.get("on").and_then(Value::as_bool) else {
        return refuse(
            400,
            "say {\"on\": true, \"reason\": \"...\"} to drain, or {\"on\": false} to take work again",
        );
    };
    let reason = fields.get("reason").and_then(Value::as_str).unwrap_or("");
    if on && reason.trim().is_empty() {
        return refuse(400, "say why the server is draining (`reason`)");
    }
    let seconds = match fields.get("seconds") {
        None | Some(Value::Null) => None,
        Some(Value::Number(number)) => match number.as_f64() {
            Some(seconds) if seconds.is_finite() && seconds > 0.0 => {
                Some(Duration::from_secs_f64(seconds))
            }
            _ => {
                return refuse(
                    400,
                    "`seconds` is a positive number, at most 120 (600 with `stopping`)",
                );
            }
        },
        _ => {
            return refuse(
                400,
                "`seconds` is a positive number, at most 120 (600 with `stopping`)",
            );
        }
    };
    let stopping = match fields.get("stopping") {
        None => false,
        Some(Value::Bool(value)) => *value,
        _ => {
            return refuse(
                400,
                "`stopping` is true or false, and only with `\"on\": true`",
            );
        }
    };
    if stopping && !on {
        return refuse(
            400,
            "`stopping` is true or false, and only with `\"on\": true`",
        );
    }
    let named = match fields.get("drain") {
        None | Some(Value::Null) => None,
        Some(Value::String(value)) if !value.is_empty() => Some(value.clone()),
        _ => return refuse(400, "`drain` is the id a drain's own answer gave"),
    };
    let force = match fields.get("force") {
        None => false,
        Some(Value::Bool(value)) => *value,
        _ => {
            return refuse(
                400,
                "`force` is true or false, and only with `\"on\": false`",
            );
        }
    };
    if force && on {
        return refuse(
            400,
            "`force` is true or false, and only with `\"on\": false`",
        );
    }
    let reply = shared.native_drain.request(crate::mars::drain::Request {
        on,
        by: "the owner".into(),
        reason: reason.trim().into(),
        seconds,
        stopping,
        drain: named,
        force,
    });
    let mut released = None;
    if reply.expired.is_some() || reply.cleared.is_some() {
        match release_held(
            shared,
            writer,
            if reply.cleared.is_some() {
                "was cleared"
            } else {
                "passed its bound"
            },
        )
        .await
        {
            Ok(result) => {
                released = Some(json!({
                    "started": result.released.len(),
                    "not_started": result.not_released.len(),
                }));
                for error in result.errors {
                    say(&format!("native held-dispatch release: {error}"));
                }
            }
            Err(error) => say(&format!("native held-dispatch release failed: {error}")),
        }
    }
    let mut answer = Map::new();
    answer.insert("ok".into(), Value::Bool(reply.ok));
    answer.insert(
        "draining".into(),
        reply
            .state
            .draining
            .as_ref()
            .map(public_drain)
            .unwrap_or(Value::Null),
    );
    answer.insert("held".into(), json!(reply.state.admitted));
    answer.insert("at".into(), json!(epoch()));
    answer.insert("bound_s".into(), json!(crate::mars::drain::BOUND.as_secs()));
    answer.insert(
        "stopping_bound_s".into(),
        json!(crate::mars::drain::STOPPING_BOUND.as_secs()),
    );
    if let Some(drain) = reply.drain {
        answer.insert("drain".into(), Value::String(drain));
    }
    if let Some(refused) = reply.refused {
        answer.insert("refused".into(), Value::String(refused));
    }
    if !on {
        answer.insert("cleared".into(), Value::Bool(reply.cleared.is_some()));
        answer.insert(
            "was".into(),
            reply
                .cleared
                .as_ref()
                .map(public_drain)
                .unwrap_or(Value::Null),
        );
        answer.insert(
            "released".into(),
            released.unwrap_or_else(|| json!({"started": 0, "not_started": 0})),
        );
    }
    answers::send_json(200, &Value::Object(answer).to_string(), false, true)
}

pub(super) fn public_drain(drain: &crate::mars::drain::DrainSnapshot) -> Value {
    json!({
        "since": drain.since,
        "by": drain.by,
        "reason": drain.reason,
        "phase": match drain.phase {
            crate::mars::drain::Phase::Draining => "draining",
            crate::mars::drain::Phase::Stopping => "stopping",
        },
        "expires_at": drain.expires_at,
        "lasts_s": drain.lasts.as_secs_f64(),
        "extended": drain.extended,
        "refused": drain.held_starts,
        "refused_starts": [],
        "holds": true,
        "children_admitted": drain.children_admitted,
    })
}

pub(super) async fn release_held(
    shared: &Shared,
    writer: mentis_record::write::Writer,
    why: &'static str,
) -> Result<crate::mars::holds::ReleasePass, String> {
    release_held_with(writer, ReleaseLaunch::from_shared(shared), why).await
}

async fn release_held_with(
    writer: mentis_record::write::Writer,
    launch: ReleaseLaunch,
    why: &'static str,
) -> Result<crate::mars::holds::ReleasePass, String> {
    let root = launch.root.clone();
    let process = launch.process.clone();
    let release_writer = writer.clone();
    let pass = fresh("opr");
    let (result, claims) = tokio::task::spawn_blocking(move || {
        let mut claims = Vec::new();
        let mut new_id = |prefix: &str| fresh(prefix);
        let result = crate::mars::holds::run_pass(
            &release_writer,
            &root,
            epoch(),
            &pass,
            &process,
            why,
            &mut new_id,
            &mut |claim| {
                claims.push(claim);
                Ok(())
            },
        )?;
        Ok::<_, String>((result, claims))
    })
    .await
    .map_err(|error| format!("held-dispatch release task failed: {error}"))??;
    for claimed in claims {
        let resumed_from = claimed
            .dispatch
            .get("resumed_from")
            .and_then(mentis_record::pyjson::Py::as_str)
            .filter(|id| !id.is_empty())
            .map(str::to_owned);
        let said = claimed.said();
        spawn(
            writer.clone(),
            claimed.expectation,
            launch.clone(),
            Vec::new(),
            resumed_from,
            said,
            format!("release {}", claimed.appended.id),
        );
    }
    Ok(result)
}

pub(super) async fn answer(
    client: &mut TcpStream,
    head: &Head,
    buffer: &mut Vec<u8>,
    still_unread: &mut bool,
    shared: &Shared,
) -> Written {
    let length = head.content_length_if_framed();
    if length == 0 || length > HANDOFF_MOST || head.has_value("Transfer-Encoding") {
        return refuse(400, "a native dispatch hand-off is one bounded JSON body");
    }
    let length = length as usize;
    if !read_body(client, buffer, length).await {
        return refuse(400, "the native dispatch hand-off ended before its body");
    }
    let body: Vec<u8> = buffer.drain(..length).collect();
    *still_unread = false;
    let request = serde_json::from_slice::<Value>(&body).ok();
    let expectation = request
        .as_ref()
        .and_then(|value| value.get("expectation"))
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .map(str::to_owned);
    let Some(expectation) = expectation else {
        return refuse(
            400,
            "a native dispatch hand-off names its durable expectation",
        );
    };
    let resumed_from = match request.as_ref().and_then(|value| value.get("resumed_from")) {
        None | Some(Value::Null) => None,
        Some(Value::String(value)) if !value.is_empty() => Some(value.clone()),
        _ => return refuse(400, "resumed_from is absent or a durable act id"),
    };
    let text = |name: &str| match request.as_ref().and_then(|value| value.get(name)) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(value)) => Ok(Some(value.clone())),
        Some(_) => Err(()),
    };
    let (Ok(because), Ok(work), Ok(question)) = (text("because"), text("work"), text("question"))
    else {
        return refuse(400, "because, work and question are each absent or text");
    };
    // `deadline_s` as the caller's `dispatch_soon` was given it; only a positive number becomes
    // the run's `hard_s`.
    let deadline_s = match request.as_ref().and_then(|value| value.get("deadline_s")) {
        None | Some(Value::Null) => None,
        Some(value) => match mentis_record::pyjson::loads(&value.to_string()) {
            Some(said) => Some(said),
            None => return refuse(400, "deadline_s is absent or a JSON value"),
        },
    };
    let said = CallerSaid {
        because,
        work,
        question,
        deadline_s,
    };
    let Some(writer) = shared.writer() else {
        return refuse(503, "the native dispatcher could not open the Brain writer");
    };

    // While draining, necessary child work still starts: the hand-over names no parent, so the
    // record says which requests would make it one.
    let child_of = if shared.native_drain.read().0.draining.is_some() {
        let (reading, asked) = (writer.clone(), expectation.clone());
        tokio::task::spawn_blocking(move || {
            crate::mars::drain::handed_over_children(&reading, &asked)
        })
        .await
        .unwrap_or_default()
    } else {
        Vec::new()
    };
    let logged = expectation.clone();
    spawn(
        writer,
        expectation,
        ReleaseLaunch::from_shared(shared),
        child_of,
        resumed_from,
        said,
        logged,
    );
    answers::send_json(202, &json!({"accepted": true}).to_string(), false, true)
}

/// Native boot owns the one bounded recovery pass before it begins serving requests.
pub(super) fn recover_startup(shared: &std::sync::Arc<Shared>) {
    // When this process began, for the liveness pass's "abandoned": taken BEFORE the release,
    // recovery and reconciliation below start anything, so a run they start (which registers as
    // held only once its MARS session opens) is never read as one an earlier process left.
    let process_started = *PROCESS_STARTED.get_or_init(epoch);
    let Some(writer) = shared.writer() else {
        say("native startup recovery could not open the Brain writer");
        return;
    };
    let now = epoch();
    match crate::mars::permissions::retire_unconsumable(&writer, now) {
        Ok(retired) if !retired.is_empty() => say(&format!(
            "native startup retired {} abandoned permission question(s)",
            retired.len()
        )),
        Ok(_) => {}
        Err(error) => say(&format!(
            "native startup permission recovery failed: {error}"
        )),
    }

    let release_pass = fresh("opr");
    let root = shared.mirror.brain().to_path_buf();
    let process = shared.native_process.clone();
    let shared_for_release = shared.clone();
    let release_writer = writer.clone();
    let mut release_id = |prefix: &str| fresh(prefix);
    let mut release = move |claimed: crate::mars::holds::Claimed| {
        let resumed_from = claimed
            .dispatch
            .get("resumed_from")
            .and_then(mentis_record::pyjson::Py::as_str)
            .filter(|id| !id.is_empty())
            .map(str::to_owned);
        let said = claimed.said();
        spawn_from_shared(
            &shared_for_release,
            release_writer.clone(),
            claimed.expectation,
            Vec::new(),
            resumed_from,
            said,
            format!("release {}", claimed.appended.id),
        );
        Ok(())
    };
    match crate::mars::holds::run_pass(
        &writer,
        &root,
        now,
        &release_pass,
        &process,
        "server started",
        &mut release_id,
        &mut release,
    ) {
        Ok(result)
            if !result.released.is_empty()
                || !result.not_released.is_empty()
                || !result.errors.is_empty() =>
        {
            say(&format!(
                "native startup held-dispatch release: {} started, {} closed, {} error(s)",
                result.released.len(),
                result.not_released.len(),
                result.errors.len()
            ));
            for error in result.errors {
                say(&format!("native startup held-dispatch release: {error}"));
            }
        }
        Ok(_) => {}
        Err(error) => say(&format!(
            "native startup held-dispatch release failed: {error}"
        )),
    }

    let pass = fresh("opr");
    if pass.is_empty() {
        say("native startup delegation recovery could not make a pass identity");
        return;
    }
    let mut new_id = |prefix: &str| fresh(prefix);
    let shared_for_start = shared.clone();
    let recovery_writer = writer.clone();
    let mut start = move |prepared: crate::mars::recovery::PreparedRecovery| {
        let expectation = prepared.start.expectation.clone();
        let child_of = prepared.claim.dispatch.parent.clone().into_iter().collect();
        // The words the door would have started the delegation with (`_start_of`).
        let said = CallerSaid {
            because: Some(prepared.start.because.clone()),
            work: Some(prepared.start.work.clone()),
            question: None,
            deadline_s: None,
        };
        spawn_from_shared(
            &shared_for_start,
            recovery_writer.clone(),
            expectation,
            child_of,
            None,
            said,
            format!("recovery {}", prepared.claim.appended.id),
        );
        Ok(())
    };
    match crate::mars::recovery::run_pass(&writer, &root, now, &pass, &mut new_id, &mut start) {
        Ok(result) => {
            if !result.recovered.is_empty()
                || !result.not_recovered.is_empty()
                || !result.errors.is_empty()
            {
                say(&format!(
                    "native startup delegation recovery: {} started, {} closed, {} error(s)",
                    result.recovered.len(),
                    result.not_recovered.len(),
                    result.errors.len()
                ));
            }
            for error in result.errors {
                say(&format!("native startup delegation recovery: {error}"));
            }
        }
        Err(error) => say(&format!(
            "native startup delegation recovery failed: {error}"
        )),
    }
    let launch = ReleaseLaunch::from_shared(shared);
    match crate::mars::completion::reconcile_pending(&writer) {
        Ok(result) => {
            if !result.met.is_empty() || !result.updated.is_empty() {
                say(&format!(
                    "native startup completion reconciliation: {} met, {} updated",
                    result.met.len(),
                    result.updated.len()
                ));
            }
            let resumed = release_changed(
                &writer,
                &launch.root,
                &result.met_requests,
                crate::resumption::Change::ClaimReconciled,
            );
            dispatch_resumed(&writer, &launch, resumed, "claim reconciled");
        }
        Err(error) => say(&error),
    }
    let completion_writer = writer.clone();
    let runtime = tokio::runtime::Handle::current();
    std::thread::spawn(move || {
        // Work a reconciled claim resumes is dispatched on the server's runtime.
        let _entered = runtime.enter();
        let mut position = completion_writer.commit_position();
        loop {
            let _ = completion_writer
                .wait_for_commit_after(position, std::time::Duration::from_secs(30));
            match crate::mars::completion::reconcile_pending(&completion_writer) {
                Ok(result) => {
                    if !result.met.is_empty() || !result.updated.is_empty() {
                        say(&format!(
                            "native completion reconciliation: {} met, {} updated",
                            result.met.len(),
                            result.updated.len()
                        ));
                    }
                    let resumed = release_changed(
                        &completion_writer,
                        &launch.root,
                        &result.met_requests,
                        crate::resumption::Change::ClaimReconciled,
                    );
                    dispatch_resumed(&completion_writer, &launch, resumed, "claim reconciled");
                }
                Err(error) => say(&error),
            }
            position = completion_writer.commit_position();
        }
    });
    // THE LIVENESS PASS (`supervision`): once now, after held starts were released and
    // delegations recovered, then once every `PASS_EVERY_S` on this one thread, which ends with
    // the process. Bounds: `docs/background-work.md`.
    let supervised = shared.clone();
    let runtime = tokio::runtime::Handle::current();
    std::thread::spawn(move || {
        let _entered = runtime.enter();
        loop {
            supervise(&supervised, process_started);
            std::thread::sleep(std::time::Duration::from_secs_f64(
                crate::supervision::PASS_EVERY_S,
            ));
        }
    });
}

/// When this process began serving, for the liveness pass's "abandoned" (a run started before it).
static PROCESS_STARTED: std::sync::OnceLock<f64> = std::sync::OnceLock::new();

/// One liveness pass, and what it asks started. Blocking.
fn supervise(shared: &Shared, process_started: f64) {
    let Some(writer) = shared.writer() else {
        return say("the liveness pass could not open the Brain writer");
    };
    let started = *PROCESS_STARTED.get_or_init(|| process_started);
    supervise_with(writer, ReleaseLaunch::from_shared(shared), held_runs(shared), started);
}

fn held_runs(shared: &Shared) -> Vec<crate::supervision::HeldRun> {
    let (_, observed) = shared.mars.runs().observed();
    shared.native_control.active().into_iter().filter_map(|(run, _)| {
        let row = observed.get(&run)?;
        let event_at = serde_json::from_str::<serde_json::Value>(row.last_event.text()).ok()
            .and_then(|event| event.get("at").and_then(serde_json::Value::as_f64));
        Some(crate::supervision::HeldRun {
            start: run,
            last_event_at: event_at.unwrap_or(row.opened_at),
        })
    }).collect()
}

fn supervise_with(
    writer: mentis_record::write::Writer,
    launch: ReleaseLaunch,
    held: Vec<crate::supervision::HeldRun>,
    started: f64,
) {
    match crate::supervision::pass(&writer, &launch.root, epoch(), started, &held, &fresh) {
        Ok(done) => {
            if done.acted > 0 {
                say(&format!(
                    "liveness pass: read {}, {} act(s), {} continued, {} question(s) to agents",
                    done.read,
                    done.acted,
                    done.relaunch.len(),
                    done.dispatch.len()
                ));
            }
            for (request, resumed_from, because) in done.relaunch {
                spawn(
                    writer.clone(),
                    request.clone(),
                    launch.clone(),
                    Vec::new(),
                    resumed_from,
                    CallerSaid {
                        because: Some(because.clone()),
                        work: None,
                        question: None,
                        deadline_s: None,
                    },
                    format!("{request} ({because})"),
                );
            }
            for run in done.cancel {
                if launch.control.cancel_run(&run).is_none() {
                    say(&format!("the stale run {run} is not one this server holds"));
                }
            }
            dispatch_asked(&writer, &launch, done.dispatch);
        }
        Err(error) => say(&error),
    }
}

/// The owner's "one pass now" (`POST /api/supervision`), with every bound of a pass.
async fn supervise_once(shared: &Shared, writer: mentis_record::write::Writer) {
    let launch = ReleaseLaunch::from_shared(shared);
    let held = held_runs(shared);
    let started = *PROCESS_STARTED.get_or_init(epoch);
    let _ = tokio::task::spawn_blocking(move || supervise_with(writer, launch, held, started)).await;
}

/// Start each request put to an agent (a question to a coordinator).
fn dispatch_asked(
    writer: &mentis_record::write::Writer,
    launch: &ReleaseLaunch,
    asked: Vec<(String, String)>,
) {
    for (request, because) in asked {
        spawn(
            writer.clone(),
            request.clone(),
            launch.clone(),
            Vec::new(),
            None,
            CallerSaid {
                because: Some(because.clone()),
                work: None,
                question: None,
                deadline_s: None,
            },
            format!("{request} ({because})"),
        );
    }
}

/// A DEPENDENCY CHANGED WITHOUT A RUN ENDING (a claim reconciled to met, the owner's stop): what
/// waited on each changed request is asked, once, whether it resumes (`resumption::after_change`).
/// Called by the writer of that change, never on a timer; blocking.
fn release_changed(
    writer: &mentis_record::write::Writer,
    root: &std::path::Path,
    changed: &[String],
    change: crate::resumption::Change,
) -> Vec<(String, String)> {
    let mut resumed = Vec::new();
    for request in changed {
        match crate::resumption::after_change(writer, root, request, change, &mut epoch, &mut |p| {
            fresh(p)
        }) {
            Ok(after) => {
                for (work, why) in &after.unread {
                    say(&format!(
                        "native resumption of {work} after {request} changed was not read: {why}"
                    ));
                }
                if let Some((work, act, why)) = &after.raised {
                    say(&format!(
                        "the resumption {act} of {work} after {request} changed is not \
                         dispatched: its words may not be carried ({why})"
                    ));
                }
                resumed.extend(after.resumed);
            }
            Err(error) => say(&format!(
                "native resumption after {request} changed failed: {error}"
            )),
        }
    }
    resumed
}

/// Dispatch each resumed work again, to whoever carries it now, with its `work-resumed` act.
fn dispatch_resumed(
    writer: &mentis_record::write::Writer,
    launch: &ReleaseLaunch,
    resumed: Vec<(String, String)>,
    why: &str,
) {
    for (work, act) in resumed {
        let logged = format!("resume {work} ({act}, {why})");
        spawn(
            writer.clone(),
            work,
            launch.clone(),
            Vec::new(),
            Some(act),
            CallerSaid::default(),
            logged,
        );
    }
}

fn spawn_from_shared(
    shared: &std::sync::Arc<Shared>,
    writer: mentis_record::write::Writer,
    expectation: String,
    child_of: Vec<String>,
    resumed_from: Option<String>,
    said: CallerSaid,
    logged: String,
) {
    spawn(
        writer,
        expectation,
        ReleaseLaunch::from_shared(shared),
        child_of,
        resumed_from,
        said,
        logged,
    );
}

/// Start the native run of one request the front has just made durable (a post asking an agent),
/// as `/private/dispatch` starts one handed to it.
pub(super) fn hand_off(
    shared: &Shared,
    writer: mentis_record::write::Writer,
    expectation: String,
    said: CallerSaid,
) {
    let logged = expectation.clone();
    spawn(
        writer,
        expectation,
        ReleaseLaunch::from_shared(shared),
        Vec::new(),
        None,
        said,
        logged,
    );
}

/// Start what an agent's write asked for once it is durable: work a follow-up resumed (with its
/// `work-resumed` hand-off), or the child a delegation made (child work of the run that made it),
/// as `/private/dispatch` starts one handed to it.
pub(super) fn hand_off_asked(
    shared: &Shared,
    writer: mentis_record::write::Writer,
    asked: crate::turns::Dispatch,
) {
    let logged = match (&asked.resumed_from, &asked.child_of) {
        (Some(act), _) => format!("resume {} ({act})", asked.expectation),
        (None, Some(parent)) => format!("delegated {} under {parent}", asked.expectation),
        (None, None) => asked.expectation.clone(),
    };
    spawn(
        writer,
        asked.expectation,
        ReleaseLaunch::from_shared(shared),
        asked.child_of.into_iter().collect(),
        asked.resumed_from,
        asked.said,
        logged,
    );
}

/// Hands on resumed work after the request that caused it has been answered (a job's report,
/// `jobs.rs`), as [`hand_off_asked`] does.
#[derive(Clone)]
pub(super) struct Resumer(ReleaseLaunch);

impl Resumer {
    pub(super) fn of(shared: &Shared) -> Resumer {
        Resumer(ReleaseLaunch::from_shared(shared))
    }

    pub(super) fn hand_off(&self, writer: mentis_record::write::Writer, asked: crate::turns::Dispatch) {
        let logged = match &asked.resumed_from {
            Some(act) => format!("resume {} ({act})", asked.expectation),
            None => asked.expectation.clone(),
        };
        spawn(
            writer,
            asked.expectation,
            self.0.clone(),
            asked.child_of.into_iter().collect(),
            asked.resumed_from,
            asked.said,
            logged,
        );
    }
}

/// The requests this process is dispatching now: handed on and not yet finished
/// (`fluid.commands.dispatching_now`, what Trash's check reads as R6). One entry per hand-off.
static DISPATCHING: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

/// One hand-off held in [`DISPATCHING`] until it is dropped.
struct Handed(String);

impl Handed {
    fn on(expectation: &str) -> Handed {
        DISPATCHING
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(expectation.to_owned());
        Handed(expectation.to_owned())
    }
}

impl Drop for Handed {
    fn drop(&mut self) {
        let mut held = DISPATCHING
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(at) = held.iter().position(|e| *e == self.0) {
            held.swap_remove(at);
        }
    }
}

/// The requests this process is dispatching now.
pub(crate) fn dispatching_now() -> std::collections::HashSet<String> {
    DISPATCHING
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .iter()
        .cloned()
        .collect()
}

#[allow(clippy::too_many_arguments)]
fn spawn(
    writer: mentis_record::write::Writer,
    expectation: String,
    launch: ReleaseLaunch,
    child_of: Vec<String>,
    resumed_from: Option<String>,
    said: CallerSaid,
    logged: String,
) {
    let triggered_at = epoch();
    let handed = Handed::on(&expectation);
    tokio::spawn(async move {
        let result = perform(
            writer,
            expectation,
            launch,
            child_of,
            resumed_from,
            said,
            triggered_at,
        )
        .await;
        drop(handed);
        if let Err(error) = result {
            say(&format!("native dispatch {logged} refused: {error}"));
        }
    });
}

/// One native dispatch to its end, and then the question every run's end asks of the record:
/// does work that was waiting on it resume (`dispatch._dispatch_to_its_end`)? Asked however the
/// run ended -- a result, a failure, a refusal before anything started -- because each of those
/// ends the wait on this work and none says it was adequate. Not asked of a start held for a
/// deployment: nothing ran, and its start is still owed.
async fn perform(
    writer: mentis_record::write::Writer,
    expectation: String,
    launch: ReleaseLaunch,
    child_of: Vec<String>,
    resumed_from: Option<String>,
    said: CallerSaid,
    triggered_at: f64,
) -> Result<(), String> {
    let mut ended = run_once(
        writer.clone(),
        expectation.clone(),
        launch.clone(),
        child_of.clone(),
        resumed_from.clone(),
        said.clone(),
        triggered_at,
        None,
    )
    .await;
    if let Ok(Ran::Replacement(node)) = &ended {
        ended = run_once(
            writer.clone(),
            expectation.clone(),
            launch.clone(),
            child_of,
            resumed_from.clone(),
            said,
            triggered_at,
            Some(node),
        )
        .await;
    }
    if let Err(error) = &ended {
        if let Some(act) = resumed_from {
            record_unstarted(&writer, &launch.root, &expectation, act, error).await;
        } else {
            record_unstarted_dispatch(&writer, &launch.root, &expectation, error, triggered_at)
                .await;
        }
    }
    match &ended {
        // Halted for a narrowed consent: its work has not ended, so nothing waiting on it
        // resumes and no claim it holds is reconciled; it may run again at once.
        Ok(Ran::Held) | Ok(Ran::Ended(Restart::Held, _)) => {}
        Ok(Ran::Ended(Restart::Again { request }, _)) => spawn(
            writer,
            request.clone(),
            launch,
            Vec::new(),
            None,
            CallerSaid::default(),
            format!("restart {request} under the consent now in force"),
        ),
        Ok(Ran::Ended(Restart::Ordinary, started)) => {
            resume_waiting(writer.clone(), launch.clone(), expectation.clone()).await;
            coordinate_after(writer.clone(), launch.clone(), expectation.clone()).await;
            learn(writer, launch, expectation.clone(), started.clone()).await;
        }
        Ok(Ran::Replacement(_)) => unreachable!("the one replacement cannot request another"),
        Err(_) => {
            resume_waiting(writer.clone(), launch.clone(), expectation.clone()).await;
            coordinate_after(writer.clone(), launch.clone(), expectation.clone()).await;
            learn(writer, launch, expectation.clone(), None).await;
        }
    }
    ended.map(|_| ())
}

/// An accepted fresh hand-off never disappears between its request and `execution-started`.
/// The writer transaction does nothing when the production path already recorded a start or its
/// own before-start failure for THIS attempt (taken at `attempt_began`); an earlier attempt's
/// does not answer for it.
async fn record_unstarted_dispatch(
    writer: &mentis_record::write::Writer,
    root: &std::path::Path,
    expectation: &str,
    error: &str,
    attempt_began: f64,
) {
    let (writer, root) = (writer.clone(), root.to_path_buf());
    let (expectation, error) = (expectation.to_owned(), error.to_owned());
    let recorded = tokio::task::spawn_blocking(move || {
        crate::mars::failure::unstarted_dispatch(
            &writer, &root, &expectation, "dispatch-pre-start", &error,
            fresh("opr"), epoch(), attempt_began,
        )
    }).await;
    match recorded {
        Ok(Ok(_)) => {}
        Ok(Err(error)) => say(&error),
        Err(error) => say(&format!(
            "recording an accepted dispatch's before-start failure panicked: {error}"
        )),
    }
}

fn replacement_node(outcome: &crate::mars::NativeOutcome, already_replaced: bool) -> Option<&str> {
    (!already_replaced)
        .then(|| production::replacement_node(outcome))
        .flatten()
}

#[cfg(test)]
mod replacement_tests {
    use super::*;
    use crate::mars::{
        DeliveryEvidence, DeliveryState, NativeError, NativeErrorKind, NativeOutcome, OutcomeClock,
        NodeOffer, Placement, selection,
    };
    use serde_json::json;

    fn failed(kind: NativeErrorKind, node: &str) -> NativeOutcome {
        NativeOutcome {
            instance: "attempt-one".into(),
            placement: Placement {
                node: node.into(),
                runtime: "codex".into(),
                generation: 1,
            },
            session: None,
            opened: None,
            updates: Vec::new(),
            folded: Default::default(),
            answer: None,
            delivery: DeliveryEvidence {
                state: DeliveryState::Failed,
                reservation: None,
                detail: None,
                acknowledged: false,
                sent_at: None,
                acknowledged_at: None,
                acknowledged_by: None,
            },
            error: Some(NativeError {
                kind,
                phase: "open",
                message: "node did not answer".into(),
                raw: None,
            }),
            cleanup_error: None,
            acknowledged: false,
            channel_truncated: 0,
            retention_truncated: 0,
            clock: OutcomeClock::default(),
            tooling: None,
            sent: None,
        }
    }

    #[test]
    fn only_an_unstarted_remote_transport_failure_gets_one_replacement() {
        let timed_out = failed(NativeErrorKind::Timeout, "node-silent");
        assert_eq!(replacement_node(&timed_out, false), Some("node-silent"));
        assert_eq!(
            replacement_node(&timed_out, true),
            None,
            "one replacement only"
        );
        assert_eq!(
            replacement_node(&failed(NativeErrorKind::Timeout, crate::mars::LOCAL), false),
            None,
            "the local runtime is not silently replaced"
        );
        assert_eq!(
            replacement_node(&failed(NativeErrorKind::AuthRequired, "node-silent"), false),
            None,
            "runtime/provider refusal is not a node reachability failure"
        );
        let mut opened = failed(NativeErrorKind::Transport, "node-silent");
        opened.session = Some("session-already-open".into());
        assert_eq!(
            replacement_node(&opened, false),
            None,
            "a session that opened is never replaced"
        );
    }

    #[test]
    fn a_silent_preferred_node_is_excluded_and_the_eligible_local_place_is_selected() {
        let offer = |node: &str| NodeOffer {
            node: node.into(),
            generation: 1,
            facts: None,
            backends: vec![json!({
                "id": "codex", "available": true, "authenticated": true,
                "capabilities": ["call_mentis_tools"]
            })],
            capacity: json!({"codex": {"state": "available"}}),
            backends_error: None,
            capacity_error: None,
        };
        let mut offers = vec![offer("node-silent"), offer(crate::mars::LOCAL)];
        let request = selection::Request {
            runtime: Some("codex".into()),
            prefer: Some(Placement {
                node: "node-silent".into(),
                runtime: "codex".into(),
                generation: 1,
            }),
            ..Default::default()
        };
        let first = selection::select(&offers, &request).unwrap();
        assert_eq!(first.placement.node, "node-silent");
        assert!(replacement_node(
            &failed(NativeErrorKind::Timeout, "node-silent"),
            false
        )
        .is_some());

        offers.retain(|offer| offer.node != "node-silent");
        let replacement = selection::select(&offers, &request).unwrap();
        assert_eq!(replacement.placement.node, crate::mars::LOCAL);
    }
}

/// WHAT A RUN'S END ASKS OF COORDINATION (`dependency::after_end`): a dependency it newly waits
/// on is put to its coordinator once, and a continuation contract continues it once (after the
/// contract's pause, held by this task alone) or ends. Nothing here repeats or polls.
async fn coordinate_after(
    writer: mentis_record::write::Writer,
    launch: ReleaseLaunch,
    expectation: String,
) {
    let (asked_writer, root, ended) = (writer.clone(), launch.root.clone(), expectation.clone());
    let asked = tokio::task::spawn_blocking(move || {
        crate::dependency::after_end(&asked_writer, &root, &ended, epoch(), Box::new(fresh))
    })
    .await;
    let after = match asked {
        Ok(Ok(after)) => after,
        Ok(Err(error)) => return say(&format!("after {expectation} ended: {error}")),
        Err(error) => return say(&format!("the coordination reading after {expectation} panicked: {error}")),
    };
    for (request, because) in after.dispatch {
        spawn(
            writer.clone(),
            request.clone(),
            launch.clone(),
            Vec::new(),
            None,
            CallerSaid {
                because: Some(because.clone()),
                work: None,
                question: None,
                deadline_s: None,
            },
            format!("{request} ({because})"),
        );
    }
    if let Some((request, pause, because)) = after.continue_after {
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_secs_f64(pause)).await;
            spawn(
                writer,
                request.clone(),
                launch,
                Vec::new(),
                None,
                CallerSaid {
                    because: Some(because.clone()),
                    work: None,
                    question: None,
                    deadline_s: None,
                },
                format!("{request} ({because})"),
            );
        });
    }
}

/// A resumed run that could not be started says so under the work, so its `work-resumed` is not
/// left pending (`mars::failure::unstarted_resumption`, which writes nothing where the record
/// already says what became of it).
async fn record_unstarted(
    writer: &mentis_record::write::Writer,
    root: &std::path::Path,
    expectation: &str,
    resumed_from: String,
    error: &str,
) {
    let (writer, root) = (writer.clone(), root.to_path_buf());
    let (expectation, error) = (expectation.to_owned(), error.to_owned());
    let recorded = tokio::task::spawn_blocking(move || {
        crate::mars::failure::unstarted_resumption(
            &writer,
            &root,
            &expectation,
            &resumed_from,
            fresh("opr"),
            epoch(),
            &error,
        )
    })
    .await;
    match recorded {
        Ok(Ok(_)) => {}
        Ok(Err(error)) => say(&error),
        Err(error) => say(&format!(
            "recording an unstarted resumption panicked: {error}"
        )),
    }
}

/// How one dispatch left its work.
enum Ran {
    /// The start was held for a deployment: nothing ran.
    Held,
    /// A remote node failed before start; select once more without that node.
    Replacement(String),
    /// How it ended, and the run's `execution-started` act where one was committed.
    Ended(Restart, Option<String>),
}

/// DID THIS WORK GO IN A WAY WORTH UNDERSTANDING (`learning.after_run`)? Read after what resumes
/// is claimed and however the run ended; an evaluation it opens is dispatched here
/// (`dispatch_soon`'s native seam). What couldn't be read, or made, is said and holds up nothing
/// of the run's own end.
async fn learn(
    writer: mentis_record::write::Writer,
    launch: ReleaseLaunch,
    expectation: String,
    started: Option<String>,
) {
    let (asked_writer, root) = (writer.clone(), launch.root.clone());
    let (ended, run) = (expectation.clone(), started);
    let read = tokio::task::spawn_blocking(move || {
        crate::learning::after_run(&asked_writer, &root, &ended, run.as_deref(), epoch(), fresh)
    })
    .await;
    match read {
        Ok(Ok(considered)) => {
            for unread in &considered.unread {
                say(&format!(
                    "the learning reading after {expectation} did not read {unread}"
                ));
            }
            if let Some(opened) = considered.opened {
                let logged = format!("learning evaluation opened by {}", opened.act);
                // `consider`'s dispatch keywords: why it starts and the brief as its work.
                let said = CallerSaid {
                    because: Some(logged.clone()),
                    work: Some(opened.words),
                    question: None,
                    deadline_s: None,
                };
                spawn(
                    writer,
                    opened.evaluation,
                    launch,
                    Vec::new(),
                    None,
                    said,
                    logged,
                );
            }
        }
        Ok(Err(error)) => say(&format!("after {expectation} ended: {error}")),
        Err(error) => say(&format!(
            "the learning reading after {expectation} ended panicked: {error}"
        )),
    }
}

/// `dispatch.resume_if_ready`: a claim of met this run's ending was holding is reconciled first,
/// so work recorded met now is not run again; then each piece of work the record says resumes is
/// dispatched again, to whoever carries it now, with its `work-resumed` act as the hand-off.
async fn resume_waiting(
    writer: mentis_record::write::Writer,
    launch: ReleaseLaunch,
    expectation: String,
) {
    let (asked_writer, root, ended) = (writer.clone(), launch.root.clone(), expectation.clone());
    let launch_for_changed = launch.clone();
    let runtime = tokio::runtime::Handle::current();
    let asked = tokio::task::spawn_blocking(move || {
        let _entered = runtime.enter();
        let reconciled = match crate::mars::completion::reconcile_pending(&asked_writer) {
            Ok(result) => result.met_requests,
            Err(error) => {
                say(&error);
                Vec::new()
            }
        };
        match crate::mars::completion::reconcile_held_by(&asked_writer, &ended) {
            Ok(unread) => {
                for one in unread {
                    say(&format!(
                        "a claim held by {ended} was not reconciled: {one}"
                    ));
                }
            }
            Err(error) => say(&error),
        }
        let mut resumed =
            crate::resumption::after_run(&asked_writer, &root, &ended, &mut epoch, &mut |prefix| {
                fresh(prefix)
            });
        // Claims of OTHER work this reconciliation met: what waits on them is asked too.
        let others: Vec<String> = reconciled.into_iter().filter(|r| *r != ended).collect();
        let changed = release_changed(
            &asked_writer,
            &root,
            &others,
            crate::resumption::Change::ClaimReconciled,
        );
        if let Ok(after) = &mut resumed {
            after.resumed.extend(changed);
        } else {
            dispatch_resumed(&asked_writer, &launch_for_changed, changed, "claim reconciled");
        }
        // A RUN ENDING IS ALSO WHEN A TRUNK CAN BECOME FINISHED: the owner is then asked,
        // once, about what was found along the way. Asked after what resumes is claimed.
        if let Err(error) =
            crate::reconsider::after_run(&asked_writer, &root, &ended, epoch(), super::door::new_id)
        {
            say(&error);
        }
        resumed
    })
    .await;
    match asked {
        Ok(Ok(after)) => {
            for (work, why) in &after.unread {
                say(&format!(
                    "native resumption of {work} after {expectation} ended was not read: {why}"
                ));
            }
            if let Some((work, act, why)) = &after.raised {
                say(&format!(
                    "the resumption {act} of {work} after {expectation} ended is not dispatched, \
                     and nothing after it was asked: its words may not be carried ({why})"
                ));
            }
            for (work, act) in after.resumed {
                let logged = format!("resume {work} ({act})");
                spawn(
                    writer.clone(),
                    work,
                    launch.clone(),
                    Vec::new(),
                    Some(act),
                    CallerSaid::default(),
                    logged,
                );
            }
        }
        Ok(Err(error)) => say(&format!(
            "native resumption after {expectation} ended failed: {error}"
        )),
        Err(error) => say(&format!(
            "native resumption task after {expectation} ended panicked: {error}"
        )),
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_once(
    writer: mentis_record::write::Writer,
    expectation: String,
    launch: ReleaseLaunch,
    child_of: Vec<String>,
    resumed_from: Option<String>,
    said: CallerSaid,
    triggered_at: f64,
    excluded_node: Option<&str>,
) -> Result<Ran, String> {
    let dispatch_began = epoch();
    if launch.drain.read().1.is_some() {
        release_held_with(writer.clone(), launch.clone(), "passed its bound").await?;
    }
    let ReleaseLaunch {
        mars,
        control,
        drain,
        grants,
        selection,
        root,
        workspace,
        bridge,
        via,
        process,
        window,
        record,
    } = launch;
    let resumed = resumed_from.is_some();
    // Offer discovery is pre-start work. Mars bounds and asks each node concurrently, so a silent
    // linked node is unavailable without delaying an answering node or losing the whole catalogue.
    // The larger whole-catalogue bound is only a backstop beyond the longest per-node bound.
    const CATALOGUE_BACKSTOP_S: u64 = 55;
    let mut offers = bounded_catalogue(mars.offers(), CATALOGUE_BACKSTOP_S).await?;
    if let Some(node) = excluded_node {
        offers.retain(|offer| offer.node != node);
    }
    let asked = handoff::Asked {
        triggered_at: Some(triggered_at),
        dispatch_began: Some(dispatch_began),
        offers_read: Some(epoch()),
    };
    // THE OBJECTS THE REQUEST REFERENCES are read by the engine before any job: what the run is
    // told of them, and what the admission's offer may reach through them.
    let objects = {
        let engine = crate::objectref::Engine {
            window: &window,
            record: &*record,
            class: mentis_record::ReadClass::Foreground,
        };
        match crate::objectref::prepare(&engine, &root, &expectation) {
            Ok(prepared) => Some(prepared),
            Err(why) => {
                eprintln!("the objects {expectation} references were not read: {why}");
                None
            }
        }
    };
    let prepared = handoff::compose_with_objects(
        &writer,
        expectation,
        handoff::Environment {
            root: &root,
            workspace: &workspace,
            offers: &offers,
            history: Some(&selection),
            grants: &grants,
            bridge: &bridge,
            via: &via,
            project: None,
            meta: Map::new(),
            open_timeout: OPEN_TIMEOUT,
            cleanup_timeout: CLEANUP_TIMEOUT,
            resumed_from: resumed_from.as_deref(),
            live: control.live(),
        },
        asked,
        &said,
        objects,
    )?;
    let handoff::Prepared {
        authored,
        governance,
        prompt,
        dispatch,
    } = prepared;
    let admission = if authored.managed.is_some() {
        PromptAdmission::Managed {
            reservation_id: None,
        }
    } else {
        PromptAdmission::Ordinary
    };
    // On a blocking thread: binding the lifecycle reads the record, and for a runtime that
    // refuses secret files by exact path it walks the run's workspaces.
    let (bound_writer, bound_runs, bound_root) =
        (writer.clone(), mars.runs().clone(), root.clone());
    let lifecycle = tokio::task::spawn_blocking(move || {
        dispatch.lifecycle(
            bound_writer,
            bound_runs,
            &bound_root,
            PERMISSION_WAIT,
            PromptRequest {
                prompt: prompt.full,
                continuation: prompt.continuation,
                turn_timeout: None,
                admission,
                on_update: Box::new(|_| {}),
            },
        )
    })
    .await
    .map_err(|error| format!("binding the native lifecycle panicked: {error}"))??
    .checking_replies(window.clone())
    .replacement_allowed(excluded_node.is_none());
    let run = lifecycle.start.record.id.clone();
    let outcome = lifecycle
        .dispatch(
            &mars,
            &control,
            &drain,
            &child_of,
            resumed,
            Cancellation::default(),
        )
        .await?;
    let (ran, expired) = match outcome {
        production::DispatchOutcome::Performed { outcome, expired } => {
            if let Some(error) = outcome.record_error {
                return Err(format!(
                    "the run ended but its evidence did not commit: {error}"
                ));
            }
            if authored.node.is_none()
                && outcome.start.is_none()
                && let Some(node) = replacement_node(&outcome.outcome, excluded_node.is_some())
            {
                return Ok(Ran::Replacement(node.to_owned()));
            }
            // WHAT CROSSED TO THE RUN, recorded once it has ended (`record_delivery`): only for a
            // run whose agent session opened (Python's `outcome.started`; a managed exchange, one
            // whose context was supplied), and only what the governance composer composed for it.
            let crossed = outcome.start.is_some()
                && (authored.managed.is_some()
                    || crate::mars::evidence::is_started(&outcome.outcome));
            if let (Some(composed), Some(end), true) =
                (governance.as_ref(), outcome.end.as_ref(), crossed)
            {
                let (writer, composed, authored, end) = (
                    writer.clone(),
                    composed.clone(),
                    authored.clone(),
                    end.appended.id.clone(),
                );
                let id = super::door::new_id("dlv");
                let recorded = tokio::task::spawn_blocking(move || {
                    crate::mars::governance::record_delivery(
                        &writer,
                        id,
                        &composed,
                        &authored,
                        &end,
                        epoch(),
                    )
                })
                .await;
                match recorded {
                    Ok(Ok(_)) => {}
                    Ok(Err(error)) => say(&error),
                    Err(error) => say(&format!("recording the delivery panicked: {error}")),
                }
            }
            let started = outcome.start.is_some().then(|| run.clone());
            let restart = if outcome.start.is_some() {
                let writer = writer.clone();
                tokio::task::spawn_blocking(move || {
                    crate::mars::stale::restart_if_asked(&writer, &run)
                })
                .await
                .map_err(|error| format!("the restart decision panicked: {error}"))
                .and_then(|decided| decided)
                .unwrap_or_else(|error| {
                    say(&error);
                    Restart::Ordinary
                })
            } else {
                Restart::Ordinary
            };
            (Ran::Ended(restart, started), expired)
        }
        production::DispatchOutcome::Held { expired, .. } => (Ran::Held, expired),
    };
    if expired.is_some() {
        release_held_with(
            writer,
            ReleaseLaunch {
                mars,
                control,
                drain,
                grants,
                selection,
                root,
                workspace,
                bridge,
                via,
                process,
                window,
                record,
            },
            "passed its bound",
        )
        .await?;
    }
    Ok(ran)
}

async fn bounded_catalogue<F, T>(catalogue: F, bound_s: u64) -> Result<T, String>
where
    F: std::future::Future<Output = T>,
{
    tokio::time::timeout(std::time::Duration::from_secs(bound_s), catalogue)
        .await
        .map_err(|_| format!("runtime catalogue did not answer within {bound_s} s"))
}

#[cfg(test)]
mod dispatch_bound_tests {
    use super::bounded_catalogue;

    #[tokio::test(start_paused = true)]
    async fn an_offer_scan_has_a_backstop_beyond_each_node_s_bound() {
        let result = bounded_catalogue(std::future::pending::<()>(), 55).await;
        assert_eq!(result.unwrap_err(), "runtime catalogue did not answer within 55 s");
    }
}

fn fresh(prefix: &str) -> String {
    crate::session_grant::uuid4()
        .map(|uuid| format!("{prefix}-{}", uuid.replace('-', "")))
        .unwrap_or_default()
}

fn epoch() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0.0, |duration| duration.as_secs_f64())
}

fn percent_decode(value: &str) -> Option<String> {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        if bytes[at] == b'%' {
            let hi = hex(*bytes.get(at + 1)?)?;
            let lo = hex(*bytes.get(at + 2)?)?;
            out.push((hi << 4) | lo);
            at += 3;
        } else {
            out.push(bytes[at]);
            at += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn hex(value: u8) -> Option<u8> {
    match value {
        b'0'..=b'9' => Some(value - b'0'),
        b'a'..=b'f' => Some(value - b'a' + 10),
        b'A'..=b'F' => Some(value - b'A' + 10),
        _ => None,
    }
}

fn brain_key(
    writer: &mentis_record::write::Writer,
    root: &std::path::Path,
) -> Result<String, String> {
    let last = writer
        .run(|tx| {
            let mut last = String::new();
            tx.query(
                "SELECT id FROM operational WHERE act = 'brain-restored' ORDER BY seq DESC LIMIT 1",
                &[],
                &mut |row| {
                    last = row.value(0)?.text().unwrap_or("").to_owned();
                    Ok(mentis_record::Flow::Stop)
                },
            )?;
            Ok(last)
        })
        .map_err(|error| error.to_string())?;
    crate::message_context::brain_instance(writer.corpus_id(), root, &last)
}

fn refuse(status: u16, error: &str) -> Written {
    answers::send_json(status, &json!({"error": error}).to_string(), false, true)
}

fn bad_request(status: u16, error: &str) -> Written {
    let body = mentis_record::pyjson::dict([
        ("error", mentis_record::pyjson::Py::str(error)),
        ("kind", mentis_record::pyjson::Py::str("_BadRequest")),
    ]);
    answers::send_json(status, &body.dumps(), false, true)
}
