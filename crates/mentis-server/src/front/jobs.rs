//! The job scheduler (`docs/node-jobs.md`): places each submitted job on a linked node whose
//! hello declares jobs and what the job needs, never more at once than the node declares, queues
//! it while every such node is busy, asks the node to run it (`Mars::ask_job`) and writes its
//! report (`crate::jobs::report_job`), whose resumption it hands to the dispatcher.
//!
//! Nothing here polls. The queue moves when a job is submitted and when one ends; a job a node
//! turned away for its disk floor is tried again after [`RETRY`], at most [`MOST_TRIES`] times.
//! A job no linked node could ever take (no node declares its repository, capability, cpus or
//! memory) is reported `failed` at once with why, so the waiting work resumes and can decide.
//!
//! A job some of whose steps the submitting run's consent would ask about (`jobs/judged.rs`) is
//! **held** until the owner answers the one question its submission opened: the wait is on the
//! writer's commits ([`crate::mars::permissions::wait_for_owner_answer`]), at most [`OWNER_WAIT`];
//! allowed, it joins the queue; refused, lapsed or unanswered, it is reported `failed`, not run.
//!
//! The queue is this process's: a restart forgets what is queued or running, and
//! [`recover`] reports each such job `unknown` (its request resumes and may submit it again).

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

use super::{Shared, say};
use crate::jobs::JobEnd;
use crate::mars::Mars;

/// How long a job a node turned away for room (`busy`, `disk_floor`) waits before it is tried again.
pub const RETRY: Duration = Duration::from_secs(60);
/// How many times a job is turned away for room before it is reported failed.
pub const MOST_TRIES: u32 = 30;
/// What a job's answer may take beyond its own wall-clock limit (its node's placement and report).
const ANSWER_GRACE: Duration = Duration::from_secs(300);
/// How long a held job waits for the owner's answer before it is reported not run (inside the
/// queue allowance of its detached deadline, `jobs.rs`).
pub const OWNER_WAIT: Duration = Duration::from_secs(3600);

/// The capability a variable a node gives its jobs is, before its name (`env:MENTIS_PARITY_PYTHON`).
pub const ENV_CAPABILITY: &str = "env:";
/// Where a queued job keeps the nodes it could not run on and why (E-9); never sent to a node.
const NOT_ON: &str = "not_on";

/// `"Windows"` or `"POSIX"` where `value` is an absolute path of that kind of machine.
fn path_kind(value: &str) -> Option<&'static str> {
    let bytes = value.as_bytes();
    if (bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'\\' | b'/'))
        || value.starts_with("\\\\")
    {
        Some("Windows")
    } else if value.starts_with('/') {
        Some("POSIX")
    } else {
        None
    }
}

/// Why `node` could not run a job whose answer is `result`, where that is its source lacking the
/// job's commit (`node_jobs::REACH_STEP` failed): a reason the node keeps, so the job is placed
/// elsewhere (distaccept E-9).
fn unreached(node: &str, job: &Value, result: &Value) -> Option<String> {
    let last = result.get("steps").and_then(Value::as_array)?.last()?;
    let failed = result.get("outcome").and_then(Value::as_str) == Some("failed")
        && last.get("name").and_then(Value::as_str) == Some(crate::mars::node_jobs::REACH_STEP)
        && last.get("exitCode").and_then(Value::as_i64) != Some(0);
    failed.then(|| {
        let text = |key: &str| job.pointer(key).and_then(Value::as_str).unwrap_or("?");
        format!(
            "{node}'s source of {} does not have commit {} (fetched; push it where that node fetches)",
            text("/workspace/repo"),
            text("/workspace/commit")
        )
    })
}

/// What a node's hello says it takes (`node_jobs::JobsConfig::facts`), and its capabilities.
#[derive(Debug, Clone, PartialEq)]
pub struct NodeJobs {
    pub node: String,
    pub slots: u64,
    pub cpus: u64,
    pub memory_mb: u64,
    pub repos: Vec<String>,
    /// What the node declares (`--capability`), and `env:NAME` for each variable it gives its jobs
    /// (`--job-env`, distaccept E-11): a job `requires` either.
    pub capabilities: Vec<String>,
    /// The variables the node gives its jobs itself (their values are its own, never sent).
    pub env: Vec<String>,
    /// `<os>-<arch>` the node's hello declares; `None` from a node that does not say.
    pub platform: Option<String>,
    /// Why the node's binaries cannot take this server's work (`mars::build_differs`: another
    /// release, or one too old to say its commit); `None` when they are this server's own.
    pub build_differs: Option<String>,
    /// Why a node that linked before takes nothing now: its link ended (distaccept E-10). Such a
    /// node is listed so a job that needs it is reported with that reason, never left waiting.
    pub gone: Option<String>,
}

impl NodeJobs {
    /// A node this server linked before whose link has ended: it can take nothing, and says why.
    pub fn unlinked(node: &str, why: String) -> NodeJobs {
        NodeJobs {
            node: node.to_owned(),
            slots: 0,
            cpus: 0,
            memory_mb: 0,
            repos: Vec::new(),
            capabilities: Vec::new(),
            env: Vec::new(),
            platform: None,
            build_differs: None,
            gone: Some(why),
        }
    }

    /// What node `node`'s hello `facts` declare of jobs; `None` where it takes none.
    pub fn of(node: &str, facts: &Value) -> Option<NodeJobs> {
        Self::of_server(crate::mars::build_commit(), node, facts)
    }

    /// [`NodeJobs::of`] for a server built from `server` (`None`: built without a checkout).
    fn of_server(server: Option<&str>, node: &str, facts: &Value) -> Option<NodeJobs> {
        let jobs = facts.get("jobs").filter(|j| j.is_object())?;
        let names = |v: Option<&Value>| -> Vec<String> {
            v.and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(|s| s.as_str().map(str::to_owned))
                        .collect()
                })
                .unwrap_or_default()
        };
        let env = names(jobs.get("env"));
        let mut capabilities = names(facts.get("capabilities"));
        capabilities.extend(env.iter().map(|name| format!("{ENV_CAPABILITY}{name}")));
        Some(NodeJobs {
            node: node.to_owned(),
            slots: jobs.get("slots").and_then(Value::as_u64).unwrap_or(0),
            cpus: jobs.get("cpus").and_then(Value::as_u64).unwrap_or(0),
            memory_mb: jobs.get("memoryMb").and_then(Value::as_u64).unwrap_or(0),
            repos: names(jobs.get("repos")),
            capabilities,
            env,
            platform: jobs
                .get("platform")
                .and_then(Value::as_str)
                .map(str::to_owned),
            build_differs: crate::mars::build_differs_from(server, node, Some(facts)),
            gone: None,
        })
        .filter(|n| n.slots > 0)
    }

    /// Whether this node could ever take `job`, or why not.
    pub fn could_take(&self, job: &Value) -> Result<(), String> {
        let node = &self.node;
        if let Some(asked) = job.get("node").and_then(Value::as_str)
            && asked != node
        {
            return Err(format!("{node} is not the node asked for ({asked})"));
        }
        if let Some(why) = &self.gone {
            return Err(why.clone());
        }
        // accept6 D8, as for runs: a node of another release is given nothing, and says why.
        if let Some(why) = &self.build_differs {
            return Err(why.clone());
        }
        // A node this job already found it could not run on (its commit not there, E-9).
        if let Some(why) = job
            .get(NOT_ON)
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .find(|tried| tried.get("node").and_then(Value::as_str) == Some(node))
            .and_then(|tried| tried.get("why").and_then(Value::as_str))
        {
            return Err(why.to_owned());
        }
        if let Some(repo) = job.pointer("/workspace/repo").and_then(Value::as_str)
            && !self.repos.iter().any(|r| r == repo)
        {
            return Err(format!("{node} declares no repository {repo}"));
        }
        // A path in the job's env is a path of one kind of machine (distaccept E-9): a Windows
        // path is never given to a Linux node, nor a POSIX one to a Windows node. The variables the
        // node gives its jobs itself are its own values, whatever the job sent.
        if let Some(env) = job.get("env").and_then(Value::as_object) {
            let windows = self
                .platform
                .as_deref()
                .map(|platform| platform.starts_with("windows-"));
            let checkout = job.pointer("/workspace/repo").is_some_and(Value::is_string);
            for (name, value) in env {
                // What the node writes itself: its places for the job, and its own variables.
                let overwritten = crate::mars::node_jobs::ARGV_PLACES.contains(&name.as_str())
                    && (checkout || name != "CARGO_TARGET_DIR");
                if overwritten || self.env.iter().any(|own| own == name) {
                    continue;
                }
                let Some(kind) = value.as_str().and_then(path_kind) else {
                    continue;
                };
                let fits = match windows {
                    Some(windows) => windows == (kind == "Windows"),
                    None => false,
                };
                if !fits {
                    return Err(format!(
                        "{node} is {}, and the job's env {name} is a {kind} path",
                        self.platform
                            .as_deref()
                            .unwrap_or("of no declared platform")
                    ));
                }
            }
        }
        if let Some(asked) = job.get("platform").and_then(Value::as_str) {
            match self.platform.as_deref() {
                Some(declared) if declared == asked => {}
                Some(declared) => {
                    return Err(format!("{node} is {declared}, the job needs {asked}"));
                }
                None => {
                    return Err(format!(
                        "{node} declares no platform, the job needs {asked}"
                    ));
                }
            }
        }
        for needed in job
            .get("requires")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let needed = needed.as_str().unwrap_or_default();
            if !self.capabilities.iter().any(|c| c == needed) {
                return Err(format!("{node} does not declare {needed}"));
            }
        }
        let cpus = job.get("cpus").and_then(Value::as_u64).unwrap_or(1);
        if cpus > self.cpus {
            return Err(format!(
                "{node} declares {} cpus for jobs, the job asks {cpus}",
                self.cpus
            ));
        }
        let memory = job.get("memory_mb").and_then(Value::as_u64).unwrap_or(0);
        if memory > 0 && memory > self.memory_mb {
            return Err(if self.memory_mb == 0 {
                format!("{node} declares no memory for jobs, the job asks {memory} MB")
            } else {
                format!(
                    "{node} declares {} MB for jobs, the job asks {memory} MB",
                    self.memory_mb
                )
            });
        }
        Ok(())
    }

    /// Whether `job` fits beside what runs on this node now.
    pub fn has_room(&self, running: &[&Running], job: &Value) -> bool {
        let cpus: u64 = running.iter().map(|r| r.cpus).sum();
        let memory: u64 = running.iter().map(|r| r.memory_mb).sum();
        let want_cpus = job.get("cpus").and_then(Value::as_u64).unwrap_or(1);
        let want_memory = job.get("memory_mb").and_then(Value::as_u64).unwrap_or(0);
        (running.len() as u64) < self.slots
            && cpus + want_cpus <= self.cpus
            && (want_memory == 0 || memory + want_memory <= self.memory_mb)
    }
}

/// A job running on a node.
#[derive(Debug, Clone)]
pub struct Running {
    pub node: String,
    /// The request that submitted it.
    pub expectation: Option<String>,
    pub cpus: u64,
    pub memory_mb: u64,
}

#[derive(Debug, Clone)]
struct Queued {
    operation: String,
    expectation: Option<String>,
    job: Value,
    tries: u32,
    /// Why this job was already known unplaceable at submission (F-L2-R1): decided once, there,
    /// and never re-judged against a later catalogue, in either direction -- a node that connects
    /// afterward can never start a job whose consent was never judged against it.
    forced_unplaceable: Option<String>,
}

/// What the scheduler decided for the queue, given the nodes linked now.
#[derive(Debug, Default, PartialEq)]
pub struct Decided {
    /// (operation, node, job): start these.
    pub start: Vec<(String, String, Value)>,
    /// (operation, why): no linked node could ever take these.
    pub unplaceable: Vec<(String, String)>,
}

/// Why no node in `nodes` could ever take `job`, each node's reason joined; `None` when at least
/// one could (whether or not it has room now).
pub(crate) fn unplaceable_reason(nodes: &[NodeJobs], job: &Value) -> Option<String> {
    let mut reasons = Vec::new();
    for node in nodes {
        match node.could_take(job) {
            Ok(()) => return None,
            Err(why) => reasons.push(why),
        }
    }
    Some(if nodes.is_empty() {
        "no linked node takes jobs (a node takes them when started with --job-root)".to_owned()
    } else {
        format!("no linked node can take it: {}", reasons.join("; "))
    })
}

/// The nodes `mars` links now that take jobs, then each node it linked before whose link has
/// ended ([`NodeJobs::unlinked`]): a job that needs one is reported saying so (distaccept E-10).
fn nodes_of(mars: &Mars) -> Vec<NodeJobs> {
    let mut nodes: Vec<NodeJobs> = mars
        .linked()
        .iter()
        .filter_map(|id| {
            let facts = mars.remote(id)?.facts()?;
            NodeJobs::of(id, &facts)
        })
        .collect();
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |s| s.as_secs_f64());
    for (id, known) in mars.known() {
        if id == crate::mars::LOCAL || known.links == 0 || mars.remote(&id).is_some() {
            continue;
        }
        nodes.push(NodeJobs::unlinked(&id, gone_words(&id, known.gone_at, now)));
    }
    nodes
}

/// Why node `node` takes nothing now: its link ended `gone_at` (seconds since the epoch).
pub(crate) fn gone_words(node: &str, gone_at: Option<f64>, now: f64) -> String {
    match gone_at {
        Some(at) => {
            let minutes = ((now - at).max(0.0) / 60.0).round() as u64;
            format!(
                "{node} is not linked now: its link ended {} ago, and it takes nothing until it \
                 links again (restart the node there)",
                if minutes == 0 {
                    "under a minute".to_owned()
                } else if minutes == 1 {
                    "1 minute".to_owned()
                } else {
                    format!("{minutes} minutes")
                }
            )
        }
        None => format!("{node} is not linked now, and it takes nothing until it links again"),
    }
}

/// The nodes `shared`'s linked MARS catalogue declares for jobs now, computed synchronously (no
/// two-phase round trip, unlike `offers`/`NEEDS_OFFERS`): the door's basis for telling an
/// unplaceable `submit_job` apart from one that needs the owner's consent, before any question is
/// opened (`crate::jobs::submit_job`).
pub(crate) fn linked_node_jobs(shared: &super::Shared) -> Vec<NodeJobs> {
    nodes_of(&shared.mars)
}

/// The queue and what runs, by operation.
#[derive(Default)]
pub struct Jobs {
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    /// Held for the owner's answer: operation -> (request, what the submission opened).
    held: HashMap<String, (Option<String>, Value)>,
    queued: VecDeque<Queued>,
    running: HashMap<String, Running>,
    tries: HashMap<String, u32>,
}

impl Jobs {
    /// Takes `job` into the queue (once per operation).
    pub fn enqueue(&self, operation: &str, job: Value) {
        self.enqueue_for(operation, None, job, None);
    }

    /// [`Jobs::enqueue`], the job submitted by request `expectation`; `forced_unplaceable` is
    /// `Some(reason)` where the submission already found the job unplaceable (F-L2-R1): this
    /// queued entry can then never start, whatever the live catalogue later says.
    pub fn enqueue_for(
        &self,
        operation: &str,
        expectation: Option<&str>,
        job: Value,
        forced_unplaceable: Option<String>,
    ) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if state.running.contains_key(operation)
            || state.queued.iter().any(|q| q.operation == operation)
        {
            return;
        }
        let tries = state.tries.get(operation).copied().unwrap_or(0);
        state.queued.push_back(Queued {
            operation: operation.to_owned(),
            expectation: expectation.map(str::to_owned),
            job,
            tries,
            forced_unplaceable,
        });
    }

    /// `operation` waits for the owner's answer (`held`: the question its submission opened).
    pub fn hold(&self, operation: &str, expectation: Option<&str>, held: Value) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state
            .held
            .insert(operation.to_owned(), (expectation.map(str::to_owned), held));
    }

    /// `operation` is no longer held; `false` if it wasn't (a stop already reported it).
    pub fn unhold(&self, operation: &str) -> bool {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.held.remove(operation).is_some()
    }

    /// The owner stopped `requests`: their held jobs, with what each opened (to be retired and
    /// reported), taken out of the hold.
    pub fn held_of_requests(&self, requests: &[String]) -> Vec<(String, Value)> {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let ops: Vec<String> = state
            .held
            .iter()
            .filter(|(_, (e, _))| e.as_ref().is_some_and(|e| requests.contains(e)))
            .map(|(op, _)| op.clone())
            .collect();
        ops.into_iter()
            .filter_map(|op| state.held.remove(&op).map(|(_, held)| (op, held)))
            .collect()
    }

    /// The owner stopped `requests`: their queued jobs leave the queue (returned, to be reported),
    /// and their running jobs are returned with their nodes, to be cancelled there.
    pub fn of_requests(&self, requests: &[String]) -> (Vec<String>, Vec<(String, String)>) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let stopped = |e: &Option<String>| e.as_ref().is_some_and(|e| requests.contains(e));
        let mut dropped = Vec::new();
        state.queued.retain(|q| {
            let keep = !stopped(&q.expectation);
            if !keep {
                dropped.push(q.operation.clone());
            }
            keep
        });
        let running = state
            .running
            .iter()
            .filter(|(_, r)| stopped(&r.expectation))
            .map(|(op, r)| (op.clone(), r.node.clone()))
            .collect();
        (dropped, running)
    }

    /// Decides, in queue order, which queued jobs start where and which no node could take.
    /// A job started is held as running from here on, so a second decision never overfills.
    pub fn decide(&self, nodes: &[NodeJobs]) -> Decided {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let mut decided = Decided::default();
        let mut waiting = VecDeque::new();
        while let Some(queued) = state.queued.pop_front() {
            if let Some(why) = queued
                .forced_unplaceable
                .clone()
                .or_else(|| unplaceable_reason(nodes, &queued.job))
            {
                decided.unplaceable.push((queued.operation, why));
                continue;
            }
            let able: Vec<&NodeJobs> = nodes
                .iter()
                .filter(|node| node.could_take(&queued.job).is_ok())
                .collect();
            // The node with the most free slots that has room.
            let mut best: Option<(&NodeJobs, u64)> = None;
            for node in able {
                let here: Vec<&Running> = state
                    .running
                    .values()
                    .filter(|r| r.node == node.node)
                    .collect();
                if node.has_room(&here, &queued.job) {
                    let free = node.slots - here.len() as u64;
                    if best.is_none_or(|(_, most)| free > most) {
                        best = Some((node, free));
                    }
                }
            }
            match best {
                Some((node, _)) => {
                    state.running.insert(
                        queued.operation.clone(),
                        Running {
                            node: node.node.clone(),
                            expectation: queued.expectation.clone(),
                            cpus: queued.job.get("cpus").and_then(Value::as_u64).unwrap_or(1),
                            memory_mb: queued
                                .job
                                .get("memory_mb")
                                .and_then(Value::as_u64)
                                .unwrap_or(0),
                        },
                    );
                    decided
                        .start
                        .push((queued.operation, node.node.clone(), queued.job));
                }
                None => waiting.push_back(queued),
            }
        }
        state.queued = waiting;
        decided
    }

    /// `operation` has ended: its place on its node is free.
    pub fn ended(&self, operation: &str) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.running.remove(operation);
        state.tries.remove(operation);
    }

    /// `operation` was turned away for room: it goes back to the queue's head, counting the try.
    /// `false` once it has been turned away [`MOST_TRIES`] times (it is then forgotten).
    pub fn turned_away(&self, operation: &str, job: Value) -> bool {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let expectation = state.running.remove(operation).and_then(|r| r.expectation);
        let tries = state.tries.entry(operation.to_owned()).or_insert(0);
        *tries += 1;
        if *tries >= MOST_TRIES {
            state.tries.remove(operation);
            return false;
        }
        let tries = *tries;
        state.queued.push_front(Queued {
            operation: operation.to_owned(),
            expectation,
            job,
            tries,
            forced_unplaceable: None,
        });
        true
    }

    /// `operation` could not run on its node for a reason that node keeps (its commit is not there,
    /// E-9): back to the queue's head with `job` naming that node and why, so it is placed on
    /// another node that can take it, or reported with every node's reason. Each node is tried
    /// once, so this ends.
    pub fn not_on(&self, operation: &str, node: &str, why: String, mut job: Value) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let expectation = state.running.remove(operation).and_then(|r| r.expectation);
        if let Some(object) = job.as_object_mut() {
            let tried = object
                .entry(NOT_ON)
                .or_insert_with(|| Value::Array(Vec::new()));
            if let Some(tried) = tried.as_array_mut() {
                tried.push(json!({"node": node, "why": why}));
            }
        }
        state.queued.push_front(Queued {
            operation: operation.to_owned(),
            expectation,
            job,
            tries: 0,
            forced_unplaceable: None,
        });
    }

    /// (queued, running) operation ids now, for the owner's view.
    pub fn view(&self) -> Value {
        let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        json!({
            "held_for_owner": state.held.iter().map(|(op, (_, held))| json!({"operation": op, "form": held.get("form")})).collect::<Vec<_>>(),
            "queued": state.queued.iter().map(|q| json!({"operation": q.operation, "what": q.job.get("what"), "tries": q.tries})).collect::<Vec<_>>(),
            "running": state.running.iter().map(|(op, r)| json!({"operation": op, "node": r.node, "cpus": r.cpus, "memory_mb": r.memory_mb})).collect::<Vec<_>>(),
        })
    }
}

/// What a job's task needs once the request that submitted it has been answered.
#[derive(Clone)]
pub(super) struct Runner {
    jobs: Arc<Jobs>,
    mars: Arc<Mars>,
    writer: mentis_record::write::Writer,
    window: Arc<mentis_ops::window::Window>,
    root: PathBuf,
    resume: super::dispatch::Resumer,
}

impl Runner {
    pub(super) fn of(shared: &Shared, writer: mentis_record::write::Writer) -> Runner {
        Runner {
            jobs: shared.jobs.clone(),
            mars: shared.mars.clone(),
            writer,
            window: shared.context.window.clone(),
            root: shared.mirror.brain().to_path_buf(),
            resume: super::dispatch::Resumer::of(shared),
        }
    }

    /// The nodes linked now that take jobs.
    fn nodes(&self) -> Vec<NodeJobs> {
        nodes_of(&self.mars)
    }

    /// Moves the queue: starts what has room, reports what no node can take.
    pub(super) fn pump(&self) {
        let decided = self.jobs.decide(&self.nodes());
        for (operation, why) in decided.unplaceable {
            say(&format!("job {operation}: {why}"));
            let end = JobEnd {
                result: "failed",
                summary: format!("The job was not run: {why}."),
                node: None,
                said: Value::Null,
            };
            self.report(operation, end);
        }
        for (operation, node, job) in decided.start {
            say(&format!("job {operation}: starting on node {node}"));
            let runner = self.clone();
            tokio::spawn(async move { runner.run(operation, node, job).await });
        }
    }

    async fn run(self, operation: String, node: String, job: Value) {
        let wall = job
            .get("wall_clock_s")
            .and_then(Value::as_u64)
            .unwrap_or(1800);
        let params = json!({
            "jobId": operation,
            "steps": job.get("steps"),
            "env": job.get("env"),
            "limits": {"wallClockSeconds": wall},
            "_meta": {crate::mars::node_jobs::JOB_META: {
                "workspace": job.get("workspace"),
                "artifacts": job.get("artifacts"),
                "records": job.get("records"),
            }},
        });
        let asked = self
            .mars
            .ask_job(&node, params, Duration::from_secs(wall) + ANSWER_GRACE)
            .await;
        if let Ok(Ok(result)) = &asked
            && let Some(why) = unreached(&node, &job, result)
        {
            say(&format!("job {operation}: {why}; placed again"));
            self.jobs.not_on(&operation, &node, why, job);
            self.pump();
            return;
        }
        let end = match asked {
            Ok(Ok(result)) => ended(&node, wall, result),
            Ok(Err(error)) => {
                let kind = error
                    .pointer("/data/mentis~1job")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let message = error
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("refused")
                    .to_owned();
                if matches!(kind, "busy" | "disk_floor") {
                    if self.jobs.turned_away(&operation, job.clone()) {
                        say(&format!(
                            "job {operation}: node {node} has no room now ({message}); tried again in {} s",
                            RETRY.as_secs()
                        ));
                        let runner = self.clone();
                        tokio::spawn(async move {
                            tokio::time::sleep(RETRY).await;
                            runner.pump();
                        });
                        return;
                    }
                    JobEnd {
                        result: "failed",
                        summary: format!(
                            "The job was not run: node {node} had no room {MOST_TRIES} times ({message})."
                        ),
                        node: Some(node.clone()),
                        said: error,
                    }
                } else if matches!(kind, "unplaceable" | "invalid") {
                    JobEnd {
                        result: "failed",
                        summary: format!("Node {node} refused the job: {message}."),
                        node: Some(node.clone()),
                        said: error,
                    }
                } else {
                    JobEnd {
                        result: "unknown",
                        summary: format!("Node {node} could not run the job: {message}."),
                        node: Some(node.clone()),
                        said: error,
                    }
                }
            }
            Err(words) => JobEnd {
                result: "unknown",
                summary: format!(
                    "The job's end is not known: {words}. Its processes are stopped with the node's link."
                ),
                node: Some(node.clone()),
                said: json!({"message": words}),
            },
        };
        self.jobs.ended(&operation);
        self.report(operation, end);
        self.pump();
    }

    /// Waits (on the writer's commits, not by polling) for the owner's answer to the question a
    /// held job's submission opened; queues the job if allowed, else reports it not run.
    pub(super) fn await_owner(
        &self,
        operation: String,
        expectation: Option<String>,
        job: Value,
        held: Value,
    ) {
        use crate::mars::permissions::{OwnerQuestionState, wait_for_owner_answer};
        let Some((opened, _)) = question_of(&held) else {
            say(&format!(
                "job {operation}: its permission question is unreadable; not run"
            ));
            self.jobs.unhold(&operation);
            self.report(
                operation,
                refused_end("its permission question could not be read"),
            );
            return;
        };
        let runner = self.clone();
        tokio::spawn(async move {
            let writer = runner.writer.clone();
            let waited = opened.clone();
            let state = tokio::task::spawn_blocking(move || {
                wait_for_owner_answer(&writer, &waited, OWNER_WAIT)
            })
            .await
            .unwrap_or_else(|_| Err("the wait panicked".into()));
            let state = match state {
                Ok(OwnerQuestionState::Open) => runner.retire(&held, "timed-out"),
                Err(_) => runner.retire(&held, "wait-failed"),
                answered => answered,
            };
            if !runner.jobs.unhold(&operation) {
                return; // the owner stopped its request: already retired and reported
            }
            match state {
                Ok(OwnerQuestionState::Answered { label, .. })
                    if label.eq_ignore_ascii_case(crate::jobs::ALLOW) =>
                {
                    say(&format!("job {operation}: the owner allowed it; queued"));
                    runner
                        .jobs
                        .enqueue_for(&operation, expectation.as_deref(), job, None);
                    runner.pump();
                }
                Ok(OwnerQuestionState::Answered { words, .. }) => runner.report(
                    operation,
                    refused_end(&owner_refusal_summary(words.as_deref())),
                ),
                Ok(OwnerQuestionState::Open) | Ok(OwnerQuestionState::Lapsed { .. }) => runner
                    .report(
                        operation,
                        refused_end("the owner did not answer its permission question in time"),
                    ),
                Ok(_) => runner.report(
                    operation,
                    refused_end("its permission question was closed without an answer"),
                ),
                Err(e) => runner.report(
                    operation,
                    refused_end(&format!("its permission question could not be read ({e})")),
                ),
            }
        });
    }

    /// Retires a held job's question (nothing will consume its answer), returning what became of
    /// it: an answer the owner committed first stands.
    fn retire(
        &self,
        held: &Value,
        reason: &str,
    ) -> Result<crate::mars::permissions::OwnerQuestionState, String> {
        let Some((opened, run)) = question_of(held) else {
            return Err("unreadable permission question".into());
        };
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0.0, |s| s.as_secs_f64());
        crate::mars::permissions::retire_owner_question(&self.writer, &opened, &run, now, reason)
    }

    /// [`Runner::retire`] off the async workers, then the job's report.
    fn retire_and_report(&self, operation: String, held: Value, reason: &'static str, end: JobEnd) {
        let runner = self.clone();
        tokio::spawn(async move {
            let r = runner.clone();
            let _ = tokio::task::spawn_blocking(move || r.retire(&held, reason)).await;
            runner.report(operation, end);
        });
    }

    /// Writes the report of `operation` and hands on the work it resumes.
    fn report(&self, operation: String, end: JobEnd) {
        let runner = self.clone();
        tokio::spawn(async move {
            let Ok(bundle) = runner.window.bundle() else {
                say(&format!(
                    "job {operation}: no render bundle, so its report was not written"
                ));
                return;
            };
            let (writer, window, root, op) = (
                runner.writer.clone(),
                runner.window.clone(),
                runner.root.clone(),
                operation.clone(),
            );
            let written = tokio::task::spawn_blocking(move || {
                writer.run(move |tx| {
                    let now = SystemTime::now()
                        .duration_since(UNIX_EPOCH)
                        .map_or(0.0, |s| s.as_secs_f64());
                    let mut next = super::door::new_id;
                    let token = || None;
                    let mut world = crate::turns::World {
                        now,
                        new_id: &mut next,
                        window: &window,
                        bundle: &bundle,
                        report_at: None,
                        token: &token,
                        offers: None,
                        exact: None,
                        job_nodes: None,
                    };
                    crate::jobs::report_job(tx, &root, &op, &end, &mut world)
                })
            })
            .await;
            match written {
                Ok(Ok(reported)) => {
                    if reported.answer.status != 200 {
                        say(&format!(
                            "job {operation}: its report was not taken: {}",
                            reported.answer.body.dumps()
                        ));
                    }
                    if let Some(asked) = reported.dispatch {
                        runner.resume.hand_off(runner.writer.clone(), asked);
                    }
                }
                Ok(Err(e)) => say(&format!(
                    "job {operation}: its report could not be written: {e}"
                )),
                Err(_) => say(&format!("job {operation}: the report job panicked")),
            }
        });
    }
}

/// A held job that was not run, and why.
fn refused_end(why: &str) -> JobEnd {
    JobEnd {
        result: "failed",
        summary: format!("The job was not run: {why}."),
        node: None,
        said: Value::Null,
    }
}

/// The question a held job's submission opened, and the run that asked it (`jobs.rs` `Held`).
fn question_of(
    held: &Value,
) -> Option<(
    crate::mars::permissions::OpenedQuestion,
    crate::mars::permissions::RunIdentity,
)> {
    let text = |v: &Value, k: &str| v.get(k).and_then(Value::as_str).map(str::to_owned);
    let opened = crate::mars::permissions::OpenedQuestion {
        form: text(held, "form")?,
        expectation: text(held, "expectation")?,
        requested: text(held, "requested")?,
    };
    let run = held.get("run")?;
    let run = crate::mars::permissions::RunIdentity {
        run: text(run, "run")?,
        at: run.get("at").and_then(Value::as_f64)?,
        actor: text(run, "actor")?,
        conversation: text(run, "conversation")?,
        turn: text(run, "turn")?,
        execution: text(run, "execution")?,
        runtime: text(run, "runtime")?,
    };
    Some((opened, run))
}

/// How a job MARS ran ended, in a verdict and a sentence.
pub fn ended(node: &str, wall: u64, result: Value) -> JobEnd {
    let outcome = result
        .get("outcome")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let seconds = result
        .get("durationMs")
        .and_then(Value::as_u64)
        .unwrap_or(0) as f64
        / 1000.0;
    let last = result
        .get("steps")
        .and_then(Value::as_array)
        .and_then(|s| s.last())
        .cloned()
        .unwrap_or(Value::Null);
    let step = last
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("its first step")
        .to_owned();
    let detail = result
        .get("detail")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let (verdict, summary) = match outcome.as_str() {
        "succeeded" => (
            "succeeded",
            format!("The job succeeded on node {node} in {seconds:.0} s."),
        ),
        "failed" => (
            "failed",
            if detail.is_empty() {
                format!(
                    "The job failed on node {node} at {step} (exit {}) after {seconds:.0} s.",
                    last.get("exitCode").unwrap_or(&Value::Null)
                )
            } else {
                format!("The job failed on node {node}: {detail}.")
            },
        ),
        "timed_out" => (
            "failed",
            format!(
                "The job was stopped on node {node} at its wall-clock limit of {wall} s, in {step}."
            ),
        ),
        "not_started" => (
            "failed",
            format!("The job did not start on node {node}: {detail}."),
        ),
        "cancelled" => (
            "unknown",
            format!("The job was cancelled on node {node} in {step}."),
        ),
        other => (
            "unknown",
            format!("Node {node} said the job ended as {other:?}."),
        ),
    };
    JobEnd {
        result: verdict,
        summary,
        node: Some(node.to_owned()),
        said: result,
    }
}

/// Where the owner reads the queue (`GET`).
pub const VIEW_PATH: &str = "/api/jobs";

/// The queue, what runs where, and what each linked node declares for jobs.
pub(super) fn view(shared: &Shared) -> Value {
    let mut view = shared.jobs.view();
    let nodes: Vec<Value> = shared
        .mars
        .linked()
        .iter()
        .filter_map(|id| {
            let facts = shared.mars.remote(id)?.facts()?;
            let jobs = NodeJobs::of(id, &facts)?;
            Some(
                json!({"node": jobs.node, "slots": jobs.slots, "cpus": jobs.cpus,
                        "memory_mb": jobs.memory_mb, "repos": jobs.repos,
                        "capabilities": jobs.capabilities, "build_differs": jobs.build_differs}),
            )
        })
        .collect();
    view["nodes"] = Value::Array(nodes);
    view
}

/// The jobs a run's answer asked for, now durable: queued and the queue moved.
pub(super) fn submit(shared: &Shared, writer: mentis_record::write::Writer, runs: Vec<Value>) {
    if runs.is_empty() {
        return;
    }
    for run in &runs {
        if let (Some(operation), Some(job)) =
            (run.get("operation").and_then(Value::as_str), run.get("job"))
        {
            let expectation = run.get("expectation").and_then(Value::as_str);
            match run.get("held") {
                Some(held) if held.is_object() => {
                    shared.jobs.hold(operation, expectation, held.clone());
                    Runner::of(shared, writer.clone()).await_owner(
                        operation.to_owned(),
                        expectation.map(str::to_owned),
                        job.clone(),
                        held.clone(),
                    );
                }
                _ => {
                    let forced_unplaceable = run
                        .get("forced_unplaceable")
                        .and_then(Value::as_str)
                        .map(str::to_owned);
                    shared
                        .jobs
                        .enqueue_for(operation, expectation, job.clone(), forced_unplaceable);
                }
            }
        }
    }
    Runner::of(shared, writer).pump();
}

/// The owner stopped `requests` (a request and the work under it): their queued jobs are not
/// run and are reported `unknown`; their running jobs are cancelled on their nodes, and each is
/// reported as its node says it ended.
pub(super) fn stop_requests(shared: &Shared, requests: &[String]) {
    if requests.is_empty() {
        return;
    }
    let (dropped, running) = shared.jobs.of_requests(requests);
    let held = shared.jobs.held_of_requests(requests);
    if !held.is_empty()
        && let Some(writer) = shared.writer()
    {
        let runner = Runner::of(shared, writer);
        for (operation, opened) in held {
            say(&format!(
                "job {operation}: its request was stopped while it waited for the owner; not run"
            ));
            runner.retire_and_report(
                operation,
                opened,
                "run-stopped",
                JobEnd {
                    result: "unknown",
                    summary: "The owner stopped this request while the job waited for permission, so it was not run.".into(),
                    node: None,
                    said: Value::Null,
                },
            );
        }
    }
    for (operation, node) in &running {
        say(&format!(
            "job {operation}: its request was stopped; cancelling it on node {node}"
        ));
        if !shared.mars.cancel_job(node, operation) {
            say(&format!(
                "job {operation}: node {node} is not linked to be told"
            ));
        }
    }
    if dropped.is_empty() {
        return;
    }
    let Some(writer) = shared.writer() else {
        say("jobs of a stopped request left the queue, but no writer reports them");
        return;
    };
    let runner = Runner::of(shared, writer);
    for operation in dropped {
        say(&format!(
            "job {operation}: its request was stopped before it started; not run"
        ));
        let end = JobEnd {
            result: "unknown",
            summary: "The owner stopped this request before the job started, so it was not run."
                .into(),
            node: None,
            said: Value::Null,
        };
        runner.report(operation, end);
    }
}

/// After a restart: each job armed within the longest wait and not yet reported was queued or
/// running in the process that ended, so its end will never be known; each is reported `unknown`
/// and its request resumes.
pub(super) fn recover(shared: &Shared, writer: mentis_record::write::Writer) {
    let runner = Runner::of(shared, writer.clone());
    tokio::spawn(async move {
        let root = runner.root.clone();
        let found = tokio::task::spawn_blocking(move || {
            writer.run(move |tx| crate::jobs::unreported_in(tx, &root))
        })
        .await;
        let operations = match found {
            Ok(Ok(found)) => found,
            Ok(Err(e)) => {
                say(&format!("jobs: the unreported jobs could not be read: {e}"));
                return;
            }
            Err(_) => return,
        };
        for operation in operations {
            say(&format!(
                "job {operation}: queued or running when this server last stopped; reported unknown"
            ));
            let end = JobEnd {
                result: "unknown",
                summary: "The server stopped while this job was queued or running, so its end is not known. Submit it again if it is still needed.".into(),
                node: None,
                said: Value::Null,
            };
            runner.report(operation, end);
        }
    });
}

/// How a refusal is told to the resumed run: the owner's own words when they left any, otherwise
/// the plain fact of the refusal.
fn owner_refusal_summary(words: Option<&str>) -> String {
    match words.map(str::trim).filter(|w| !w.is_empty()) {
        Some(words) => format!("the owner refused the steps it asked permission for: {words}"),
        None => "the owner refused the steps it asked permission for".into(),
    }
}

#[cfg(test)]
mod tests;
