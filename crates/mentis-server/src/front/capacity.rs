//! The reading behind `GET /api/capacity`: one probe of the front's own MARS at a time, its answer
//! given again for a minute (`web.CAPACITY_FRESH_S`, `shared_answer`): every page that opens asks,
//! and a probe can start runtime processes.
//!
//! The capacity report that probe read is also what this front HOLDS, as Python's service holds
//! the last `_mars/capacity` answer: `GET /api/execution` lays it over the runtimes' contracts for
//! up to `CAPACITY_STALE_S` and never asks MARS for one (`capacity_view`, cached only).

use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::Value;

pub(super) const HANDLER: &str = "capacity";
const FRESH: Duration = Duration::from_secs(60);
/// `core.service.CAPACITY_STALE_S`.
const STALE: Duration = Duration::from_secs(600);

#[derive(Default)]
pub(super) struct Reading {
    answer: tokio::sync::Mutex<Option<(Instant, Arc<Vec<u8>>)>>,
    report: std::sync::Mutex<Option<(Instant, Arc<Value>)>>,
}

impl Reading {
    pub(super) async fn answer(&self, mars: &crate::mars::Mars) -> Arc<Vec<u8>> {
        // Held across the probe, so whoever asks meanwhile is given its answer.
        let mut held = self.answer.lock().await;
        if let Some((at, body)) = held.as_ref()
            && at.elapsed() < FRESH
        {
            return body.clone();
        }
        let offer = mars.local_offer().await;
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0.0, |since| since.as_secs_f64());
        let said = crate::mars::capacity_view::view(&offer, now, &crate::zone::HostZone);
        let body = Arc::new(said.dumps().into_bytes());
        *held = Some((Instant::now(), body.clone()));
        *self.report.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) =
            Some((Instant::now(), Arc::new(offer.capacity)));
        body
    }

    /// The capacity report held, if one was read within `CAPACITY_STALE_S`.
    pub(super) fn held_report(&self) -> Option<Arc<Value>> {
        self.report
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .as_ref()
            .filter(|(at, _)| at.elapsed() < STALE)
            .map(|(_, report)| report.clone())
    }
}
