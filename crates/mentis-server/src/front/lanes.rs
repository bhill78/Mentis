//! Admission lanes (M1, `MIGRATION-PLAN.md`, "Target shape"): what reaches Python's hands is
//! admitted by who is asking, so agents, background work and external consumers never starve the
//! person at the screen.
//!
//! | Lane | Who | At most at once | Waits for a place at most |
//! |---|---|---|---|
//! | interactive | the UI, and anything that says nothing else | 4 | 3 s |
//! | agent | `POST /api/worker` forwarded, or a request carrying a worker grant | 4 | 25 s |
//! | background | `X-Mentis-Lane: background` | 1 | 10 s |
//! | external | an `Authorization` header, or `X-Mentis-Lane: external` | 2 | 5 s |
//!
//! What is counted: the forwarded reads of the front's own routes (`flights`), and the agent
//! operations its door forwards. Routes Python owns outright are forwarded as before, uncounted.
//! An agent's wait (25 s) is inside the worker's own 30 s, so a busy agent call is told, for sure,
//! that nothing was done, rather than "it may still have done it".
//!
//! Across all lanes at most [`TOTAL`] are in Python's hands, and [`KEPT_FOR_INTERACTIVE`] of those
//! are never given to another lane. **Interactive is served first:** while an interactive request
//! waits, no other lane takes a place that comes free. A request that finds no place within its
//! lane's wait is told Mentis is busy (`503`, `Retry-After`), as the single cap of four was before;
//! nothing is queued past that and nothing is retried here.
//!
//! This replaces `flights`' one semaphore of four. It decides only who may wait for Python, never
//! what anyone may do: authority is the door's, unchanged.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::Notify;
use tokio::time::Instant;

use super::checks::GRANT_HEADER;
use super::head::Head;

/// Who a request is from, for admission.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Lane {
    Interactive,
    Agent,
    Background,
    External,
}

/// The header a caller names its lane with, where nothing else says it.
pub const LANE_HEADER: &str = "X-Mentis-Lane";

/// What one lane may have.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Budget {
    /// In Python's hands at once.
    pub most: usize,
    /// How long a request waits for a place before it is told Mentis is busy.
    pub wait: Duration,
}

/// Every lane's in Python's hands at once.
pub const TOTAL: usize = 8;
/// Of [`TOTAL`], never given to a lane other than interactive.
pub const KEPT_FOR_INTERACTIVE: usize = 3;

impl Lane {
    pub const ALL: [Lane; 4] = [
        Lane::Interactive,
        Lane::Agent,
        Lane::Background,
        Lane::External,
    ];

    /// The lane a request is in, from its head and path alone.
    pub fn of(head: &Head, path: &str) -> Lane {
        if path == "/api/worker" || head.get(GRANT_HEADER).is_some() {
            return Lane::Agent;
        }
        match head
            .get(LANE_HEADER)
            .map(|said| said.trim().to_ascii_lowercase())
            .as_deref()
        {
            Some("background") => return Lane::Background,
            Some("external") => return Lane::External,
            Some("agent") => return Lane::Agent,
            _ => {}
        }
        if head.get("Authorization").is_some() {
            return Lane::External;
        }
        Lane::Interactive
    }

    pub const fn name(self) -> &'static str {
        match self {
            Lane::Interactive => "interactive",
            Lane::Agent => "agent",
            Lane::Background => "background",
            Lane::External => "external",
        }
    }

    /// What the latency log files a busy answer under, by lane.
    pub const fn busy_label(self) -> &'static str {
        match self {
            Lane::Interactive => "busy",
            Lane::Agent => "busy:agent",
            Lane::Background => "busy:background",
            Lane::External => "busy:external",
        }
    }

    pub const fn budget(self) -> Budget {
        match self {
            Lane::Interactive => Budget {
                most: 4,
                wait: Duration::from_secs(3),
            },
            Lane::Agent => Budget {
                most: 4,
                wait: Duration::from_secs(25),
            },
            Lane::Background => Budget {
                most: 1,
                wait: Duration::from_secs(10),
            },
            Lane::External => Budget {
                most: 2,
                wait: Duration::from_secs(5),
            },
        }
    }

    const fn at(self) -> usize {
        match self {
            Lane::Interactive => 0,
            Lane::Agent => 1,
            Lane::Background => 2,
            Lane::External => 3,
        }
    }
}

#[derive(Debug, Default)]
struct State {
    in_use: [usize; 4],
    interactive_waiting: usize,
}

impl State {
    fn total(&self) -> usize {
        self.in_use.iter().sum()
    }

    fn fits(&self, lane: Lane, lanes: &Lanes) -> bool {
        let budget = lanes.budgets[lane.at()];
        if self.in_use[lane.at()] >= budget.most || self.total() >= lanes.total {
            return false;
        }
        if lane == Lane::Interactive {
            return true;
        }
        let others = self.total() - self.in_use[Lane::Interactive.at()];
        self.interactive_waiting == 0 && others < lanes.total.saturating_sub(lanes.kept)
    }
}

/// The front's admission, for its whole life.
#[derive(Debug)]
pub struct Lanes {
    budgets: [Budget; 4],
    total: usize,
    kept: usize,
    state: Mutex<State>,
    freed: Notify,
}

/// A place in Python's hands, given back when dropped.
#[derive(Debug)]
pub struct Place {
    lanes: Arc<Lanes>,
    lane: Lane,
}

impl Drop for Place {
    fn drop(&mut self) {
        {
            let mut state = self.lanes.lock();
            state.in_use[self.lane.at()] -= 1;
        }
        self.lanes.freed.notify_waiters();
    }
}

impl Default for Lanes {
    fn default() -> Self {
        Self::new(TOTAL, KEPT_FOR_INTERACTIVE, Lane::ALL.map(Lane::budget))
    }
}

impl Lanes {
    pub fn new(total: usize, kept: usize, budgets: [Budget; 4]) -> Self {
        Self {
            budgets,
            total,
            kept,
            state: Mutex::new(State::default()),
            freed: Notify::new(),
        }
    }

    /// `places` interactive places and no other lane's, within `wait`: `flights`' old single cap,
    /// for its tests.
    pub fn interactive_only(places: usize, wait: Duration) -> Self {
        let mut budgets = Lane::ALL.map(Lane::budget);
        budgets[Lane::Interactive.at()] = Budget { most: places, wait };
        Self::new(places, places, budgets)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().expect("no panic is held across this")
    }

    pub fn budget(&self, lane: Lane) -> Budget {
        self.budgets[lane.at()]
    }

    /// How many of `lane`'s are in Python's hands now. For tests and reports.
    pub fn in_use(&self, lane: Lane) -> usize {
        self.lock().in_use[lane.at()]
    }

    /// A place for `lane`, within its wait, or `None`: then Mentis is busy for it.
    pub async fn admit(self: &Arc<Self>, lane: Lane) -> Option<Place> {
        let deadline = Instant::now() + self.budget(lane).wait;
        let mut counted = false;
        loop {
            let freed = self.freed.notified();
            tokio::pin!(freed);
            freed.as_mut().enable();
            {
                let mut state = self.lock();
                if state.fits(lane, self) {
                    state.in_use[lane.at()] += 1;
                    if counted {
                        state.interactive_waiting -= 1;
                    }
                    return Some(Place {
                        lanes: self.clone(),
                        lane,
                    });
                }
                if lane == Lane::Interactive && !counted {
                    state.interactive_waiting += 1;
                    counted = true;
                }
            }
            if tokio::time::timeout_at(deadline, freed).await.is_err() {
                if counted {
                    self.lock().interactive_waiting -= 1;
                    // Another lane may fit now that this no longer waits ahead of it.
                    self.freed.notify_waiters();
                }
                return None;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::front::head;

    fn head_of(text: &str) -> Head {
        head::parse(text.as_bytes().to_vec())
    }

    #[test]
    fn a_request_s_lane_is_read_from_its_head() {
        let lane = |text: &str, path: &str| Lane::of(&head_of(text), path);
        assert_eq!(
            lane("GET /api/turns HTTP/1.1\r\nX-Mentis-Client: 1\r\n\r\n", "/api/turns"),
            Lane::Interactive
        );
        assert_eq!(
            lane("POST /api/worker HTTP/1.1\r\n\r\n", "/api/worker"),
            Lane::Agent
        );
        assert_eq!(
            lane("GET /api/x HTTP/1.1\r\nX-Mentis-Worker: g\r\n\r\n", "/api/x"),
            Lane::Agent
        );
        assert_eq!(
            lane("GET /api/x HTTP/1.1\r\nX-Mentis-Lane: Background\r\n\r\n", "/api/x"),
            Lane::Background
        );
        assert_eq!(
            lane("GET /api/x HTTP/1.1\r\nAuthorization: Bearer t\r\n\r\n", "/api/x"),
            Lane::External
        );
        assert_eq!(
            lane("GET /api/x HTTP/1.1\r\nX-Mentis-Lane: nonsense\r\n\r\n", "/api/x"),
            Lane::Interactive
        );
    }

    fn quick() -> Arc<Lanes> {
        let budgets = Lane::ALL.map(|lane| Budget {
            most: lane.budget().most,
            wait: Duration::from_millis(200),
        });
        Arc::new(Lanes::new(TOTAL, KEPT_FOR_INTERACTIVE, budgets))
    }

    #[tokio::test]
    async fn each_lane_has_its_own_budget() {
        let lanes = quick();
        let mut held = Vec::new();
        for _ in 0..4 {
            held.push(lanes.admit(Lane::Agent).await.unwrap());
        }
        assert!(lanes.admit(Lane::Agent).await.is_none(), "the agents' four are taken");
        held.push(lanes.admit(Lane::Background).await.unwrap());
        assert!(lanes.admit(Lane::Background).await.is_none());
        assert!(
            lanes.admit(Lane::External).await.is_none(),
            "five non-interactive places in all: three of eight are kept"
        );
        for _ in 0..3 {
            held.push(lanes.admit(Lane::Interactive).await.unwrap());
        }
        assert!(lanes.admit(Lane::Interactive).await.is_none(), "eight in all");
        drop(held);
        assert_eq!(lanes.in_use(Lane::Agent), 0);
        let external: Vec<Place> = futures_free_admit(&lanes, Lane::External, 2).await;
        assert!(lanes.admit(Lane::External).await.is_none(), "external's own two");
        drop(external);
    }

    #[tokio::test]
    async fn interactive_is_served_first_when_a_place_comes_free() {
        let budgets = Lane::ALL.map(|_| Budget {
            most: 4,
            wait: Duration::from_secs(5),
        });
        // Two places in all, none kept: only the order decides.
        let lanes = Arc::new(Lanes::new(2, 0, budgets));
        let first = lanes.admit(Lane::Agent).await.unwrap();
        let second = lanes.admit(Lane::Agent).await.unwrap();
        let waiting_agent = tokio::spawn({
            let lanes = lanes.clone();
            async move { lanes.admit(Lane::Agent).await.map(|_| Instant::now()) }
        });
        tokio::time::sleep(Duration::from_millis(50)).await;
        let waiting_person = tokio::spawn({
            let lanes = lanes.clone();
            async move {
                let place = lanes.admit(Lane::Interactive).await;
                let at = Instant::now();
                tokio::time::sleep(Duration::from_millis(100)).await;
                drop(place);
                at
            }
        });
        tokio::time::sleep(Duration::from_millis(50)).await;
        drop(first);
        let person_at = waiting_person.await.unwrap();
        drop(second);
        let agent_at = waiting_agent.await.unwrap().expect("the agent is served after");
        assert!(person_at < agent_at, "the person, who came later, went first");
    }

    #[tokio::test]
    async fn a_lane_past_its_wait_is_busy_and_lets_others_by() {
        let lanes = quick();
        let held: Vec<Place> = futures_free_admit(&lanes, Lane::Interactive, 4).await;
        let began = Instant::now();
        assert!(lanes.admit(Lane::Interactive).await.is_none());
        assert!(began.elapsed() >= Duration::from_millis(200));
        // An interactive request that gave up no longer holds the agents back.
        assert!(lanes.admit(Lane::Agent).await.is_some());
        drop(held);
    }

    async fn futures_free_admit(lanes: &Arc<Lanes>, lane: Lane, n: usize) -> Vec<Place> {
        let mut out = Vec::new();
        for _ in 0..n {
            out.push(lanes.admit(lane).await.unwrap());
        }
        out
    }
}
