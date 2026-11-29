//! The private Python-to-native hand-off during the M4 launch transition.

use std::time::Duration;

use serde_json::{Map, Value, json};
use tokio::net::TcpStream;

use super::answers::{self, Written};
use super::door::read_body;
use super::head::Head;
use super::{Shared, say};
use crate::mars::Cancellation;
use crate::mars::handoff;
use crate::mars::production::{self, PromptAdmission, PromptRequest};

pub const PATH: &str = "/private/dispatch";
const BODY_MOST: u64 = 16 * 1024;
const OPEN_TIMEOUT: Duration = Duration::from_secs(20);
const CLEANUP_TIMEOUT: Duration = Duration::from_secs(2);
const PERMISSION_WAIT: Duration = Duration::from_secs(24 * 60 * 60);

pub(super) async fn answer(
    client: &mut TcpStream,
    head: &Head,
    buffer: &mut Vec<u8>,
    still_unread: &mut bool,
    shared: &Shared,
) -> Written {
    let length = head.content_length_if_framed();
    if length == 0 || length > BODY_MOST || head.has_value("Transfer-Encoding") {
        return refuse(400, "a native dispatch hand-off is one small JSON body");
    }
    let length = length as usize;
    if !read_body(client, buffer, length).await {
        return refuse(400, "the native dispatch hand-off ended before its body");
    }
    let body: Vec<u8> = buffer.drain(..length).collect();
    *still_unread = false;
    let expectation = serde_json::from_slice::<Value>(&body)
        .ok()
        .and_then(|value| {
            value
                .get("expectation")
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .filter(|value| !value.is_empty());
    let Some(expectation) = expectation else {
        return refuse(
            400,
            "a native dispatch hand-off names its durable expectation",
        );
    };
    let Some(writer) = shared.writer() else {
        return refuse(503, "the native dispatcher could not open the Brain writer");
    };

    let mars = shared.mars.clone();
    let control = shared.native_control.clone();
    let drain = shared.native_drain.clone();
    let grants = shared.native_grants.clone();
    let root = shared.mirror.brain().to_path_buf();
    let workspace = shared.workspace.clone();
    let bridge = shared.native_bridge.clone();
    let via = shared.native_via.clone();
    let logged = expectation.clone();
    tokio::spawn(async move {
        let result = perform(
            writer,
            expectation,
            mars,
            control,
            drain,
            grants,
            root,
            workspace,
            bridge,
            via,
        )
        .await;
        if let Err(error) = result {
            say(&format!("native dispatch {logged} refused: {error}"));
        }
    });
    answers::send_json(202, &json!({"accepted": true}).to_string(), false, true)
}

#[allow(clippy::too_many_arguments)]
async fn perform(
    writer: mentis_record::write::Writer,
    expectation: String,
    mars: std::sync::Arc<crate::mars::Mars>,
    control: crate::mars::control::Control,
    drain: crate::mars::drain::Drain,
    grants: super::native_grants::NativeGrants,
    root: std::path::PathBuf,
    workspace: std::path::PathBuf,
    bridge: String,
    via: String,
) -> Result<(), String> {
    let offers = mars.offers().await;
    let prepared = handoff::compose(
        &writer,
        expectation,
        handoff::Environment {
            root: &root,
            workspace: &workspace,
            offers: &offers,
            grants: &grants,
            bridge: &bridge,
            via: &via,
            project: None,
            meta: Map::new(),
            open_timeout: OPEN_TIMEOUT,
            cleanup_timeout: CLEANUP_TIMEOUT,
        },
    )?;
    let handoff::Prepared {
        authored,
        prompt,
        dispatch,
    } = prepared;
    let admission = if authored.managed.is_some() {
        PromptAdmission::Managed {
            prepared_payloads: prompt.prepared_payloads,
            reservation_id: None,
        }
    } else {
        PromptAdmission::Ordinary
    };
    let lifecycle = dispatch.lifecycle(
        writer,
        mars.runs().clone(),
        &root,
        PERMISSION_WAIT,
        PromptRequest {
            prompt: prompt.full,
            turn_timeout: None,
            admission,
            on_update: Box::new(|_| {}),
        },
    )?;
    let outcome = lifecycle
        .dispatch(&mars, &control, &drain, &[], false, Cancellation::default())
        .await?;
    match outcome {
        production::DispatchOutcome::Performed(outcome) => {
            if let Some(error) = outcome.record_error {
                return Err(format!(
                    "the run ended but its evidence did not commit: {error}"
                ));
            }
        }
        production::DispatchOutcome::Held { .. } => {}
    }
    Ok(())
}

fn refuse(status: u16, error: &str) -> Written {
    answers::send_json(status, &json!({"error": error}).to_string(), false, true)
}
