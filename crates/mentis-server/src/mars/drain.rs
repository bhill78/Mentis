//! Atomic admission accounting for native dispatch drain.
//!
//! The durable queue is deliberately not in this module. A caller that receives [`Admission::Held`]
//! must commit `dispatch-held` before answering, and the bounded release pass owns its later
//! `dispatch-released` or `dispatch-hold-ended`. Until that seam exists, this state must not replace
//! Python's production drain. What is complete here is the in-process race: setting/stopping a drain
//! and admitting a start share one lock, admitted work is counted until its guard drops, necessary
//! child work can continue during the ordinary phase, and no timer or polling loop is created.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::session_grant::uuid4;

pub const BOUND: Duration = Duration::from_secs(120);
pub const STOPPING_BOUND: Duration = Duration::from_secs(600);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Draining,
    Stopping,
}

#[derive(Clone, Debug, PartialEq)]
pub struct DrainSnapshot {
    pub id: String,
    pub since: f64,
    pub by: String,
    pub reason: String,
    pub phase: Phase,
    pub expires_at: f64,
    pub lasts: Duration,
    pub extended: u64,
    pub held_starts: u64,
    pub children_admitted: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct StateSnapshot {
    pub draining: Option<DrainSnapshot>,
    pub admitted: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct RequestReply {
    pub ok: bool,
    pub refused: Option<String>,
    pub state: StateSnapshot,
    /// Present only to the call that created or successfully named this drain.
    pub drain: Option<String>,
    pub cleared: Option<DrainSnapshot>,
    /// A drain observed past its bound. The caller owns the bounded durable release pass.
    pub expired: Option<DrainSnapshot>,
}

#[derive(Clone, Debug)]
pub struct Request {
    pub on: bool,
    pub by: String,
    pub reason: String,
    pub seconds: Option<Duration>,
    pub stopping: bool,
    pub drain: Option<String>,
    pub force: bool,
}

pub enum Admission {
    Accepted(Admitted),
    /// Nothing started. The caller must durably hold the proposed start before answering.
    Held {
        drain: DrainSnapshot,
        expired: Option<DrainSnapshot>,
    },
}

struct Flag {
    id: String,
    since: f64,
    by: String,
    reason: String,
    phase: Phase,
    expires_at: f64,
    deadline: Instant,
    extended: u64,
    held_starts: u64,
    children_admitted: u64,
}

#[derive(Default)]
struct State {
    flag: Option<Flag>,
    admitted: u64,
    working: HashMap<String, u64>,
}

type Observer = Arc<dyn Fn(StateSnapshot) + Send + Sync>;

#[derive(Clone)]
pub struct Drain {
    state: Arc<Mutex<State>>,
    observer: Option<Observer>,
}

impl Default for Drain {
    fn default() -> Self {
        Self {
            state: Arc::new(Mutex::new(State::default())),
            observer: None,
        }
    }
}

pub struct Admitted {
    drain: Drain,
    expectation: Option<String>,
    left: bool,
    /// A drain observed past its bound while this start was admitted. The caller owns release.
    pub expired: Option<DrainSnapshot>,
}

impl Admitted {
    pub fn expectation(&self) -> Option<&str> {
        self.expectation.as_deref()
    }

    pub fn leave(mut self) {
        self.release();
    }

    fn release(&mut self) {
        if self.left {
            return;
        }
        let mut state = self
            .drain
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.admitted = state.admitted.saturating_sub(1);
        if let Some(expectation) = &self.expectation
            && let Some(count) = state.working.get_mut(expectation)
        {
            *count = count.saturating_sub(1);
            if *count == 0 {
                state.working.remove(expectation);
            }
        }
        self.left = true;
        let snapshot = StateSnapshot {
            draining: state
                .flag
                .as_ref()
                .map(|flag| snapshot(flag, Instant::now())),
            admitted: state.admitted,
        };
        drop(state);
        self.drain.changed(snapshot);
    }
}

impl Drop for Admitted {
    fn drop(&mut self) {
        self.release();
    }
}

impl Drain {
    pub fn with_observer(observer: impl Fn(StateSnapshot) + Send + Sync + 'static) -> Self {
        let drain = Self {
            state: Arc::new(Mutex::new(State::default())),
            observer: Some(Arc::new(observer)),
        };
        drain.changed(StateSnapshot {
            draining: None,
            admitted: 0,
        });
        drain
    }

    fn changed(&self, state: StateSnapshot) {
        if let Some(observer) = &self.observer {
            observer(state);
        }
    }

    pub fn admit(
        &self,
        expectation: Option<String>,
        child_of: &[String],
        resumed: bool,
    ) -> Admission {
        self.admit_at(expectation, child_of, resumed, Instant::now())
    }

    fn admit_at(
        &self,
        expectation: Option<String>,
        child_of: &[String],
        resumed: bool,
        mono: Instant,
    ) -> Admission {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let expired = expire(&mut state, mono);
        let necessary = resumed
            || child_of
                .iter()
                .any(|parent| state.working.get(parent).is_some_and(|count| *count > 0));
        let accepted = match &state.flag {
            None => true,
            Some(flag) => flag.phase == Phase::Draining && necessary,
        };
        if accepted {
            state.admitted += 1;
            if let Some(expectation) = &expectation {
                *state.working.entry(expectation.clone()).or_default() += 1;
            }
            if let Some(flag) = &mut state.flag {
                flag.children_admitted += 1;
            }
            let snapshot = StateSnapshot {
                draining: state.flag.as_ref().map(|flag| snapshot(flag, mono)),
                admitted: state.admitted,
            };
            drop(state);
            self.changed(snapshot);
            Admission::Accepted(Admitted {
                drain: self.clone(),
                expectation,
                left: false,
                expired,
            })
        } else {
            let flag = state
                .flag
                .as_mut()
                .expect("a refused admission has a drain");
            flag.held_starts += 1;
            let drain = snapshot(flag, mono);
            let snapshot = StateSnapshot {
                draining: Some(drain.clone()),
                admitted: state.admitted,
            };
            drop(state);
            self.changed(snapshot);
            Admission::Held { drain, expired }
        }
    }

    pub fn request(&self, request: Request) -> RequestReply {
        self.request_at(request, wall_now(), Instant::now())
    }

    fn request_at(&self, request: Request, now: f64, mono: Instant) -> RequestReply {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let expired = expire(&mut state, mono);
        let named = state
            .flag
            .as_ref()
            .is_some_and(|flag| request.drain.as_deref() == Some(flag.id.as_str()));
        let mut refused = None;
        let mut mine = None;
        let mut cleared = None;
        if request.on {
            if state.flag.is_none() && request.drain.is_some() {
                refused = Some(
                    "the drain this call names is not standing (cleared, or past its bound)".into(),
                );
            } else if state.flag.is_some() && !named {
                refused = Some(if request.drain.is_some() {
                    "another drain is standing".into()
                } else {
                    "a drain is already standing, and this call does not name it".into()
                });
            } else if request.stopping && state.admitted > 0 {
                refused = Some(format!(
                    "{} dispatch(es) are held: a server is marked as stopping only when it holds nothing",
                    state.admitted
                ));
            } else if state.flag.is_none() {
                let most = if request.stopping {
                    STOPPING_BOUND
                } else {
                    BOUND
                };
                let bound = request.seconds.unwrap_or(most).min(most);
                let id = uuid4().unwrap_or_else(|_| format!("drain-{}", now.to_bits()));
                state.flag = Some(Flag {
                    id: id.clone(),
                    since: now,
                    by: request.by,
                    reason: request.reason,
                    phase: if request.stopping {
                        Phase::Stopping
                    } else {
                        Phase::Draining
                    },
                    expires_at: now + bound.as_secs_f64(),
                    deadline: mono + bound,
                    extended: 0,
                    held_starts: 0,
                    children_admitted: 0,
                });
                mine = Some(id);
            } else {
                let flag = state.flag.as_mut().expect("checked");
                if request.stopping {
                    flag.phase = Phase::Stopping;
                }
                let most = if request.stopping {
                    STOPPING_BOUND
                } else {
                    BOUND
                };
                let bound = request.seconds.unwrap_or(most).min(most);
                if request.stopping || flag.phase != Phase::Stopping || mono + bound > flag.deadline
                {
                    flag.deadline = mono + bound;
                    flag.expires_at = now + bound.as_secs_f64();
                }
                flag.extended += 1;
                mine = Some(flag.id.clone());
            }
        } else if state.flag.is_none() {
            refused = Some("no drain is standing".into());
        } else if named
            || (request.force
                && state
                    .flag
                    .as_ref()
                    .is_some_and(|flag| flag.phase != Phase::Stopping))
        {
            cleared = state.flag.take().map(|flag| snapshot(&flag, mono));
        } else if state
            .flag
            .as_ref()
            .is_some_and(|flag| flag.phase == Phase::Stopping)
        {
            refused = Some(
                "the server is being stopped: its drain is cleared only by whoever is stopping it, its bound, or the process ending".into(),
            );
        } else {
            refused = Some(
                "this call does not name the drain that is standing; the owner can end it with `force`"
                    .into(),
            );
        }
        let draining = state.flag.as_ref().map(|flag| snapshot(flag, mono));
        let reply = RequestReply {
            ok: refused.is_none(),
            refused,
            state: StateSnapshot {
                draining,
                admitted: state.admitted,
            },
            drain: mine,
            cleared,
            expired,
        };
        drop(state);
        self.changed(reply.state.clone());
        reply
    }

    pub fn read(&self) -> (StateSnapshot, Option<DrainSnapshot>) {
        self.read_at(Instant::now())
    }

    fn read_at(&self, mono: Instant) -> (StateSnapshot, Option<DrainSnapshot>) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let expired = expire(&mut state, mono);
        let snapshot = StateSnapshot {
            draining: state.flag.as_ref().map(|flag| snapshot(flag, mono)),
            admitted: state.admitted,
        };
        drop(state);
        self.changed(snapshot.clone());
        (snapshot, expired)
    }
}

fn expire(state: &mut State, mono: Instant) -> Option<DrainSnapshot> {
    if state
        .flag
        .as_ref()
        .is_some_and(|flag| mono >= flag.deadline)
    {
        state.flag.take().map(|flag| snapshot(&flag, mono))
    } else {
        None
    }
}

fn snapshot(flag: &Flag, mono: Instant) -> DrainSnapshot {
    DrainSnapshot {
        id: flag.id.clone(),
        since: flag.since,
        by: flag.by.clone(),
        reason: flag.reason.clone(),
        phase: flag.phase,
        expires_at: flag.expires_at,
        lasts: flag.deadline.saturating_duration_since(mono),
        extended: flag.extended,
        held_starts: flag.held_starts,
        children_admitted: flag.children_admitted,
    }
}

fn wall_now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |since| since.as_secs_f64())
}

/// `dispatch._necessary_while_draining`'s `child_of`, for a start handed over by somebody who
/// names no parent (`/private/dispatch`): its own request (a restart of work an admitted
/// dispatch carries), and, where somebody other than the owner recorded it (an agent's
/// delegation, discovery or request under the work it carries), every request above it. The
/// owner's own request is never a child: held, however close to running work it was posted. A
/// line that can't be read leaves only its own request.
pub fn handed_over_children(
    writer: &mentis_record::write::Writer,
    expectation: &str,
) -> Vec<String> {
    let asked = expectation.to_owned();
    let read = writer.run(move |tx| {
        let mut rec = crate::artifacts::Rec::new(tx, std::path::Path::new(""));
        let line = (|| -> crate::artifacts::R<Vec<String>> {
            let (mut line, mut at) = (Vec::new(), Some(asked.clone()));
            let mut first_by = None;
            while let Some(id) = at.take() {
                if id.is_empty() || line.contains(&id) {
                    break;
                }
                let Some(request) = rec.expectation(Some(&id))? else {
                    break;
                };
                if line.is_empty() {
                    first_by = request.actor.clone();
                }
                line.push(id);
                at = request.caused_by.clone();
            }
            let owner = crate::turns::owner(&mut rec)?;
            let mut children = vec![asked.clone()];
            if !line.is_empty() && !(owner.is_some() && first_by == owner) {
                children.extend(line.into_iter().skip(1));
            }
            Ok(children)
        })();
        line.map_err(|stop| match stop {
            crate::artifacts::Stop::Write(error) => error,
            crate::artifacts::Stop::Forward(detail) => {
                mentis_record::write::WriteError::Refused {
                    detail: detail.to_owned(),
                }
            }
        })
    });
    read.unwrap_or_else(|error| {
        eprintln!("a handed-over start's request line could not be read: {error}");
        vec![expectation.to_owned()]
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(by: &str) -> Request {
        Request {
            on: true,
            by: by.into(),
            reason: "deploy".into(),
            seconds: None,
            stopping: false,
            drain: None,
            force: false,
        }
    }

    #[test]
    fn ordinary_drain_holds_unrelated_work_but_admits_necessary_children() {
        let drain = Drain::default();
        let parent = match drain.admit(Some("parent".into()), &[], false) {
            Admission::Accepted(guard) => guard,
            Admission::Held { .. } => panic!("no drain stands"),
        };
        let reply = drain.request(set("owner"));
        assert!(reply.ok);
        assert_eq!(reply.state.admitted, 1);
        match drain.admit(Some("unrelated".into()), &[], false) {
            Admission::Held { drain, .. } => assert_eq!(drain.held_starts, 1),
            Admission::Accepted(_) => panic!("unrelated work crossed the drain"),
        }
        let child = match drain.admit(Some("child".into()), &["parent".into()], false) {
            Admission::Accepted(guard) => guard,
            Admission::Held { .. } => panic!("necessary child was held"),
        };
        assert_eq!(drain.read().0.admitted, 2);
        drop(child);
        drop(parent);
        let state = drain.read().0;
        assert_eq!(state.admitted, 0);
        assert_eq!(state.draining.unwrap().children_admitted, 1);
    }

    #[test]
    fn stopping_is_atomic_with_admission_and_has_a_bound() {
        let drain = Drain::default();
        let guard = match drain.admit(Some("work".into()), &[], false) {
            Admission::Accepted(guard) => guard,
            Admission::Held { .. } => unreachable!(),
        };
        let mut stopping = set("owner");
        stopping.stopping = true;
        stopping.seconds = Some(Duration::from_secs(10_000));
        let refused = drain.request(stopping.clone());
        assert!(!refused.ok);
        assert!(refused.state.draining.is_none());
        drop(guard);
        let granted = drain.request(stopping);
        assert!(granted.ok);
        assert_eq!(
            granted.state.draining.as_ref().unwrap().phase,
            Phase::Stopping
        );
        assert!(granted.state.draining.unwrap().lasts <= STOPPING_BOUND);
        match drain.admit(Some("late".into()), &[], true) {
            Admission::Held { drain, .. } => assert_eq!(drain.phase, Phase::Stopping),
            Admission::Accepted(_) => panic!("stopping admits no child"),
        }
    }

    #[test]
    fn expiry_is_observed_once_and_returns_release_ownership() {
        let drain = Drain::default();
        let zero = Instant::now();
        let mut request = set("owner");
        request.seconds = Some(Duration::from_secs(5));
        assert!(drain.request_at(request, 100.0, zero).ok);
        let (state, expired) = drain.read_at(zero + Duration::from_secs(5));
        assert!(state.draining.is_none());
        assert_eq!(expired.unwrap().reason, "deploy");
        assert!(drain.read_at(zero + Duration::from_secs(6)).1.is_none());
    }

    #[test]
    fn only_the_named_drain_can_extend_or_clear_and_force_cannot_clear_stopping() {
        let drain = Drain::default();
        let created = drain.request(set("owner"));
        let id = created.drain.unwrap();
        let refused = drain.request(set("other"));
        assert!(!refused.ok);
        let mut extend = set("owner");
        extend.drain = Some(id.clone());
        assert!(drain.request(extend).ok);
        let mut stop = set("owner");
        stop.drain = Some(id.clone());
        stop.stopping = true;
        assert!(drain.request(stop).ok);
        let forced = drain.request(Request {
            on: false,
            by: "other".into(),
            reason: String::new(),
            seconds: None,
            stopping: false,
            drain: None,
            force: true,
        });
        assert!(!forced.ok);
        let cleared = drain.request(Request {
            on: false,
            by: "owner".into(),
            reason: String::new(),
            seconds: None,
            stopping: false,
            drain: Some(id),
            force: false,
        });
        assert!(cleared.ok);
        assert_eq!(cleared.cleared.unwrap().phase, Phase::Stopping);
    }
}
