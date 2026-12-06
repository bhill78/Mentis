//! In-process cancellation ownership for Rust-dispatched runs.
//!
//! The owner-stop write path decides, from the record, which request lines are stopped. It can hand
//! those exact request ids to [`Control::cancel_requests`] after the stop commits; this module never
//! interprets authority and never polls. The lifecycle coordinator holds the returned guard from
//! before its start through durable end, so a stop and cleanup cannot leave a stale cancellation
//! entry able to affect a later run with the same external identity.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use super::Cancellation;
use super::capacity_policy::{Live, Policy};

static NEXT_GENERATION: AtomicU64 = AtomicU64::new(0);

#[derive(Clone)]
struct Entry {
    generation: u64,
    expectation: String,
    cancellation: Cancellation,
    /// What the owner's capacity policy counts of it, where the dispatcher said.
    live: Option<Live>,
}

/// What a run registered with [`Control::register_charged`] counts against the owner's capacity
/// policy, and the policy it is judged by.
#[derive(Clone, Debug)]
pub struct Charge {
    pub live: Live,
    pub policy: Option<Policy>,
}

#[derive(Clone, Default)]
pub struct Control {
    state: Arc<Mutex<HashMap<String, Entry>>>,
}

pub struct Controlled {
    control: Control,
    run: String,
    generation: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CancelledRun {
    pub run: String,
    pub expectation: String,
}

impl Controlled {
    pub fn matches(&self, run: &str, expectation: &str) -> bool {
        if self.run != run {
            return false;
        }
        self.control
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(run)
            .is_some_and(|entry| {
                entry.generation == self.generation && entry.expectation == expectation
            })
    }
}

impl Control {
    pub fn register(
        &self,
        run: impl Into<String>,
        expectation: impl Into<String>,
        cancellation: Cancellation,
    ) -> Result<Controlled, String> {
        self.register_charged(run, expectation, cancellation, None)
    }

    /// [`Control::register`], counting the run against the owner's capacity policy. The cap is
    /// judged under the same lock that registers, so two dispatches selected at once cannot both
    /// take the last place under a cap: the later is refused before it starts.
    pub fn register_charged(
        &self,
        run: impl Into<String>,
        expectation: impl Into<String>,
        cancellation: Cancellation,
        charge: Option<Charge>,
    ) -> Result<Controlled, String> {
        let run = run.into();
        let expectation = expectation.into();
        if run.is_empty() || expectation.is_empty() {
            return Err("native control needs its run and request identity".into());
        }
        let generation = NEXT_GENERATION.fetch_add(1, Ordering::Relaxed) + 1;
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if state.contains_key(&run) {
            return Err(format!("native run {run} is already controlled"));
        }
        if let Some((active, _)) = state
            .iter()
            .find(|(_, entry)| entry.expectation == expectation)
        {
            return Err(format!(
                "request {expectation} already has active native run {active}; a request has one carrier run at a time"
            ));
        }
        if let Some(Charge {
            live,
            policy: Some(policy),
        }) = charge.as_ref()
        {
            let running: Vec<Live> = state.values().filter_map(|entry| entry.live.clone()).collect();
            let names: Vec<&str> = live.names.iter().map(String::as_str).collect();
            if let Some(why) = policy
                .judge_node(&running, &live.node)
                .or_else(|| policy.judge(&running, &live.runtime, &names, None))
            {
                return Err(format!("not started: {why}"));
            }
        }
        state.insert(
            run.clone(),
            Entry {
                generation,
                expectation,
                cancellation,
                live: charge.map(|charge| charge.live),
            },
        );
        Ok(Controlled {
            control: self.clone(),
            run,
            generation,
        })
    }

    /// Cancel the runs carrying one of these exact requests. The record/owner-stop port computes
    /// the stopped lineage; cancellation happens outside this lock and is idempotent.
    pub fn cancel_requests<'a>(
        &self,
        expectations: impl IntoIterator<Item = &'a str>,
    ) -> Vec<CancelledRun> {
        let expectations: HashSet<&str> = expectations.into_iter().collect();
        let mut selected: Vec<(CancelledRun, Cancellation)> = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .filter(|(_, entry)| expectations.contains(entry.expectation.as_str()))
            .map(|(run, entry)| {
                (
                    CancelledRun {
                        run: run.clone(),
                        expectation: entry.expectation.clone(),
                    },
                    entry.cancellation.clone(),
                )
            })
            .collect();
        selected.sort_by(|a, b| a.0.run.cmp(&b.0.run));
        for (_, cancellation) in &selected {
            cancellation.cancel();
        }
        selected.into_iter().map(|(run, _)| run).collect()
    }

    /// Cancel one exact native run, if this process still owns it.
    pub fn cancel_run(&self, run: &str) -> Option<CancelledRun> {
        let selected = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(run)
            .map(|entry| {
                (
                    CancelledRun {
                        run: run.to_owned(),
                        expectation: entry.expectation.clone(),
                    },
                    entry.cancellation.clone(),
                )
            });
        if let Some((cancelled, signal)) = selected {
            signal.cancel();
            Some(cancelled)
        } else {
            None
        }
    }

    /// The runs this process holds live, as the capacity policy counts them.
    pub fn live(&self) -> Vec<Live> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .values()
            .filter_map(|entry| entry.live.clone())
            .collect()
    }

    pub fn active(&self) -> Vec<(String, String)> {
        let mut active: Vec<(String, String)> = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .map(|(run, entry)| (run.clone(), entry.expectation.clone()))
            .collect();
        active.sort();
        active
    }
}

impl Drop for Controlled {
    fn drop(&mut self) {
        let mut state = self
            .control
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if state
            .get(&self.run)
            .is_some_and(|entry| entry.generation == self.generation)
        {
            state.remove(&self.run);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_requests_cancel_and_guards_remove_only_their_generation() {
        let control = Control::default();
        let a = Cancellation::default();
        let b = Cancellation::default();
        let guard_a = control.register("run-a", "work-a", a.clone()).unwrap();
        let guard_b = control.register("run-b", "work-b", b.clone()).unwrap();
        assert!(
            control
                .register("run-a", "work-a", Cancellation::default())
                .err()
                .unwrap()
                .contains("already controlled")
        );
        let duplicate = control
            .register("run-c", "work-a", Cancellation::default())
            .err()
            .unwrap();
        assert!(
            duplicate.contains("one carrier run at a time"),
            "{duplicate}"
        );
        assert_eq!(
            control.cancel_requests(["work-a"]),
            [CancelledRun {
                run: "run-a".into(),
                expectation: "work-a".into(),
            }]
        );
        assert!(a.is_cancelled());
        assert!(!b.is_cancelled());
        assert_eq!(
            control.cancel_run("run-b"),
            Some(CancelledRun {
                run: "run-b".into(),
                expectation: "work-b".into(),
            })
        );
        assert!(b.is_cancelled());
        drop(guard_a);
        assert_eq!(control.active(), [("run-b".into(), "work-b".into())]);
        let replacement = control
            .register("run-a", "work-a", Cancellation::default())
            .unwrap();
        drop(replacement);
        assert_eq!(control.active(), [("run-b".into(), "work-b".into())]);
        drop(guard_b);
        assert!(control.active().is_empty());
    }

    fn charge(model: &str, policy: &Policy) -> Option<Charge> {
        Some(Charge {
            live: Live {
                runtime: "claude".into(),
                node: "local".into(),
                names: vec![model.into()],
            },
            policy: Some(policy.clone()),
        })
    }

    #[test]
    fn registration_holds_the_cap_atomically_and_a_finished_run_frees_its_place() {
        let policy = Policy::parse(&serde_json::json!({
            "weights": {"claude/opus": 2},
            "concurrency": {"runtimes": {"claude": 3}}
        }))
        .unwrap();
        let control = Control::default();
        let first = control
            .register_charged("run-1", "work-1", Cancellation::default(), charge("opus", &policy))
            .unwrap();
        let second = control
            .register_charged("run-2", "work-2", Cancellation::default(), charge("sonnet", &policy))
            .unwrap();
        assert_eq!(control.live().len(), 2);
        let refused = control
            .register_charged("run-3", "work-3", Cancellation::default(), charge("sonnet", &policy))
            .err()
            .unwrap();
        assert!(refused.starts_with("not started: "), "{refused}");
        assert!(refused.contains("weigh at most 3"), "{refused}");
        // A run registered with no charge is not counted and is never refused by the policy.
        let plain = control.register("run-4", "work-4", Cancellation::default()).unwrap();
        assert_eq!(control.live().len(), 2);
        drop(first);
        let third = control
            .register_charged("run-3", "work-3", Cancellation::default(), charge("sonnet", &policy))
            .unwrap();
        assert_eq!(control.live().len(), 2);
        drop((second, third, plain));
        assert!(control.live().is_empty());
    }
}
