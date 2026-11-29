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

static NEXT_GENERATION: AtomicU64 = AtomicU64::new(0);

#[derive(Clone)]
struct Entry {
    generation: u64,
    expectation: String,
    cancellation: Cancellation,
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
        state.insert(
            run.clone(),
            Entry {
                generation,
                expectation,
                cancellation,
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
}
