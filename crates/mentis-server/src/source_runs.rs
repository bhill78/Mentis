//! Process-local progress for long Source plans and sweeps.
//!
//! One explicit owner request starts one thread immediately; there is no queue, timer, resumption,
//! or idle polling. A collection has at most one running operation. Ended draft/new-source runs
//! expire after one hour and are capped at sixteen, matching the existing UI contract.

use std::collections::BTreeMap;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::Value as Json;

pub const EPHEMERAL_TTL_S: f64 = 60.0 * 60.0;
pub const EPHEMERAL_CAP: usize = 16;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Failure {
    Cancelled(String),
    Refused(String),
    Failed(String),
}

impl Failure {
    fn state(&self) -> &'static str {
        match self {
            Self::Cancelled(_) => "cancelled",
            Self::Refused(_) => "refused",
            Self::Failed(_) => "failed",
        }
    }

    fn kind(&self) -> &'static str {
        match self {
            Self::Cancelled(_) => "Cancelled",
            Self::Refused(_) => "Refused",
            Self::Failed(_) => "Error",
        }
    }

    fn detail(&self) -> &str {
        match self {
            Self::Cancelled(value) | Self::Refused(value) | Self::Failed(value) => value,
        }
    }
}

#[derive(Debug)]
struct State {
    state: &'static str,
    files: u64,
    bytes: u64,
    current: Option<String>,
    ended_at: Option<f64>,
    result: Option<Json>,
    failure: Option<String>,
    failure_kind: Option<String>,
    cancel: bool,
}

#[derive(Debug)]
struct Run {
    id: String,
    key: String,
    kind: String,
    started_by: Option<String>,
    started_at: f64,
    state: Mutex<State>,
    ended: Condvar,
}

#[derive(Clone, Debug)]
pub struct Progress(Arc<Run>);

impl Progress {
    pub fn folder(&self, relative: &str) {
        self.0
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .current = Some(if relative.is_empty() { "." } else { relative }.into());
    }

    pub fn read(&self, bytes: usize) {
        let mut state = self
            .0
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.files = state.files.saturating_add(1);
        state.bytes = state.bytes.saturating_add(bytes as u64);
    }

    pub fn check(&self) -> Result<(), Failure> {
        if self
            .0
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .cancel
        {
            Err(Failure::Cancelled(
                "cancelled by the owner before anything was recorded".into(),
            ))
        } else {
            Ok(())
        }
    }
}

impl crate::source_filesystem::SurveyProgress for Progress {
    fn folder(&self, relative: &str) {
        Self::folder(self, relative);
    }

    fn read(&self, bytes: usize) {
        Self::read(self, bytes);
    }

    fn check(&self) -> Result<(), String> {
        Self::check(self).map_err(|failure| failure.detail().into())
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Limits {
    pub ephemeral_ttl_s: f64,
    pub ephemeral: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            ephemeral_ttl_s: EPHEMERAL_TTL_S,
            ephemeral: EPHEMERAL_CAP,
        }
    }
}

#[derive(Debug)]
pub struct Runs {
    limits: Limits,
    runs: Mutex<BTreeMap<(String, String), Arc<Run>>>,
}

fn now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |value| value.as_secs_f64())
}

fn ephemeral(key: &str) -> bool {
    key.starts_with("new-") || key.starts_with("draft-")
}

fn view(run: &Run) -> Json {
    let state = run
        .state
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    serde_json::json!({
        "run": run.id, "key": run.key, "kind": run.kind,
        "state": state.state, "started_by": run.started_by,
        "progress": {"files": state.files, "bytes": state.bytes, "current": state.current},
        "started_at": run.started_at, "ended_at": state.ended_at,
        "result": state.result, "failure": state.failure,
        "failure_kind": state.failure_kind, "cancel_requested": state.cancel
    })
}

impl Runs {
    pub fn new(limits: Limits) -> Result<Self, String> {
        if !limits.ephemeral_ttl_s.is_finite()
            || limits.ephemeral_ttl_s <= 0.0
            || limits.ephemeral == 0
        {
            return Err("Source run bounds must be positive and finite".into());
        }
        Ok(Self {
            limits,
            runs: Mutex::new(BTreeMap::new()),
        })
    }

    pub fn production() -> Self {
        Self::new(Limits::default()).expect("fixed Source run limits are valid")
    }

    fn prune(
        &self,
        runs: &mut BTreeMap<(String, String), Arc<Run>>,
        at: f64,
        reserve_ephemeral: usize,
    ) {
        runs.retain(|(_, key), run| {
            if !ephemeral(key) {
                return true;
            }
            let state = run
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            state.state == "running"
                || state
                    .ended_at
                    .is_none_or(|ended| at - ended <= self.limits.ephemeral_ttl_s)
        });
        let mut ended = runs
            .iter()
            .filter_map(|(key @ (_, name), run)| {
                if !ephemeral(name) {
                    return None;
                }
                let state = run
                    .state
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                (state.state != "running")
                    .then_some((key.clone(), state.ended_at.unwrap_or_default()))
            })
            .collect::<Vec<_>>();
        ended.sort_by(|a, b| a.1.total_cmp(&b.1));
        let keep = self.limits.ephemeral.saturating_sub(reserve_ephemeral);
        let remove = ended.len().saturating_sub(keep);
        for (key, _) in ended.into_iter().take(remove) {
            runs.remove(&key);
        }
    }

    pub fn start<F>(
        &self,
        corpus: &str,
        key: &str,
        kind: &str,
        started_by: Option<&str>,
        work: F,
    ) -> Result<Json, String>
    where
        F: FnOnce(Progress) -> Result<Json, Failure> + Send + 'static,
    {
        let at = now();
        let run = {
            let mut runs = self
                .runs
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            self.prune(&mut runs, at, usize::from(ephemeral(key)));
            if let Some(existing) = runs.get(&(corpus.into(), key.into()))
                && existing
                    .state
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .state
                    == "running"
            {
                return Err(format!(
                    "a {} is already running for this collection; wait for it or cancel it",
                    existing.kind
                ));
            }
            let run = Arc::new(Run {
                id: format!(
                    "run-{}",
                    crate::mars::links::random_hex(6).map_err(|error| error.to_string())?
                ),
                key: key.into(),
                kind: kind.into(),
                started_by: started_by.map(str::to_owned),
                started_at: at,
                state: Mutex::new(State {
                    state: "running",
                    files: 0,
                    bytes: 0,
                    current: None,
                    ended_at: None,
                    result: None,
                    failure: None,
                    failure_kind: None,
                    cancel: false,
                }),
                ended: Condvar::new(),
            });
            runs.insert((corpus.into(), key.into()), run.clone());
            run
        };
        let initial = view(&run);
        std::thread::Builder::new()
            .name(format!("source-{kind}-{key}"))
            .spawn({
                let run = run.clone();
                move || {
                    let outcome = catch_unwind(AssertUnwindSafe(|| work(Progress(run.clone()))));
                    let ended_at = now();
                    let mut state = run
                        .state
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    match outcome {
                        Ok(Ok(result)) => {
                            state.state = "done";
                            state.result = Some(result);
                        }
                        Ok(Err(failure)) => {
                            state.state = failure.state();
                            state.failure = Some(failure.detail().into());
                            state.failure_kind = Some(failure.kind().into());
                        }
                        Err(_) => {
                            state.state = "failed";
                            state.failure = Some("the Source run panicked".into());
                            state.failure_kind = Some("Panic".into());
                        }
                    }
                    state.ended_at = Some(ended_at);
                    run.ended.notify_all();
                }
            })
            .map_err(|error| {
                self.runs
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .remove(&(corpus.into(), key.into()));
                error.to_string()
            })?;
        Ok(initial)
    }

    pub fn get(&self, corpus: &str, key: &str) -> Option<Json> {
        let mut runs = self
            .runs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.prune(&mut runs, now(), 0);
        runs.get(&(corpus.into(), key.into())).map(|run| view(run))
    }

    pub fn cancel(&self, corpus: &str, key: &str) -> Json {
        let runs = self
            .runs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(run) = runs.get(&(corpus.into(), key.into())) else {
            return serde_json::json!({"cancelled": false, "why": "nothing is running for this"});
        };
        let mut state = run
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if state.state != "running" {
            return serde_json::json!({"cancelled": false, "why": "nothing is running for this"});
        }
        state.cancel = true;
        serde_json::json!({
            "cancelled": true, "run": run.id,
            "note": "asked to stop; nothing is recorded by a run that stops before its transaction opens"
        })
    }

    /// Give an unsupported collection operation back to the compatibility owner without leaving
    /// a stale Rust view in front of its newer run. Running native work remains the one operation.
    pub fn handoff(&self, corpus: &str, key: &str) -> Result<(), String> {
        let mut runs = self
            .runs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.prune(&mut runs, now(), 0);
        let map_key = (corpus.to_owned(), key.to_owned());
        if let Some(run) = runs.get(&map_key)
            && run
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .state
                == "running"
        {
            return Err(format!(
                "a {} is already running for this collection; wait for it or cancel it",
                run.kind
            ));
        }
        runs.remove(&map_key);
        Ok(())
    }

    #[cfg(test)]
    fn wait(&self, corpus: &str, key: &str) -> Json {
        let run = self
            .runs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&(corpus.into(), key.into()))
            .unwrap()
            .clone();
        let state = run
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let (state, _) = run
            .ended
            .wait_timeout_while(state, std::time::Duration::from_secs(5), |state| {
                state.state == "running"
            })
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        drop(state);
        view(&run)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    #[test]
    fn progress_completion_and_failure_have_the_existing_view_shape() {
        let runs = Runs::production();
        let initial = runs
            .start("corpus", "col-1", "plan", Some("local"), |progress| {
                progress.folder("docs");
                progress.read(12);
                Ok(serde_json::json!({"plan": "plan-1"}))
            })
            .unwrap();
        assert_eq!(initial["state"], "running");
        let done = runs.wait("corpus", "col-1");
        assert_eq!(done["state"], "done");
        assert_eq!(done["progress"]["files"], 1);
        assert_eq!(done["progress"]["bytes"], 12);
        assert_eq!(done["progress"]["current"], "docs");
        assert_eq!(done["result"]["plan"], "plan-1");
        assert!(done.get("error").is_none());

        runs.start("corpus", "col-1", "sweep", None, |_| {
            Err(Failure::Refused("stale plan".into()))
        })
        .unwrap();
        let refused = runs.wait("corpus", "col-1");
        assert_eq!(refused["state"], "refused");
        assert_eq!(refused["failure"], "stale plan");
        assert_eq!(refused["failure_kind"], "Refused");
    }

    #[test]
    fn one_run_per_key_and_cancel_are_event_driven() {
        let runs = Runs::production();
        let (started, saw_start) = mpsc::channel();
        let (release, released) = mpsc::channel();
        runs.start("corpus", "col-1", "plan", None, move |progress| {
            started.send(()).unwrap();
            released.recv().unwrap();
            progress.check()?;
            Ok(Json::Null)
        })
        .unwrap();
        saw_start
            .recv_timeout(std::time::Duration::from_secs(5))
            .unwrap();
        assert!(
            runs.start("corpus", "col-1", "sweep", None, |_| Ok(Json::Null))
                .unwrap_err()
                .contains("already running")
        );
        assert_eq!(runs.cancel("corpus", "col-1")["cancelled"], true);
        release.send(()).unwrap();
        let ended = runs.wait("corpus", "col-1");
        assert_eq!(ended["state"], "cancelled");
        assert_eq!(ended["cancel_requested"], true);
    }

    #[test]
    fn ended_ephemeral_runs_are_capped_without_dropping_collection_runs() {
        let runs = Runs::new(Limits {
            ephemeral_ttl_s: 3600.0,
            ephemeral: 2,
        })
        .unwrap();
        runs.start("corpus", "col-kept", "plan", None, |_| Ok(Json::Null))
            .unwrap();
        runs.wait("corpus", "col-kept");
        for key in ["new-1", "new-2", "draft-3"] {
            runs.start("corpus", key, "preview", None, |_| Ok(Json::Null))
                .unwrap();
            runs.wait("corpus", key);
        }
        assert!(runs.get("corpus", "new-1").is_none());
        assert!(runs.get("corpus", "new-2").is_some());
        assert!(runs.get("corpus", "draft-3").is_some());
        assert!(runs.get("corpus", "col-kept").is_some());
    }

    #[test]
    fn compatibility_handoff_never_overlaps_running_native_work() {
        let runs = Runs::production();
        let (started, saw_start) = mpsc::channel();
        let (release, released) = mpsc::channel();
        runs.start("corpus", "col-1", "plan", None, move |_| {
            started.send(()).unwrap();
            released.recv().unwrap();
            Ok(Json::Null)
        })
        .unwrap();
        saw_start
            .recv_timeout(std::time::Duration::from_secs(5))
            .unwrap();
        assert!(runs.handoff("corpus", "col-1").unwrap_err().contains("already running"));
        release.send(()).unwrap();
        runs.wait("corpus", "col-1");
        runs.handoff("corpus", "col-1").unwrap();
        assert!(runs.get("corpus", "col-1").is_none());
    }
}
