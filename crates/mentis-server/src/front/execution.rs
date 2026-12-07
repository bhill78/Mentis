//! `GET /api/execution`: the composer's runtime/model picker (`web/__init__.py`), answered at the
//! connection because it reads MARS, behind the route's own door (`handlers::execution`).
//!
//! THE CATALOGUE IS HELD AS PYTHON HOLDS IT (`MentisService._backends`, WS-P). Once any answer is
//! held it is given at once, whatever its age; one older than `BACKENDS_REFRESH_S`, or from a MARS
//! link since replaced (its generation), has a newer one read in the background, one at a time.
//! Only when nothing was ever held does the caller wait for MARS (bounded by the native link's own
//! ask bound). An empty answer (MARS unreachable) is never kept. This read's waiting is exactly
//! Python's; whether reads should ever wait on MARS is the open owner decision (m3walks finding A),
//! not changed here. Capacity is never asked for: only the answer `/api/capacity` already holds
//! is laid over the contracts, as `runtime_contract` reads it (`capacity_view`, cached only).

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::Value;

use crate::mars::Mars;

pub(super) const HANDLER: &str = "execution";
/// `core.service.BACKENDS_REFRESH_S`.
const REFRESH: Duration = Duration::from_secs(45);

struct Held {
    at: Instant,
    generation: u64,
    backends: Arc<Vec<Value>>,
}

#[derive(Default)]
pub(super) struct Catalogue {
    held: std::sync::Mutex<Option<Held>>,
    flight: AtomicBool,
}

impl Catalogue {
    /// The last catalogue only; never refresh or ask MARS for a board read.
    pub(super) fn held_backends(&self) -> Option<Arc<Vec<Value>>> {
        self.held.lock().unwrap_or_else(|p| p.into_inner()).as_ref().map(|h| h.backends.clone())
    }
    /// `svc._backends()`.
    async fn backends(self: &Arc<Self>, mars: &Arc<Mars>) -> Arc<Vec<Value>> {
        let current = mars.local_generation();
        let (held, start) = {
            let held = self.held.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            match held.as_ref() {
                Some(kept) => {
                    let stale = current.is_some_and(|now| now != kept.generation)
                        || kept.at.elapsed() >= REFRESH;
                    let start = stale
                        && self
                            .flight
                            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                            .is_ok();
                    (Some(kept.backends.clone()), start)
                }
                None => (None, false),
            }
        };
        if let Some(backends) = held {
            if start {
                let catalogue = self.clone();
                let mars = mars.clone();
                tokio::spawn(async move {
                    let (generation, got) = read(&mars).await;
                    catalogue.keep(generation, &got);
                    catalogue.flight.store(false, Ordering::Release);
                });
            }
            return backends;
        }
        let (generation, got) = read(mars).await;
        self.keep(generation, &got);
        Arc::new(got)
    }

    /// `svc.runtime_names()`: every runtime MARS lists, available or not, from the held catalogue
    /// the picker reads.
    pub(super) async fn runtime_names(self: &Arc<Self>, mars: &Arc<Mars>) -> Vec<String> {
        let mut names: Vec<String> = self
            .backends(mars)
            .await
            .iter()
            .filter_map(|backend| backend.get("id").and_then(Value::as_str))
            .map(str::to_owned)
            .collect();
        names.sort();
        names
    }

    /// `_backends_keep`: only an answer that says something is kept.
    fn keep(&self, generation: u64, got: &[Value]) {
        if got.is_empty() {
            return;
        }
        *self.held.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(Held {
            at: Instant::now(),
            generation,
            backends: Arc::new(got.to_vec()),
        });
    }
}

/// `_backends_read`: the backends that are objects with an id.
async fn read(mars: &Mars) -> (u64, Vec<Value>) {
    let (generation, backends) = mars.local_backends().await;
    let backends = backends
        .into_iter()
        .filter(|b| match b.get("id") {
            None | Some(Value::Null) | Some(Value::Bool(false)) => false,
            Some(Value::String(id)) => !id.is_empty(),
            Some(Value::Number(n)) => n.as_f64() != Some(0.0),
            Some(Value::Array(a)) => !a.is_empty(),
            Some(Value::Object(o)) => !o.is_empty(),
            Some(Value::Bool(true)) => true,
        } && b.is_object())
        .collect();
    (generation, backends)
}

/// The answer's body.
pub(super) async fn answer(
    catalogue: &Arc<Catalogue>,
    capacity: &super::capacity::Reading,
    mars: &Arc<Mars>,
    workspace: &Path,
) -> Vec<u8> {
    let backends = catalogue.backends(mars).await;
    let held = capacity.held_report();
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |since| since.as_secs_f64());
    crate::mars::runtime_catalogue::execution(&backends, held.as_deref(), &resolved(workspace), now)
        .dumps()
        .into_bytes()
}

/// `str(pathlib.Path(workspace).resolve())`: absolute, symlinks followed where the path exists.
fn resolved(workspace: &Path) -> String {
    let absolute = std::path::absolute(workspace).unwrap_or_else(|_| workspace.to_owned());
    let found = absolute.canonicalize().unwrap_or(absolute.clone());
    let text = found.to_string_lossy().into_owned();
    // Windows' canonical form is verbatim (`\\?\C:\...`); `resolve()` keeps the drive form.
    match text.strip_prefix(r"\\?\") {
        Some(rest) if !absolute.to_string_lossy().starts_with(r"\\?\") && !rest.starts_with("UNC") => {
            rest.to_owned()
        }
        _ => text,
    }
}
