//! One owner for a prepared native turn's transport and durable lifecycle.
//!
//! Selection, composition and completion remain caller policy. Once they hand this coordinator an
//! opened session, a complete start and a complete end builder, there is only one order: prepare the
//! durable gate, run the ACP turn, and, if the gate committed, commit exactly one end before ending
//! live state. Every transport outcome is returned even when a record operation fails, so recovery
//! has the evidence and the durable start identity rather than a dropped error.

use mentis_record::write::{ActRecord, Appended};

use super::control::Controlled;
use super::drain::Admitted;
use super::durable::{DurableEnd, DurableStart};
use super::{NativeOutcome, NativeSession, PromptSpec};

/// Build the complete end record from retained native evidence. The coordinator validates it at the
/// durable seam; this callback cannot append or publish by itself.
pub type EndBuilder = Box<dyn FnOnce(&NativeOutcome) -> Result<ActRecord, String> + Send + 'static>;

#[derive(Clone, Debug)]
pub struct CoordinatedOutcome {
    pub outcome: NativeOutcome,
    /// Present exactly when `execution-started` committed, including if live publication failed.
    pub start: Option<Appended>,
    /// Present only after the run-end act committed. Its `live_error` preserves a later projection
    /// failure without pretending the durable end did not happen.
    pub end: Option<DurableEnd>,
    /// Preparation, end construction or end commit failed. The native outcome and committed start
    /// remain beside it for bounded recovery; nothing is silently retried.
    pub record_error: Option<String>,
}

/// Perform one already-open native session under one durable owner. The accepted drain guard is
/// held from before the durable start through the end append and live projection, then released on
/// every return path.
pub async fn perform(
    control: Controlled,
    admission: Admitted,
    session: NativeSession,
    start: DurableStart,
    prompt: PromptSpec,
    end: EndBuilder,
) -> CoordinatedOutcome {
    let request = start.record.caused_by.as_deref().unwrap_or_default();
    if !control.matches(&start.record.id, request) || admission.expectation() != Some(request) {
        let error =
            "native lifecycle control, drain admission and durable start must name one run/request"
                .to_owned();
        let outcome = session.refuse(error.clone(), None).await;
        return CoordinatedOutcome {
            outcome,
            start: None,
            end: None,
            record_error: Some(error),
        };
    }
    let (prompt, receipt) = match start.prepare(prompt) {
        Ok(prepared) => prepared,
        Err(error) => {
            let outcome = session.refuse(error.clone(), None).await;
            return CoordinatedOutcome {
                outcome,
                start: None,
                end: None,
                record_error: Some(error),
            };
        }
    };

    let outcome = session.prompt(prompt).finish().await;
    let committed = receipt.started();
    let Some(started) = committed.clone() else {
        // The gate itself refused, so there is no run to end. Its reason is retained in delivery
        // evidence; `record_error` is reserved for a failure outside that authoritative refusal.
        return CoordinatedOutcome {
            outcome,
            start: None,
            end: None,
            record_error: None,
        };
    };

    // ON A BLOCKING THREAD: building the end reads and writes the record and runs the render
    // engine over the reply, none of which may hold a thread that answers requests.
    let built = tokio::task::spawn_blocking(move || {
        let record = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| end(&outcome)));
        (record, outcome)
    })
    .await;
    let (record, outcome) = match built {
        Ok(built) => built,
        // The builder's own panic is caught above, so the thread itself cannot fail short of the
        // runtime shutting down.
        Err(error) => std::panic::resume_unwind(error.into_panic()),
    };
    let record = match record {
        Ok(Ok(record)) => record,
        Ok(Err(error)) => {
            return CoordinatedOutcome {
                outcome,
                start: Some(started),
                end: None,
                record_error: Some(format!("the native run end could not be built: {error}")),
            };
        }
        Err(_) => {
            return CoordinatedOutcome {
                outcome,
                start: Some(started),
                end: None,
                record_error: Some("the native run end builder panicked".into()),
            };
        }
    };
    match receipt.finish(record) {
        Ok(ended) => CoordinatedOutcome {
            outcome,
            start: Some(started),
            end: Some(ended),
            record_error: None,
        },
        Err(error) => CoordinatedOutcome {
            outcome,
            start: Some(started),
            end: None,
            record_error: Some(error),
        },
    }
}
