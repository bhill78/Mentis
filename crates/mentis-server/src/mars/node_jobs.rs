//! A node's side of bounded build, test and verification jobs (`docs/node-jobs.md`).
//!
//! The server asks for a job as MARS's `_mars/job` with `_meta["mentis/job"]` saying what the job
//! needs from this node (a repository at a commit, artifacts to report); it never names a path
//! here. This node places it, as it applies the secret-file deny to a session (`node.rs`):
//!
//! - **Opt-in:** only a node started with `--job-root <dir>` takes jobs, and only repositories it
//!   declares (`--job-repo <name>=<source>`) are checked out for them.
//! - **Slots:** `--job-slots N` (default 1) jobs at once; each slot keeps its own workspace and
//!   build cache under the root (`slot-<k>/ws/<repo>`, `slot-<k>/target/<repo>`) and reuses them,
//!   as `/build` targets are reused, and a cache folder that outlives the checkout's `git clean`
//!   (`slot-<k>/cache/<repo>`, `MENTIS_JOB_CACHE`: a verification's virtual environment, say). The server never sends more than the node declares; a job
//!   that finds no free slot here is refused (`busy`) and the server queues it again.
//! - **Disk floor:** before a job starts, free space on the root's volume must be at least
//!   `--job-disk-floor-gb` (default 10). Below it, build caches and cache folders of idle slots are removed, oldest
//!   first, never an active slot's; still below it, the job is refused (`disk_floor`).
//! - **Workspace:** a job with a repository gets `git clone` (once per slot), `fetch`, a detached
//!   checkout of the commit and `clean` as its first steps; its own steps run in the checkout, at
//!   relative directories only. Its log goes to `logs/<job>.log` under the root.
//! - **Node places in argv:** a step's argument may name this node's own places for the job as
//!   `${CARGO_TARGET_DIR}`, `${MENTIS_JOB_CACHE}`, `${MENTIS_JOB_WORKSPACE}` or `${MENTIS_JOB_ID}`;
//!   the node writes its values in (its own paths, never the server's, never another variable).
//! - **Containment:** MARS runs the steps in the job's own process group (`_mars/job`), killed at
//!   the wall-clock limit, on cancel and when the link ends.
//!
//! The answer comes back with `result.node`: the slot, the log's place on this node, the size and
//! SHA-256 of each artifact the job declared (the bytes stay in the slot's workspace), and the text
//! of each small record it declared (a verification's result file: carried back whole).
//!
//! - **The node's own environment:** `--job-env NAME=<value>` (repeated) gives every job here a
//!   variable whose value is a place of this machine (an oracle interpreter, a fixture folder). The
//!   hello declares its NAME only, and the server reads it as the capability `env:NAME`, so a job
//!   that `requires` it is placed only where it is (distaccept E-11); here the node's value is the
//!   one the job gets, over any the job sent, and an argument may name it as `${NAME}`.
//!
//! The hello declares the node's `platform` (`<os>-<arch>` of this build, e.g. `windows-x86_64`),
//! so a job that must run on one platform (a required Windows check) is placed only there.

use std::collections::{BTreeMap, HashMap};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use serde_json::{Map, Value, json};

/// The request a job is asked with (MARS's own method).
pub const JOB_METHOD: &str = "_mars/job";
/// The `_meta` member that says what a job needs from the node.
pub const JOB_META: &str = "mentis/job";
/// The most artifacts a job may declare.
pub const MOST_ARTIFACTS: usize = 20;
/// The most records a job may declare, the most bytes of each, and of all together.
pub const MOST_RECORDS: usize = 4;
pub const RECORD_MOST_BYTES: u64 = 16 * 1024;
const RECORDS_MOST_BYTES: u64 = 48 * 1024;
/// Files larger than this are reported by size alone.
const MOST_HASHED: u64 = 256 * 1024 * 1024;
const GIB: u64 = 1024 * 1024 * 1024;

/// What `--job-*` declared.
#[derive(Debug, Clone, PartialEq)]
pub struct JobsConfig {
    pub root: PathBuf,
    pub slots: u32,
    pub cpus: u32,
    pub memory_mb: u64,
    pub disk_floor_gb: u64,
    /// Repository name -> where this node fetches it from (a URL or a path of this machine).
    pub repos: BTreeMap<String, String>,
    /// Variable -> its value on this machine, given to every job here (`--job-env`).
    pub env: BTreeMap<String, String>,
}

/// The most variables a node gives its jobs.
pub const ENV_MOST: usize = 32;

/// Whether `name` is a variable a node may give its jobs: a plain upper-case name, not one of the
/// places the node sets itself ([`ARGV_PLACES`]).
fn env_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && !name.starts_with(|c: char| c.is_ascii_digit())
        && name
            .chars()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
        && !ARGV_PLACES.contains(&name)
}

/// Whether `name` is a plain name: a job id, a repository name.
fn plain(name: &str, longest: usize) -> bool {
    !name.is_empty()
        && name.len() <= longest
        && !name.starts_with(['.', '-'])
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

fn number<T: std::str::FromStr>(
    flag: &str,
    value: Option<&String>,
    default: T,
) -> Result<T, String> {
    match value {
        None => Ok(default),
        Some(v) => v
            .parse::<T>()
            .map_err(|_| format!("{flag} {v} is not a whole number")),
    }
}

impl JobsConfig {
    /// The `--job-*` flags, or `None` where no `--job-root` was given (the node takes no jobs).
    pub fn from_flags(named: &HashMap<&str, Vec<String>>) -> Result<Option<JobsConfig>, String> {
        let one = |flag: &str| named.get(flag).and_then(|values| values.last());
        let Some(root) = one("--job-root") else {
            if named.keys().any(|flag| flag.starts_with("--job-")) {
                return Err(
                    "--job-slots, --job-repo and the other --job- flags need --job-root".into(),
                );
            }
            return Ok(None);
        };
        let root = PathBuf::from(root);
        if !root.is_absolute() {
            return Err(format!(
                "--job-root {} is not an absolute path",
                root.display()
            ));
        }
        let cpus_here = std::thread::available_parallelism().map_or(1, |n| n.get() as u32);
        let slots: u32 = number("--job-slots", one("--job-slots"), 1)?;
        let cpus: u32 = number("--job-cpus", one("--job-cpus"), cpus_here)?;
        if slots == 0 || slots > 16 || cpus == 0 {
            return Err("--job-slots is 1 to 16 and --job-cpus at least 1".into());
        }
        let mut repos = BTreeMap::new();
        for given in named.get("--job-repo").into_iter().flatten() {
            let Some((name, source)) = given.split_once('=') else {
                return Err(format!("--job-repo {given} is not <name>=<source>"));
            };
            if !plain(name, 64) || source.is_empty() || source.starts_with('-') {
                return Err(format!(
                    "--job-repo {given}: a plain name and a source are needed"
                ));
            }
            repos.insert(name.to_owned(), source.to_owned());
        }
        let mut env = BTreeMap::new();
        for given in named.get("--job-env").into_iter().flatten() {
            let Some((name, value)) = given.split_once('=') else {
                return Err(format!("--job-env {given} is not <NAME>=<value>"));
            };
            if !env_name(name) || value.is_empty() || value.contains('\0') {
                return Err(format!(
                    "--job-env {given}: an upper-case variable name (not one the node sets \
                     itself: {}) and a value are needed",
                    ARGV_PLACES.join(", ")
                ));
            }
            env.insert(name.to_owned(), value.to_owned());
        }
        if env.len() > ENV_MOST {
            return Err(format!("a node gives its jobs at most {ENV_MOST} variables"));
        }
        Ok(Some(JobsConfig {
            root,
            slots,
            cpus,
            memory_mb: number("--job-memory-mb", one("--job-memory-mb"), 0)?,
            disk_floor_gb: number("--job-disk-floor-gb", one("--job-disk-floor-gb"), 10)?,
            repos,
            env,
        }))
    }

    /// What the node's hello says of its jobs: capacity and repository names, never a path.
    pub fn facts(&self) -> Value {
        json!({
            "slots": self.slots,
            "cpus": self.cpus,
            "memoryMb": self.memory_mb,
            "diskFloorGb": self.disk_floor_gb,
            "repos": self.repos.keys().collect::<Vec<_>>(),
            "env": self.env.keys().collect::<Vec<_>>(),
            "platform": platform(),
        })
    }
}

/// This build's platform, `<os>-<arch>` (`windows-x86_64`, `linux-x86_64`, `macos-aarch64`).
pub fn platform() -> String {
    format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH)
}

/// What to do with a line from the server.
pub enum Placed {
    /// Not a job: on to MARS byte for byte.
    Pass(Vec<u8>),
    /// A job placed here: on to MARS as rewritten.
    Forward(Vec<u8>),
    /// Refused here: this answer goes back to the server, and nothing to MARS.
    Answer(Vec<u8>),
}

struct Taken {
    slot: usize,
    job: String,
    workspace: Option<PathBuf>,
    log: PathBuf,
    artifacts: Vec<String>,
    records: Vec<String>,
}

/// What reads the free space of a volume.
type FreeSpace = dyn Fn(&Path) -> Result<u64, String> + Send + Sync;

/// One link's jobs: which slot each holds, by the server's request id.
#[derive(Clone)]
pub struct Placer {
    config: Arc<JobsConfig>,
    slots: Arc<Mutex<Vec<Option<String>>>>,
    taken: Arc<Mutex<HashMap<String, Taken>>>,
    /// Free space on the root's volume (a test may say otherwise).
    free: Arc<FreeSpace>,
    /// Set while the node installs an update: no new job is taken (`node_update.rs`).
    draining: Arc<std::sync::atomic::AtomicBool>,
}

/// An error answer to request `id`, with the kind the server reads.
fn refusal(id: &Value, kind: &str, message: &str) -> Vec<u8> {
    let mut line = json!({"jsonrpc": "2.0", "id": id, "error": {
        "code": -32603, "message": message, "data": {"mars": {"kind": kind}, "mentis/job": kind},
    }})
    .to_string()
    .into_bytes();
    line.push(b'\n');
    line
}

/// `rel` under `base`, or `None` when it would leave it.
fn within(base: &Path, rel: &str) -> Option<PathBuf> {
    let rel = Path::new(rel);
    if rel.is_absolute() || rel.has_root() {
        return None;
    }
    let mut out = base.to_path_buf();
    for part in rel.components() {
        match part {
            Component::Normal(p) => out.push(p),
            Component::CurDir => {}
            _ => return None,
        }
    }
    Some(out)
}

/// The folders of a slot that hold caches: what the disk floor may remove from an idle slot.
const CACHE_KINDS: [&str; 2] = ["target", "cache"];

/// The variables a step's argument may name (`${NAME}`): the node's own places for this job.
pub const ARGV_PLACES: [&str; 4] = [
    "CARGO_TARGET_DIR",
    "MENTIS_JOB_CACHE",
    "MENTIS_JOB_WORKSPACE",
    "MENTIS_JOB_ID",
];

/// The step that says whether the node's source holds the job's commit (distaccept E-9): the job
/// failing there was never run on its own steps, and the server places it on another node.
pub const REACH_STEP: &str = "workspace: commit reachable";

/// `arg` with each `${NAME}` of `places` (the node's own places, [`ARGV_PLACES`], and the variables
/// it gives its jobs) replaced by the node's value; anything else as it is.
fn placed_arg(arg: &str, places: &Map<String, Value>) -> String {
    let mut out = arg.to_owned();
    for (name, value) in places {
        if let Some(value) = value.as_str() {
            out = out.replace(&format!("${{{name}}}"), value);
        }
    }
    out
}

fn step(name: &str, argv: &[&str], cwd: &Path) -> Value {
    json!({"name": name, "argv": argv, "cwd": cwd.display().to_string()})
}

impl Placer {
    pub fn new(config: JobsConfig) -> Placer {
        let slots = config.slots as usize;
        Placer {
            config: Arc::new(config),
            slots: Arc::new(Mutex::new(vec![None; slots])),
            taken: Arc::new(Mutex::new(HashMap::new())),
            free: Arc::new(crate::source_service::free_space),
            draining: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        }
    }

    /// Take no new job from now on (the node is updating); the jobs held run to their end.
    pub fn drain(&self) {
        self.draining
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }

    /// How many jobs this link holds now.
    pub fn active(&self) -> usize {
        self.taken
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .len()
    }

    #[cfg(test)]
    fn with_free(
        mut self,
        free: impl Fn(&Path) -> Result<u64, String> + Send + Sync + 'static,
    ) -> Placer {
        self.free = Arc::new(free);
        self
    }

    fn slot_dir(&self, slot: usize) -> PathBuf {
        self.config.root.join(format!("slot-{slot}"))
    }

    /// Keeps the disk floor: idle slots' build caches and cache folders go, oldest first, until
    /// it holds; then finished jobs' logs, oldest first (a report names its log but never reads
    /// it back, and nothing else prunes `logs/`). Never a running job's cache or log.
    fn keep_floor(&self, running: &[Option<String>]) -> Result<(), String> {
        let active: Vec<bool> = running.iter().map(Option::is_some).collect();
        let floor = self.config.disk_floor_gb.saturating_mul(GIB);
        let free = || (self.free)(&self.config.root);
        if free()? >= floor {
            return Ok(());
        }
        let mut idle: Vec<(std::time::SystemTime, PathBuf)> = Vec::new();
        for (slot, busy) in active.iter().enumerate() {
            if *busy {
                continue;
            }
            for kind in CACHE_KINDS {
                let Ok(caches) = std::fs::read_dir(self.slot_dir(slot).join(kind)) else {
                    continue;
                };
                for cache in caches.flatten() {
                    let modified = cache
                        .metadata()
                        .and_then(|m| m.modified())
                        .unwrap_or(std::time::UNIX_EPOCH);
                    idle.push((modified, cache.path()));
                }
            }
        }
        idle.sort();
        for (_, cache) in idle {
            crate::front::say(&format!(
                "node: below the job disk floor; removing the idle build cache {}",
                cache.display()
            ));
            let _ = std::fs::remove_dir_all(&cache);
            if free()? >= floor {
                return Ok(());
            }
        }
        let mut logs: Vec<(std::time::SystemTime, PathBuf)> = Vec::new();
        if let Ok(entries) = std::fs::read_dir(self.config.root.join("logs")) {
            for entry in entries.flatten() {
                let path = entry.path();
                let running_here = path
                    .file_stem()
                    .and_then(|stem| stem.to_str())
                    .is_some_and(|stem| running.iter().flatten().any(|job| job == stem));
                if running_here || !entry.file_type().is_ok_and(|t| t.is_file()) {
                    continue;
                }
                let modified = entry
                    .metadata()
                    .and_then(|m| m.modified())
                    .unwrap_or(std::time::UNIX_EPOCH);
                logs.push((modified, path));
            }
        }
        logs.sort();
        for (_, log) in logs {
            crate::front::say(&format!(
                "node: below the job disk floor; removing the finished job's log {}",
                log.display()
            ));
            let _ = std::fs::remove_file(&log);
            if free()? >= floor {
                return Ok(());
            }
        }
        let have = free()?;
        (have >= floor).then_some(()).ok_or_else(|| {
            format!(
                "{:.1} GiB free where jobs run, under this node's floor of {} GiB, with no idle build cache or finished job's log left to remove",
                have as f64 / GIB as f64,
                self.config.disk_floor_gb
            )
        })
    }

    /// A line from the server: a job is placed here (or refused), anything else passes.
    pub async fn apply(&self, line: Vec<u8>) -> Placed {
        if !line
            .windows(JOB_METHOD.len())
            .any(|part| part == JOB_METHOD.as_bytes())
        {
            return Placed::Pass(line);
        }
        let Ok(message) = serde_json::from_slice::<Value>(&line) else {
            return Placed::Pass(line);
        };
        if message.get("method").and_then(Value::as_str) != Some(JOB_METHOD) {
            return Placed::Pass(line);
        }
        let id = message.get("id").cloned().unwrap_or(Value::Null);
        if self.draining.load(std::sync::atomic::Ordering::SeqCst) {
            let why = "this node is installing its server's release and takes no new job";
            crate::front::say(&format!("node: a job was refused here (unplaceable): {why}"));
            return Placed::Answer(refusal(&id, "unplaceable", why));
        }
        let this = self.clone();
        let placed = tokio::task::spawn_blocking(move || this.place(message)).await;
        match placed {
            Ok(Ok(sent)) => Placed::Forward(sent),
            Ok(Err((kind, why))) => {
                crate::front::say(&format!("node: a job was refused here ({kind}): {why}"));
                Placed::Answer(refusal(&id, kind, &why))
            }
            Err(e) => Placed::Answer(refusal(
                &id,
                "protocol_error",
                &format!("the job could not be placed: {e}"),
            )),
        }
    }

    fn place(&self, mut message: Value) -> Result<Vec<u8>, (&'static str, String)> {
        let bad = |why: String| ("invalid", why);
        let params = message
            .get_mut("params")
            .and_then(Value::as_object_mut)
            .ok_or_else(|| bad("a job's params are an object".into()))?;
        let wants = params
            .get("_meta")
            .and_then(|m| m.get(JOB_META))
            .cloned()
            .ok_or_else(|| {
                bad("this node runs only jobs it places itself (_meta mentis/job)".into())
            })?;
        let job = params
            .get("jobId")
            .and_then(Value::as_str)
            .filter(|j| plain(j, 128))
            .ok_or_else(|| bad("the jobId is no plain name".into()))?
            .to_owned();
        let repo = match wants.pointer("/workspace/repo") {
            None | Some(Value::Null) => None,
            Some(Value::String(name)) => {
                let source = self.config.repos.get(name).ok_or_else(|| {
                    (
                        "unplaceable",
                        format!("this node declares no repository {name}"),
                    )
                })?;
                let commit = wants
                    .pointer("/workspace/commit")
                    .and_then(Value::as_str)
                    .filter(|c| {
                        (7..=40).contains(&c.len()) && c.chars().all(|ch| ch.is_ascii_hexdigit())
                    })
                    .ok_or_else(|| bad("the workspace commit is no hex commit id".into()))?;
                Some((name.clone(), source.clone(), commit.to_owned()))
            }
            Some(_) => return Err(bad("workspace.repo is a name".into())),
        };
        let artifacts: Vec<String> = match wants.get("artifacts") {
            None | Some(Value::Null) => vec![],
            Some(Value::Array(a))
                if a.len() <= MOST_ARTIFACTS && a.iter().all(Value::is_string) =>
            {
                a.iter()
                    .filter_map(|v| v.as_str().map(str::to_owned))
                    .collect()
            }
            Some(_) => {
                return Err(bad(format!(
                    "artifacts are at most {MOST_ARTIFACTS} relative paths"
                )));
            }
        };
        let records: Vec<String> = match wants.get("records") {
            None | Some(Value::Null) => vec![],
            Some(Value::Array(a)) if a.len() <= MOST_RECORDS && a.iter().all(Value::is_string) => a
                .iter()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect(),
            Some(_) => {
                return Err(bad(format!(
                    "records are at most {MOST_RECORDS} relative paths"
                )));
            }
        };
        // A slot, and the floor, under the one lock: two jobs never take the same slot.
        let slot = {
            let mut slots = self.slots.lock().unwrap_or_else(PoisonError::into_inner);
            let Some(slot) = slots.iter().position(Option::is_none) else {
                return Err((
                    "busy",
                    format!("all {} job slots of this node are in use", slots.len()),
                ));
            };
            std::fs::create_dir_all(&self.config.root).map_err(|e| {
                (
                    "protocol_error",
                    format!("the job root cannot be made: {e}"),
                )
            })?;
            self.keep_floor(&slots)
                .map_err(|why| ("disk_floor", why))?;
            slots[slot] = Some(job.clone());
            slot
        };
        let free_slot = |why: (&'static str, String)| {
            self.slots.lock().unwrap_or_else(PoisonError::into_inner)[slot] = None;
            why
        };
        let base = self.slot_dir(slot);
        let mut steps: Vec<Value> = Vec::new();
        let mut env = params
            .get("env")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        // The node's own variables (`--job-env`): places of this machine, over whatever the job
        // sent for the same name (a server's path is never right here; distaccept E-11).
        for (name, value) in &self.config.env {
            env.insert(name.clone(), json!(value));
        }
        let work = match &repo {
            Some((name, source, commit)) => {
                let checkouts = base.join("ws");
                let ws = checkouts.join(name);
                std::fs::create_dir_all(&checkouts).map_err(|e| {
                    free_slot((
                        "protocol_error",
                        format!("the workspace cannot be made: {e}"),
                    ))
                })?;
                // Only keep a checkout whose recorded source matches what the node declares NOW.
                // Redeclaring `--job-repo` (A -> B) resets the checkout so objects retained from A
                // can never satisfy `workspace: commit reachable` or checkout under B (B4c).
                let marker = checkouts.join(format!(".{name}.source"));
                let kept = ws.join(".git").exists()
                    && std::fs::read_to_string(&marker).ok().as_deref() == Some(source.as_str());
                if !kept {
                    remove_tree(&ws).map_err(|e| {
                        free_slot((
                            "protocol_error",
                            format!("the workspace cannot be reset: {e}"),
                        ))
                    })?;
                    std::fs::write(&marker, source.as_bytes()).map_err(|e| {
                        free_slot((
                            "protocol_error",
                            format!("the workspace source cannot be recorded: {e}"),
                        ))
                    })?;
                    let to = ws.display().to_string();
                    steps.push(step(
                        "workspace: clone",
                        &[
                            "git",
                            "clone",
                            "--quiet",
                            "--no-checkout",
                            "--",
                            source,
                            &to,
                        ],
                        &checkouts,
                    ));
                }
                // From the source the node declares NOW, never a remembered `origin` URL.
                steps.push(step(
                    "workspace: fetch",
                    &[
                        "git",
                        "fetch",
                        "--quiet",
                        "--force",
                        "--prune",
                        "--tags",
                        "--",
                        source,
                        "+refs/heads/*:refs/remotes/origin/*",
                    ],
                    &ws,
                ));
                // Whether this node's source has the commit at all: when it has not, the server
                // places the job on another node that declares the repository (distaccept E-9).
                let wanted = format!("{commit}^{{commit}}");
                steps.push(step(REACH_STEP, &["git", "cat-file", "-e", &wanted], &ws));
                steps.push(step(
                    "workspace: checkout",
                    &[
                        "git",
                        "-c",
                        "advice.detachedHead=false",
                        "checkout",
                        "--quiet",
                        "--force",
                        "--detach",
                        commit,
                    ],
                    &ws,
                ));
                steps.push(step("workspace: clean", &["git", "clean", "-fdxq"], &ws));
                let target = base.join("target").join(name);
                env.insert(
                    "CARGO_TARGET_DIR".into(),
                    json!(target.display().to_string()),
                );
                Some(ws)
            }
            None => None,
        };
        let here = match &work {
            Some(ws) => ws.clone(),
            None => {
                let scratch = base.join("scratch");
                std::fs::create_dir_all(&scratch).map_err(|e| {
                    free_slot((
                        "protocol_error",
                        format!("the scratch directory cannot be made: {e}"),
                    ))
                })?;
                scratch
            }
        };
        let cache = base.join("cache").join(match &repo {
            Some((name, _, _)) => name.as_str(),
            None => "scratch",
        });
        std::fs::create_dir_all(&cache).map_err(|e| {
            free_slot((
                "protocol_error",
                format!("the cache folder cannot be made: {e}"),
            ))
        })?;
        env.insert(
            "MENTIS_JOB_CACHE".into(),
            json!(cache.display().to_string()),
        );
        env.insert("MENTIS_JOB_ID".into(), json!(job));
        env.insert(
            "MENTIS_JOB_WORKSPACE".into(),
            json!(here.display().to_string()),
        );
        // The node's own places, the only values a `${NAME}` argument can take (never the env the
        // job asked for: a job without a checkout has no build cache of this node's to name).
        let places: Map<String, Value> = ARGV_PLACES
            .iter()
            .filter(|name| repo.is_some() || **name != "CARGO_TARGET_DIR")
            .map(|name| (*name).to_owned())
            .chain(self.config.env.keys().cloned())
            .filter_map(|name| env.get(&name).cloned().map(|v| (name, v)))
            .collect();
        let given = params
            .get("steps")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        for (i, mut asked) in given.into_iter().enumerate() {
            let rel = asked
                .get("cwd")
                .and_then(Value::as_str)
                .unwrap_or(".")
                .to_owned();
            let cwd = within(&here, &rel).ok_or_else(|| {
                free_slot(bad(format!(
                    "steps[{i}].cwd {rel} leaves the job's workspace"
                )))
            })?;
            if let Some(step) = asked.as_object_mut() {
                step.insert("cwd".into(), json!(cwd.display().to_string()));
                if let Some(Value::Array(argv)) = step.get_mut("argv") {
                    for arg in argv.iter_mut() {
                        if let Value::String(text) = arg
                            && text.contains("${")
                        {
                            *text = placed_arg(text, &places);
                        }
                    }
                }
            }
            steps.push(asked);
        }
        let log = self.config.root.join("logs").join(format!("{job}.log"));
        params.insert("steps".into(), Value::Array(steps));
        params.insert("env".into(), Value::Object(env));
        params.insert("logFile".into(), json!(log.display().to_string()));
        params.remove("_meta");
        let key = message.get("id").map(Value::to_string).unwrap_or_default();
        self.taken
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(
                key,
                Taken {
                    slot,
                    job,
                    workspace: work.or(Some(here)),
                    log,
                    artifacts,
                    records,
                },
            );
        let mut sent = message.to_string().into_bytes();
        sent.push(b'\n');
        Ok(sent)
    }

    /// A line from MARS: the answer to a job placed here frees its slot and says where it ran.
    pub async fn answer(&self, line: Vec<u8>) -> Vec<u8> {
        if self
            .taken
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_empty()
        {
            return line;
        }
        let Ok(mut message) = serde_json::from_slice::<Value>(&line) else {
            return line;
        };
        if message.get("method").is_some() {
            return line;
        }
        let Some(taken) = message.get("id").and_then(|id| {
            self.taken
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .remove(&id.to_string())
        }) else {
            return line;
        };
        let (slot, job) = (taken.slot, taken.job.clone());
        let reported = tokio::task::spawn_blocking(move || report(&taken))
            .await
            .unwrap_or(Value::Null);
        {
            let mut slots = self.slots.lock().unwrap_or_else(PoisonError::into_inner);
            if slots
                .get(slot)
                .is_some_and(|held| held.as_deref() == Some(job.as_str()))
            {
                slots[slot] = None;
            }
        }
        if let Some(result) = message.get_mut("result").and_then(Value::as_object_mut) {
            result.insert("node".into(), reported);
        } else if let Some(error) = message.get_mut("error").and_then(Value::as_object_mut) {
            let data = error
                .entry("data")
                .or_insert_with(|| Value::Object(Map::new()));
            if let Some(data) = data.as_object_mut() {
                data.insert("node".into(), reported);
            }
        }
        let mut sent = message.to_string().into_bytes();
        sent.push(b'\n');
        sent
    }
}

/// Remove a slot checkout before cloning it fresh, clearing Windows read-only attributes on
/// `.git/objects` so a packed repository is actually removed rather than silently kept.
fn remove_tree(path: &Path) -> std::io::Result<()> {
    match std::fs::symlink_metadata(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
        Ok(_) => {}
    }
    if std::fs::remove_dir_all(path).is_ok() {
        return Ok(());
    }
    clear_readonly(path);
    std::fs::remove_dir_all(path)
}

fn clear_readonly(path: &Path) {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return;
    };
    if meta.file_type().is_symlink() {
        return;
    }
    let mut perms = meta.permissions();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = perms.mode();
        let need = if meta.is_dir() { 0o700 } else { 0o200 };
        if mode & need != need {
            perms.set_mode(mode | need);
            let _ = std::fs::set_permissions(path, perms);
        }
    }
    #[cfg(not(unix))]
    if perms.readonly() {
        #[allow(clippy::permissions_set_readonly_false)]
        perms.set_readonly(false);
        let _ = std::fs::set_permissions(path, perms);
    }
    if meta.is_dir()
        && let Ok(entries) = std::fs::read_dir(path)
    {
        for entry in entries.flatten() {
            clear_readonly(&entry.path());
        }
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Where a job ran and what it left: the slot, the log, each declared artifact's size and digest.
fn report(taken: &Taken) -> Value {
    use sha2::Digest;
    let mut artifacts = Vec::new();
    for rel in &taken.artifacts {
        let found = taken.workspace.as_ref().and_then(|ws| within(ws, rel));
        let Some(path) = found else {
            artifacts.push(json!({"path": rel, "missing": "the path leaves the job's workspace"}));
            continue;
        };
        match std::fs::metadata(&path) {
            Ok(meta) if meta.is_file() => {
                let mut entry = json!({"path": rel, "bytes": meta.len()});
                if meta.len() <= MOST_HASHED
                    && let Ok(mut file) = std::fs::File::open(&path)
                {
                    let mut hasher = sha2::Sha256::new();
                    let mut buf = vec![0u8; 64 * 1024];
                    let read_all = loop {
                        match std::io::Read::read(&mut file, &mut buf) {
                            Ok(0) => break true,
                            Ok(n) => hasher.update(&buf[..n]),
                            Err(_) => break false,
                        }
                    };
                    if read_all {
                        entry["sha256"] = json!(hex(&hasher.finalize()));
                    }
                }
                artifacts.push(entry);
            }
            Ok(_) => artifacts.push(json!({"path": rel, "missing": "not a file"})),
            Err(_) => artifacts.push(json!({"path": rel, "missing": "not found"})),
        }
    }
    json!({
        "slot": taken.slot,
        "log": taken.log.display().to_string(),
        "workspace": taken.workspace.as_ref().map(|w| w.display().to_string()),
        "artifacts": artifacts,
        "records": records(taken),
    })
}

/// Each declared record carried back: its text when it is a UTF-8 file of at most
/// `RECORD_MOST_BYTES` (and all of them together at most `RECORDS_MOST_BYTES`), else why not.
fn records(taken: &Taken) -> Vec<Value> {
    use sha2::Digest;
    let mut carried = 0u64;
    let mut out = Vec::new();
    for rel in &taken.records {
        let Some(path) = taken.workspace.as_ref().and_then(|ws| within(ws, rel)) else {
            out.push(json!({"path": rel, "missing": "the path leaves the job's workspace"}));
            continue;
        };
        let size = match std::fs::metadata(&path) {
            Ok(meta) if meta.is_file() => meta.len(),
            Ok(_) => {
                out.push(json!({"path": rel, "missing": "not a file"}));
                continue;
            }
            Err(_) => {
                out.push(json!({"path": rel, "missing": "not found"}));
                continue;
            }
        };
        if size > RECORD_MOST_BYTES || carried + size > RECORDS_MOST_BYTES {
            let why = format!(
                "larger than a record is carried ({RECORD_MOST_BYTES} bytes each, \
                 {RECORDS_MOST_BYTES} together)"
            );
            out.push(json!({"path": rel, "bytes": size, "missing": why}));
            continue;
        }
        match std::fs::read(&path).map(String::from_utf8) {
            Ok(Ok(text)) => {
                carried += text.len() as u64;
                out.push(json!({
                    "path": rel,
                    "bytes": text.len(),
                    "sha256": hex(&sha2::Sha256::digest(text.as_bytes())),
                    "text": text,
                }));
            }
            Ok(Err(_)) => {
                out.push(json!({"path": rel, "bytes": size, "missing": "not UTF-8 text"}))
            }
            Err(_) => out.push(json!({"path": rel, "missing": "could not be read"})),
        }
    }
    out
}

#[cfg(test)]
mod tests;
