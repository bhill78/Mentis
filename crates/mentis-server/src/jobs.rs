//! Bounded build, test and verification jobs on linked nodes (`docs/node-jobs.md`): the record's
//! side. The scheduler that places them is `front/jobs.rs`; a node's side is `mars/node_jobs.rs`.
//!
//! A job is a **detached operation that Mentis itself runs and reports** (the implementation
//! ladder: `arm_detached`, its report and the resumption it claims, reused whole):
//!
//! - `submit_job` (an agent op): only the current carrier of the request its run carries, from its
//!   own promise post in that request's thread, on a request still open (`detached::arming`),
//!   records a `detached-armed` act whose `detail.job` is the job as asked, normalized. Its run may
//!   then end: the request counts as continuing until the job reports or its deadline passes.
//! - Once that act is durable the door hands the job to the scheduler. When the job ends (or
//!   cannot be placed, or its node goes), [`report_job`] writes the reply under the arming post,
//!   the `detached-reported` act (`reported_by: mentis-job`, `detail.job`: what the node and MARS
//!   said, bounded) and the resumption it claims, in one transaction: the event that resumes the
//!   waiting work, no polling.
//!
//! No token is minted for a job and none is accepted for it: only this server reports it.

use std::path::Path;

use mentis_record::pyjson::{self, Py};
use mentis_record::write::{Txn, WriteError};
use serde_json::{Map, Value, json};

use crate::artifacts::{Grant, R, Rec, Stop, fwd};
use crate::detached::{self, Arming, Reported, Verdict};
use crate::leases::{Answer, Forward, plain_refusal};
use crate::turns::{Dispatch, World, act};

/// The key of the answer that carries the job to the door (taken out; never replayed).
pub const RUN_JOBS: &str = "run_jobs";
/// Who reports a job.
pub const REPORTED_BY: &str = "mentis-job";
/// Steps a job may ask for: MARS's 32, less the node's own workspace steps.
pub const MOST_STEPS: usize = 28;
/// The longest wall-clock limit a job may ask for; the request waits for it a while longer.
pub const WALL_MOST_S: u64 = 4 * 3600;
/// What a request waits beyond the job's own limit, for its place in a queue.
const QUEUE_ALLOWANCE_S: u64 = 2 * 3600;
/// The most of a stream's tail kept in the record and the reply, per step.
const TAIL_KEPT: usize = 4000;

const NOTE: &str = "Mentis runs this job on a linked node and reports it under your arming post. \
     You may end your run now: this request counts as continuing until the job reports, and its \
     report resumes it. Queued jobs start when the node has room.";

fn refused(why: impl Into<String>) -> Answer {
    plain_refusal(why.into())
}

fn plain_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && !name.starts_with(['.', '-'])
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | ':' | '/'))
}

fn strings(value: Option<&Value>, most: usize, what: &str) -> Result<Vec<String>, String> {
    match value {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::Array(items)) if items.len() <= most && items.iter().all(Value::is_string) => {
            Ok(items
                .iter()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect())
        }
        Some(_) => Err(format!("{what} is a list of at most {most} strings")),
    }
}

fn count(
    args: &Map<String, Value>,
    name: &str,
    default: u64,
    least: u64,
    most: u64,
) -> Result<u64, String> {
    match args.get(name) {
        None | Some(Value::Null) => Ok(default),
        Some(v) => v
            .as_u64()
            .filter(|n| (least..=most).contains(n))
            .ok_or_else(|| format!("{name} is a whole number from {least} to {most}")),
    }
}

/// The job `args` ask for, normalized, or what is wrong with it.
pub fn spec(args: &Map<String, Value>) -> Result<Value, String> {
    let what = args
        .get("what")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|w| !w.is_empty() && w.len() <= 500)
        .ok_or("say what the job is (what), in at most 500 characters")?;
    let steps_in = match args.get("steps") {
        Some(Value::Array(steps)) if !steps.is_empty() && steps.len() <= MOST_STEPS => steps,
        _ => return Err(format!("steps is a list of 1 to {MOST_STEPS} steps")),
    };
    let mut steps = Vec::with_capacity(steps_in.len());
    for (i, step) in steps_in.iter().enumerate() {
        let step = step
            .as_object()
            .ok_or_else(|| format!("steps[{i}] is an object"))?;
        let argv = strings(step.get("argv"), 256, &format!("steps[{i}].argv"))?;
        if argv.is_empty() || argv[0].is_empty() || argv.iter().any(|a| a.contains('\0')) {
            return Err(format!("steps[{i}].argv names a program and its arguments"));
        }
        let cwd = match step.get("cwd") {
            None | Some(Value::Null) => ".".to_owned(),
            Some(Value::String(rel)) => {
                let path = Path::new(rel);
                if path.has_root()
                    || rel.contains(':')
                    || path
                        .components()
                        .any(|c| matches!(c, std::path::Component::ParentDir))
                {
                    return Err(format!(
                        "steps[{i}].cwd is a directory inside the job's workspace (relative, no ..)"
                    ));
                }
                rel.clone()
            }
            Some(_) => return Err(format!("steps[{i}].cwd is a relative directory")),
        };
        let name = match step.get("name") {
            None | Some(Value::Null) => format!("step {}", i + 1),
            Some(Value::String(n)) if !n.trim().is_empty() && n.len() <= 128 => n.trim().to_owned(),
            Some(_) => return Err(format!("steps[{i}].name is at most 128 characters")),
        };
        steps.push(json!({"name": name, "argv": argv, "cwd": cwd}));
    }
    let workspace = match args.get("workspace") {
        None | Some(Value::Null) => Value::Null,
        Some(Value::Object(w)) => {
            let repo = w
                .get("repo")
                .and_then(Value::as_str)
                .filter(|r| plain_name(r) && !r.contains(['/', ':']))
                .ok_or("workspace.repo is a repository name a node declares (--job-repo)")?;
            let commit = w
                .get("commit")
                .and_then(Value::as_str)
                .filter(|c| (7..=40).contains(&c.len()) && c.chars().all(|ch| ch.is_ascii_hexdigit()))
                .ok_or("workspace.commit is a commit id (7 to 40 hex digits), pushed where the node fetches")?;
            json!({"repo": repo, "commit": commit.to_ascii_lowercase()})
        }
        Some(_) => return Err("workspace is {repo, commit}".into()),
    };
    let artifacts = strings(args.get("artifacts"), 20, "artifacts")?;
    let records = strings(
        args.get("records"),
        crate::mars::node_jobs::MOST_RECORDS,
        "records",
    )?;
    let platform = match args.get("platform") {
        None | Some(Value::Null) => Value::Null,
        Some(Value::String(p))
            if p.contains('-')
                && p.len() <= 64
                && p.chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_')) =>
        {
            json!(p.to_ascii_lowercase())
        }
        Some(_) => {
            return Err(
                "platform is <os>-<arch> as a node declares it (windows-x86_64, linux-x86_64)"
                    .into(),
            );
        }
    };
    let requires = strings(args.get("requires"), 20, "requires")?;
    if let Some(bad) = requires.iter().find(|r| !plain_name(r)) {
        return Err(format!("requires names capabilities; {bad} is not one"));
    }
    let env = match args.get("env") {
        None | Some(Value::Null) => Map::new(),
        Some(Value::Object(env)) if env.len() <= 50 => {
            for (k, v) in env {
                let ok = !k.is_empty()
                    && k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
                    && v.as_str()
                        .is_some_and(|v| !v.contains('\0') && v.len() <= 4096);
                if !ok {
                    return Err(format!("env.{k} is not a variable a job can be given"));
                }
            }
            env.clone()
        }
        Some(_) => return Err("env is an object of at most 50 strings".into()),
    };
    let node = match args.get("node") {
        None | Some(Value::Null) => Value::Null,
        Some(Value::String(n)) if plain_name(n) => json!(n),
        Some(_) => return Err("node is a linked node's id".into()),
    };
    Ok(json!({
        "what": what,
        "steps": steps,
        "workspace": workspace,
        "artifacts": artifacts,
        "records": records,
        "platform": platform,
        "requires": requires,
        "env": env,
        "node": node,
        "cpus": count(args, "cpus", 1, 1, 256)?,
        "memory_mb": count(args, "memory_mb", 0, 0, 1 << 20)?,
        "wall_clock_s": count(args, "wall_clock_s", 1800, 1, WALL_MOST_S)?,
    }))
}

fn to_py(value: &Value) -> R<Py> {
    match pyjson::loads(&value.to_string()) {
        Some(py) => Ok(py),
        None => fwd("a job pyjson can't hold"),
    }
}

/// `submit_job`: the job recorded as a detached operation of the request this run carries, to be
/// run and reported by this server.
pub(crate) fn submit_job(
    rec: &mut Rec<'_, '_>,
    grant: &Grant,
    args: &Py,
    world: &mut World<'_>,
) -> R<Answer> {
    const PLACING: &str = "submit a job of this request from it";
    // HELD ONLY ON AN EXPLICIT WORK GRANT (rev2 F1): the owner's grant on the Work is the consent
    // to submit at all; the authority in force is re-read, never the mirror's.
    if !crate::turns::admitted(rec, grant, "submit_job")? {
        return Ok(refused(
            "submit_job is held only where the owner's authority on this Work names it \
             (granted on the Work, as initiate_release); ask the owner, or run the step in your own shell",
        ));
    }
    let armed = match detached::arming(rec, grant, "submit_job")? {
        Ok(armed) => armed,
        Err(refusal) => return Ok(refusal),
    };
    let Some(Value::Object(asked)) = serde_json::from_str::<Value>(&args.dumps()).ok() else {
        return Ok(refused("submit_job's arguments are an object"));
    };
    let job = match spec(&asked) {
        Ok(job) => job,
        Err(why) => return Ok(refused(why)),
    };
    // A JOB NO LINKED NODE COULD EVER TAKE NEEDS NO OWNER QUESTION (F-L2, `docs/node-jobs.md`):
    // the owner's answer could not matter, since the job is reported failed by the scheduler
    // whatever it is. `world.job_nodes` is the door's synchronous MARS catalogue, given only for
    // `submit_job` (`front::jobs::linked_node_jobs`); `None` elsewhere never skips the judgement.
    let unplaceable = world
        .job_nodes
        .and_then(|nodes| crate::front::jobs::unplaceable_reason(nodes, &job));
    let Arming {
        actor,
        parent,
        conversation,
        post,
        arming_run,
        ..
    } = match detached::armed_from(rec, grant, args, armed, PLACING, detached::Unnamed::RequestPost)? {
        Ok(armed) => armed,
        Err(refusal) => return Ok(refusal),
    };
    // EVERY STEP JUDGED AS THE RUN'S OWN SHELL CALL WOULD BE (rev2 F1, `jobs/judged.rs`), unless
    // no node could ever take the job: the question would never matter, so none is opened.
    let held = if unplaceable.is_some() {
        None
    } else {
        match judged_for(rec, &job, &arming_run, world)? {
            Ok(held) => held,
            Err(refusal) => return Ok(refusal),
        }
    };
    let wall = job["wall_clock_s"].as_u64().unwrap_or(WALL_MOST_S);
    let most = f64::from(detached::DEADLINE_MOST_S);
    let expires_at = world.now + ((wall + QUEUE_ALLOWANCE_S) as f64).min(most);
    let what = job["what"].as_str().unwrap_or_default().to_owned();
    let job_py = to_py(&job)?;
    let detail = Py::Dict(
        [
            ("what", Py::str(&what)),
            (
                "result_location",
                Py::str("this request: the job's report under the arming post"),
            ),
            ("pid", Py::None),
            ("arming_run", arming_run),
            ("expires_at", Py::Float(expires_at)),
            ("reported_by", Py::str(REPORTED_BY)),
            ("job", job_py),
        ]
        .into_iter()
        .chain(held.as_ref().map(|h| ("permission", h.detail.clone())))
        .map(|(k, v)| (k.to_owned(), v))
        .collect(),
    );
    let operation = act(
        rec,
        world,
        &actor,
        detached::ARMED,
        conversation.as_deref(),
        Some(&post),
        Some((&grant.execution, &grant.runtime)),
        Py::str(&what),
        Some(&parent),
        vec![Py::str(&parent), Py::str(&post)],
        detail,
    )?;
    let mut run = json!({"operation": operation, "expectation": parent, "job": job});
    if let Some(h) = &held {
        run["held"] = h.run.clone();
    }
    // STICKY, NOT JUST SKIPPED (F-L2-R1): the submission-time unplaceable finding rides along to
    // `front::jobs::submit`/`enqueue_for` as the queued entry's own `forced_unplaceable`, so the
    // scheduler's decision is final and can never be overridden by a later catalogue change -- a
    // node that connects after submission can never start a job whose consent was never judged.
    if let Some(why) = &unplaceable {
        run["forced_unplaceable"] = Value::String(why.clone());
    }
    let mut body = vec![
        ("ok", Py::Bool(true)),
        ("operation", Py::str(&operation)),
        ("expectation", Py::str(&parent)),
        ("job", to_py(&job)?),
        ("expires_at", Py::Float(expires_at)),
        ("note", Py::str(NOTE)),
        (RUN_JOBS, Py::List(vec![to_py(&run)?])),
    ];
    if let Some(h) = &held {
        body.push(("held_for_owner", Py::str(HELD_NOTE)));
        body.push(("permission", h.detail.clone()));
    }
    Ok(Answer {
        status: 200,
        body: Py::Dict(body.into_iter().map(|(k, v)| (k.to_owned(), v)).collect()),
    })
}

/// Told to the run whose job waits for the owner.
const HELD_NOTE: &str = "Some steps need the owner's permission, as they would in your own shell: \
    the owner is asked once for this job (Needs You). It is queued once allowed; if refused or not \
    answered within the hour, its report says so and your request resumes.";

/// A job held for the owner: the question asked, as recorded on the job and handed to the
/// scheduler (the run's identity, to retire the question if nothing will consume its answer).
struct Held {
    detail: Py,
    run: Value,
}

/// `job` judged against the consent the record holds now for the run that submits it: `None`
/// when every step is allowed; the question opened (in this transaction) when the owner is asked;
/// a refusal when the run's never-wait consent refuses a step, or the run's consent can't be read.
fn judged_for(
    rec: &mut Rec<'_, '_>,
    job: &Value,
    arming_run: &Py,
    world: &mut World<'_>,
) -> R<Result<Option<Held>, Answer>> {
    use crate::mars::permissions::{
        Consent, OwnerOption, OwnerQuestion, RunIdentity, open_owner_question_in,
    };
    let no_consent = |why: &str| {
        Ok(Err(refused(format!(
            "this job's steps are judged against your run's consent, which {why}; nothing was submitted"
        ))))
    };
    let Some(run_id) = arming_run.as_str() else {
        return no_consent("is not recorded for this execution");
    };
    const START: &str = concat!(
        "SELECT ",
        mentis_ops::act_columns!(),
        " FROM operational WHERE id = ?1 AND act = 'execution-started' LIMIT 1"
    );
    let mut start = None;
    rec.tx
        .query(START, &[mentis_record::Param::Text(run_id)], &mut |row| {
            start = Some(mentis_ops::acts::Act::read(row, 0)?);
            Ok(mentis_record::Flow::Stop)
        })?;
    let Some(start) = start else {
        return no_consent("is not recorded for this execution");
    };
    let projected = {
        let mut scope = rec.scope();
        mentis_ops::asked::asked_with(&mut scope, &start)
    };
    let Ok(asked) = projected else {
        return no_consent("could not be read");
    };
    let Ok(consent) = Consent::from_projection(asked.get("consent")) else {
        return no_consent("could not be read");
    };
    let root = rec.root.clone();
    let found = judged::judge(job, &root, &consent);
    if !found.denied.is_empty() {
        let steps: Vec<String> = found
            .denied
            .iter()
            .map(|(i, op)| format!("step {} ({})", i + 1, op.summary))
            .collect();
        return Ok(Err(refused(format!(
            "refused by the owner's never-wait consent: {} would need permission; nothing was submitted",
            steps.join("; ")
        ))));
    }
    if found.asked.is_empty() {
        return Ok(Ok(None));
    }
    let text = |v: &Option<String>| v.clone().unwrap_or_default();
    let run = RunIdentity {
        run: start.id.clone(),
        at: start.at,
        actor: text(&start.actor),
        conversation: text(&start.conversation),
        turn: text(&start.turn),
        execution: text(&start.execution),
        runtime: text(&start.runtime),
    };
    let what = job["what"].as_str().unwrap_or_default();
    let operation = judged::asked_operation(what, &found.asked);
    let question = OwnerQuestion {
        alias: "the agent".into(),
        question: format!(
            "The agent asks to {}?",
            operation.summary[..1].to_lowercase() + &operation.summary[1..]
        ),
        options: vec![
            OwnerOption {
                label: ALLOW.into(),
                consequence: "Only this job, once: it is queued and its steps run on a linked node; a later job is judged again.".into(),
            },
            OwnerOption {
                label: "Deny".into(),
                consequence: "The job is not run; the agent is told it was refused.".into(),
            },
        ],
        offers: vec!["once".into(), "deny".into()],
    };
    let opened =
        open_owner_question_in(&mut rec.tx, &root, world.now, &run, &operation, &question)?;
    let steps: Vec<Py> = found
        .asked
        .iter()
        .map(|(i, _)| Py::int(*i as i64 + 1))
        .collect();
    let detail = pyjson::dict([
        ("form", Py::str(&opened.form)),
        ("expectation", Py::str(&opened.expectation)),
        ("requested", Py::str(&opened.requested)),
        ("steps", Py::List(steps)),
    ]);
    let run_json = json!({
        "form": opened.form, "expectation": opened.expectation, "requested": opened.requested,
        "run": {"run": run.run, "at": run.at, "actor": run.actor, "conversation": run.conversation,
                "turn": run.turn, "execution": run.execution, "runtime": run.runtime},
    });
    Ok(Ok(Some(Held {
        detail,
        run: run_json,
    })))
}

/// The owner's answer that lets a held job be queued.
pub const ALLOW: &str = "Allow once";

/// The jobs an answer asks the door to run, taken out of it.
pub fn take_runs(body: &mut Py) -> Vec<Value> {
    let Py::Dict(items) = body else {
        return Vec::new();
    };
    let Some(at) = items.iter().position(|(key, _)| key == RUN_JOBS) else {
        return Vec::new();
    };
    match serde_json::from_str::<Value>(&items.remove(at).1.dumps()) {
        Ok(Value::Array(runs)) => runs,
        _ => Vec::new(),
    }
}

/// How a job ended, as the scheduler saw it.
#[derive(Debug, Clone)]
pub struct JobEnd {
    /// `succeeded`, `failed` or `unknown` (the detached results it can be).
    pub result: &'static str,
    pub summary: String,
    /// The node it ran on, if it was placed.
    pub node: Option<String>,
    /// MARS's answer with the node's `node` member, or the error the node or link gave.
    pub said: Value,
}

fn tail(text: &str) -> String {
    if text.len() <= TAIL_KEPT {
        return text.to_owned();
    }
    let mut from = text.len() - TAIL_KEPT;
    while !text.is_char_boundary(from) {
        from += 1;
    }
    format!("...{}", &text[from..])
}

/// What of the node's answer the record keeps: each step's exit and size, the last step's tails.
fn kept(end: &JobEnd) -> Value {
    let steps = end
        .said
        .get("steps")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let last = steps.len().saturating_sub(1);
    let steps: Vec<Value> = steps
        .iter()
        .enumerate()
        .map(|(i, step)| {
            let mut kept = json!({
                "name": step.get("name"),
                "program": step.get("program"),
                "exitCode": step.get("exitCode"),
                "durationMs": step.get("durationMs"),
                "stdoutBytes": step.pointer("/stdout/bytes"),
                "stderrBytes": step.pointer("/stderr/bytes"),
            });
            if i == last {
                for stream in ["stdout", "stderr"] {
                    let text = step
                        .pointer(&format!("/{stream}/tail"))
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    kept[format!("{stream}Tail")] = json!(tail(text));
                }
            }
            kept
        })
        .collect();
    json!({
        "node": end.node,
        "outcome": end.said.get("outcome"),
        "detail": end.said.get("detail"),
        "durationMs": end.said.get("durationMs"),
        "steps": steps,
        "placed": end.said.get("node"),
        "containment": end.said.get("containment"),
        "error": end.said.get("message").map(|_| end.said.clone()),
    })
}

/// The reply's words: the verdict, each step's exit, the last step's output, where the rest is.
fn words(operation: &str, parent: &str, end: &JobEnd, kept: &Value) -> String {
    let mut out = format!(
        "Job {operation} on request {parent}: {}\n\n{}\n",
        end.result, end.summary
    );
    if let Some(steps) = kept["steps"].as_array().filter(|s| !s.is_empty()) {
        out.push('\n');
        for step in steps {
            out.push_str(&format!(
                "- {}: exit {} in {} ms\n",
                step["name"].as_str().unwrap_or("step"),
                step["exitCode"],
                step["durationMs"]
            ));
        }
        if let Some(last) = steps.last() {
            for stream in ["stdout", "stderr"] {
                let text = last[format!("{stream}Tail")].as_str().unwrap_or("");
                if !text.trim().is_empty() {
                    out.push_str(&format!("\nLast step {stream}:\n{text}\n"));
                }
            }
        }
    }
    for record in records(end) {
        let path = record["path"].as_str().unwrap_or("?");
        match (record["text"].as_str(), record["missing"].as_str()) {
            (Some(text), _) => out.push_str(&format!(
                "\nRecord {path} (sha256 {}):\n{text}\n",
                record["sha256"].as_str().unwrap_or("?")
            )),
            (None, missing) => out.push_str(&format!(
                "\nRecord {path}: not carried back ({})\n",
                missing.unwrap_or("no text")
            )),
        }
    }
    out
}

/// The records the node carried back whole (`node_jobs::records`).
fn records(end: &JobEnd) -> Vec<Value> {
    end.said
        .pointer("/node/records")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
}

fn evidence(end: &JobEnd) -> Vec<String> {
    let mut out = Vec::new();
    let node = end.node.as_deref().unwrap_or("(none)");
    if let Some(log) = end.said.pointer("/node/log").and_then(Value::as_str) {
        out.push(format!("job log on node {node}: {log}"));
    }
    for record in records(end) {
        if let Some(digest) = record["sha256"].as_str() {
            out.push(format!(
                "record {} from node {node}: sha256 {digest}, {} bytes (its text is in the report)",
                record["path"].as_str().unwrap_or("?"),
                record["bytes"]
            ));
        }
    }
    for artifact in end
        .said
        .pointer("/node/artifacts")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let path = artifact["path"].as_str().unwrap_or("?");
        match (artifact["sha256"].as_str(), artifact["missing"].as_str()) {
            (_, Some(missing)) => out.push(format!("artifact {path} on node {node}: {missing}")),
            (Some(digest), _) => out.push(format!(
                "artifact {path} on node {node}: sha256 {digest}, {} bytes",
                artifact["bytes"]
            )),
            (None, None) => out.push(format!(
                "artifact {path} on node {node}: {} bytes",
                artifact["bytes"]
            )),
        }
    }
    out
}

/// The report of job `operation`, written by this server: the reply, the `detached-reported` act
/// and the resumption it claims, in one transaction. A job already reported, or no job, is
/// refused and nothing is written.
pub fn report_job(
    tx: &mut Txn<'_>,
    root: &Path,
    operation: &str,
    end: &JobEnd,
    world: &mut World<'_>,
) -> Result<Reported, WriteError> {
    let mut dispatch: Option<Dispatch> = None;
    let decided = {
        let mut rec = Rec::new(tx, root);
        match reported(&mut rec, operation, end, world, &mut dispatch) {
            Ok(answer) => Ok(Ok(answer)),
            Err(Stop::Forward(why)) => Ok(Err(Forward(why))),
            Err(Stop::Write(error)) => Err(error),
        }
    };
    let answer = crate::leases::rolled_back(decided)?;
    Ok(Reported { answer, dispatch })
}

fn reported(
    rec: &mut Rec<'_, '_>,
    operation: &str,
    end: &JobEnd,
    world: &mut World<'_>,
    dispatch: &mut Option<Dispatch>,
) -> R<Answer> {
    let Some((placed, job)) = detached::armed(rec, operation)? else {
        return Ok(refused(
            "no job waiting for its report under this operation",
        ));
    };
    if matches!(job, Py::None) {
        return Ok(refused(
            "this detached operation is no job of this server's",
        ));
    }
    let kept = kept(end);
    let said = words(operation, &placed.parent, end, &kept);
    let evidence = evidence(end);
    detached::write_report(
        rec,
        operation,
        placed,
        Verdict {
            result: end.result,
            summary: &end.summary,
            evidence: &evidence,
            words: Some(said),
            more: Some(("job", to_py(&kept)?)),
            reported_by: REPORTED_BY,
        },
        world,
        dispatch,
    )
}

/// The newest armed detached operations, newest first: a bounded read on the act index, whatever
/// the history's length ([`RECOVER_MOST`]).
const RECENT_ARMED: &str =
    "SELECT id FROM operational WHERE act = 'detached-armed' ORDER BY seq DESC LIMIT 200";
/// How many armed operations [`unreported`] looks back over.
pub const RECOVER_MOST: usize = 200;

/// Every statement this module runs itself (planned by `tests/door_query_plans.rs`).
pub const STATEMENTS: [&str; 1] = [RECENT_ARMED];

/// The jobs among the newest armed operations that have not reported: after a restart, each
/// was queued or running in the process that ended.
pub fn unreported_in(tx: &mut Txn<'_>, root: &Path) -> Result<Vec<String>, WriteError> {
    let mut rec = Rec::new(tx, root);
    match unreported(&mut rec) {
        Ok(found) => Ok(found),
        Err(Stop::Write(e)) => Err(e),
        Err(Stop::Forward(why)) => Err(WriteError::Refused {
            detail: why.to_string(),
        }),
    }
}

/// [`unreported_in`] on a record already open.
pub(crate) fn unreported(rec: &mut Rec<'_, '_>) -> R<Vec<String>> {
    let mut ids = Vec::new();
    rec.tx.query(RECENT_ARMED, &[], &mut |row| {
        if let Some(id) = row.value(0)?.text() {
            ids.push(id.to_owned());
        }
        Ok(mentis_record::Flow::Continue)
    })?;
    let mut out = Vec::new();
    for id in ids {
        if let Some((_, job)) = detached::armed(rec, &id)?
            && !matches!(job, Py::None)
        {
            out.push(id);
        }
    }
    out.reverse();
    Ok(out)
}

mod judged;

#[cfg(test)]
mod tests;
