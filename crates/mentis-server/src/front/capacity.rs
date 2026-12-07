//! The reading behind `GET /api/capacity`: one probe of the front's own MARS at a time, its answer
//! given again for a minute (`web.CAPACITY_FRESH_S`, `shared_answer`): every page that opens asks,
//! and a probe can start runtime processes.
//!
//! A READ NEVER WAITS FOR MARS (marsresp; m3walks finding A): a MARS slow or hung since start held
//! this read 30 s on the first probe and again each minute, because the probe ran under the lock
//! readers queued on. Now the probe runs in the background, one at a time, and a reader is given
//! the last reading whatever its age, or, before the first, the answer of a MARS that offers
//! nothing (`{"capacity": {}}`), at once. Python's route does the same (`get_soon`).
//!
//! The capacity report that probe read is also what this front HOLDS, as Python's service holds
//! the last `_mars/capacity` answer: `GET /api/execution` lays it over the runtimes' contracts for
//! up to `CAPACITY_STALE_S` and never asks MARS for one (`capacity_view`, cached only).

use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::Value;

pub(super) const HANDLER: &str = "capacity";
const FRESH: Duration = Duration::from_secs(60);
/// `core.service.CAPACITY_STALE_S`.
const STALE: Duration = Duration::from_secs(600);

#[derive(Default)]
struct Held {
    reading: Option<(Instant, Arc<Vec<u8>>)>,
    probing: bool,
    /// The capacity report the last probe read.
    report: Option<(Instant, Arc<Value>)>,
}

#[derive(Default)]
pub(super) struct Reading(Arc<Mutex<Held>>);

/// Clears `probing` however the probe ends (finished, or its task dropped at shutdown).
struct Probing(Arc<Mutex<Held>>);

impl Drop for Probing {
    fn drop(&mut self) {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).probing = false;
    }
}

fn said(offer: &crate::mars::NodeOffer) -> Arc<Vec<u8>> {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |since| since.as_secs_f64());
    let said = crate::mars::capacity_view::view(offer, now, &crate::zone::HostZone);
    Arc::new(said.dumps().into_bytes())
}

/// What a MARS that offers nothing reads as: the answer before any reading.
fn not_yet_read() -> Arc<Vec<u8>> {
    said(&crate::mars::NodeOffer {
        node: crate::mars::LOCAL.to_owned(),
        generation: 0,
        facts: None,
        backends: Vec::new(),
        capacity: serde_json::json!({}),
        backends_error: None,
        capacity_error: None,
    })
}

impl Reading {
    /// The reading to give now. Never waits: a stale or missing one starts one probe in the
    /// background (none if one is running), whose answer the next reader is given.
    pub(super) fn answer(&self, mars: &Arc<crate::mars::Mars>) -> Arc<Vec<u8>> {
        let mut held = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some((at, body)) = held.reading.as_ref()
            && at.elapsed() < FRESH
        {
            return body.clone();
        }
        if !held.probing {
            held.probing = true;
            let state = self.0.clone();
            let mars = mars.clone();
            tokio::spawn(async move {
                let probing = Probing(state.clone());
                let offer = mars.local_offer().await;
                let body = said(&offer);
                {
                    let mut held = state.lock().unwrap_or_else(PoisonError::into_inner);
                    held.reading = Some((Instant::now(), body));
                    held.report = Some((Instant::now(), Arc::new(offer.capacity)));
                }
                drop(probing);
            });
        }
        match held.reading.as_ref() {
            Some((_, body)) => body.clone(),
            None => not_yet_read(),
        }
    }

    /// The last `GET /api/capacity` answer held, parsed, if read within `CAPACITY_STALE_S`. Never
    /// probes: a reader that needs a fresh one asks [`Reading::answer`].
    pub(super) fn held_view(&self) -> Option<Value> {
        let held = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let (at, body) = held.reading.as_ref()?;
        if at.elapsed() >= STALE {
            return None;
        }
        serde_json::from_slice(body).ok()
    }

    /// The capacity report held, if one was read within `CAPACITY_STALE_S`.
    pub(super) fn held_report(&self) -> Option<Arc<Value>> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .report
            .as_ref()
            .filter(|(at, _)| at.elapsed() < STALE)
            .map(|(_, report)| report.clone())
    }
}
