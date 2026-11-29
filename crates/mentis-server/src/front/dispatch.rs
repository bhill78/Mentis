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
    spawn(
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
        Vec::new(),
        false,
        logged,
    );
    answers::send_json(202, &json!({"accepted": true}).to_string(), false, true)
}

/// Native boot owns the one bounded recovery pass before it begins serving requests.
pub(super) fn recover_startup(shared: &std::sync::Arc<Shared>) {
    let Some(writer) = shared.writer() else {
        say("native startup recovery could not open the Brain writer");
        return;
    };
    let now = epoch();
    match crate::mars::permissions::retire_unconsumable(&writer, now) {
        Ok(retired) if !retired.is_empty() => say(&format!(
            "native startup retired {} abandoned permission question(s)",
            retired.len()
        )),
        Ok(_) => {}
        Err(error) => say(&format!(
            "native startup permission recovery failed: {error}"
        )),
    }

    let pass = fresh("opr");
    if pass.is_empty() {
        say("native startup delegation recovery could not make a pass identity");
        return;
    }
    let root = shared.mirror.brain().to_path_buf();
    let mut new_id = |prefix: &str| fresh(prefix);
    let shared_for_start = shared.clone();
    let recovery_writer = writer.clone();
    let mut start = move |prepared: crate::mars::recovery::PreparedRecovery| {
        let expectation = prepared.start.expectation.clone();
        let child_of = prepared.claim.dispatch.parent.clone().into_iter().collect();
        spawn_from_shared(
            &shared_for_start,
            recovery_writer.clone(),
            expectation,
            child_of,
            false,
            format!("recovery {}", prepared.claim.appended.id),
        );
        Ok(())
    };
    match crate::mars::recovery::run_pass(&writer, &root, now, &pass, &mut new_id, &mut start) {
        Ok(result) => {
            if !result.recovered.is_empty()
                || !result.not_recovered.is_empty()
                || !result.errors.is_empty()
            {
                say(&format!(
                    "native startup delegation recovery: {} started, {} closed, {} error(s)",
                    result.recovered.len(),
                    result.not_recovered.len(),
                    result.errors.len()
                ));
            }
            for error in result.errors {
                say(&format!("native startup delegation recovery: {error}"));
            }
        }
        Err(error) => say(&format!(
            "native startup delegation recovery failed: {error}"
        )),
    }
}

fn spawn_from_shared(
    shared: &std::sync::Arc<Shared>,
    writer: mentis_record::write::Writer,
    expectation: String,
    child_of: Vec<String>,
    resumed: bool,
    logged: String,
) {
    spawn(
        writer,
        expectation,
        shared.mars.clone(),
        shared.native_control.clone(),
        shared.native_drain.clone(),
        shared.native_grants.clone(),
        shared.mirror.brain().to_path_buf(),
        shared.workspace.clone(),
        shared.native_bridge.clone(),
        shared.native_via.clone(),
        child_of,
        resumed,
        logged,
    );
}

#[allow(clippy::too_many_arguments)]
fn spawn(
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
    child_of: Vec<String>,
    resumed: bool,
    logged: String,
) {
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
            child_of,
            resumed,
        )
        .await;
        if let Err(error) = result {
            say(&format!("native dispatch {logged} refused: {error}"));
        }
    });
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
    child_of: Vec<String>,
    resumed: bool,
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
        .dispatch(
            &mars,
            &control,
            &drain,
            &child_of,
            resumed,
            Cancellation::default(),
        )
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

fn fresh(prefix: &str) -> String {
    crate::session_grant::uuid4()
        .map(|uuid| format!("{prefix}-{}", uuid.replace('-', "")))
        .unwrap_or_default()
}

fn epoch() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0.0, |duration| duration.as_secs_f64())
}

fn refuse(status: u16, error: &str) -> Written {
    answers::send_json(status, &json!({"error": error}).to_string(), false, true)
}
