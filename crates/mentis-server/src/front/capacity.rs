//! The reading behind `GET /api/capacity`: one probe of the front's own MARS at a time, its answer
//! given again for a minute (`web.CAPACITY_FRESH_S`, `shared_answer`): every page that opens asks,
//! and a probe can start runtime processes.

use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub(super) const HANDLER: &str = "capacity";
const FRESH: Duration = Duration::from_secs(60);

#[derive(Default)]
pub(super) struct Reading(tokio::sync::Mutex<Option<(Instant, Arc<Vec<u8>>)>>);

impl Reading {
    pub(super) async fn answer(&self, mars: &crate::mars::Mars) -> Arc<Vec<u8>> {
        // Held across the probe, so whoever asks meanwhile is given its answer.
        let mut held = self.0.lock().await;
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
        body
    }
}
