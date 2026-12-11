//! `POST /api/worker`, for the reads Rust owns. `docs/rust/R3-mirror.md`, section 5, in Python's order.
//!
//! **Every case that isn't "answer" sends the request on byte for byte,** and what is checked here is
//! never carried into Python: it checks a forwarded request again in full. Rust never refuses for a
//! mirror reason and never serves one. The two 403s here are the words Python would give for a grant
//! the mirror holds.

use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use mentis_ops::rules::permitted as rules;
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

use super::answers::{self, Written};
use super::checks;
use super::grants::{BODY_LOOK, Granted, Serve};
use super::head::Head;
use super::held::{BrainFile, ProcessWatch};
use super::native_grants;
use super::probe;
use super::tail::{self, OnFiles, Refused, SEND_BOUND, Tailed};
use super::{Shared, say};
use crate::artifacts;
use crate::brief_op;
use crate::leases;
use crate::object_worker_reads;
use crate::orient;
use crate::source_reads;
use crate::source_write;
use crate::turns;
use crate::worker_reads::{self, MOVED, Read};
use crate::workspace_objects;

/// The writer couldn't take a write just now: nothing was written, and it is answered busy.
pub const WRITER_BUSY: &str = "the writer is busy";
/// A read the record was too busy or slow for, within the agent lane's patience: answered busy.
pub const READ_BUSY: &str = "the record is busy";

/// What was decided about one request.
pub(super) enum Door {
    /// To Python, for this reason. Any body read is still in the buffer.
    Forward(&'static str),
    /// Rust owns it and couldn't do it just now, for this reason ([`WRITER_BUSY`], [`READ_BUSY`]):
    /// nothing was done, and it is answered `503` with `Retry-After`. **Never forwarded** (owner,
    /// 2026-11-29). Any body read is still in the buffer.
    Busy(&'static str),
    /// The whole answer has been handed to the socket.
    Answered { closes: bool },
    /// The client went while being answered.
    ClientGone,
    /// Past `SEND_BOUND`. The caller closes the socket, then drops this.
    Aborted(Box<AbortedHold>),
}

/// What an abort still holds until the socket has been closed.
pub(super) struct AbortedHold {
    pub hold: Option<TailHold>,
    pub id: u64,
}

pub(super) enum TailHold {
    Mirrored(tail::Held),
    Native(native_grants::Hold),
}

impl Drop for TailHold {
    fn drop(&mut self) {
        match self {
            TailHold::Mirrored(hold) => {
                let _ = hold;
            }
            TailHold::Native(hold) => {
                let _ = hold;
            }
        }
    }
}

/// The framing a body has to have for this door to read it. Otherwise it isn't read at all.
fn body_length(head: &Head, target: &str) -> Option<usize> {
    if target.contains('?')
        || head.get("Expect").is_some()
        || head.get("Transfer-Encoding").is_some()
        || head.refusal.is_some()
        || !head.has_value("Content-Length")
    {
        return None;
    }
    let length = head.content_length();
    (length > 0 && length <= BODY_LOOK).then_some(length as usize)
}

/// Reads to the end of a declared body. Nothing is taken out of `buffer`.
pub(super) async fn read_body(client: &mut TcpStream, buffer: &mut Vec<u8>, length: usize) -> bool {
    let mut chunk = [0; 16 * 1024];
    while buffer.len() < length {
        match client.read(&mut chunk).await {
            Ok(0) | Err(_) => return false,
            Ok(got) => buffer.extend_from_slice(&chunk[..got]),
        }
    }
    true
}

/// A read this door might answer.
struct Asked {
    /// What the mirror knows the grant by: the token's SHA-256.
    key: String,
    op: String,
    args: Map<String, Value>,
    /// The `corpus` the request names, if it names one.
    corpus: Option<String>,
}

/// What a request asks, or why this isn't a read this door answers. Order is Python's, up to the
/// mirror. `serde_json` accepts strictly less than `json.loads`, and what it refuses forwards.
fn asked(head: &Head, shared: &Shared, body: &[u8]) -> Result<Asked, &'static str> {
    if !checks::host_allowed(head.get("Host"), &shared.allowed_hosts) {
        return Err("host");
    }
    let presented = head.get(checks::GRANT_HEADER).unwrap_or("");
    if presented.is_empty() {
        return Err("no grant");
    }
    let content_type = head.get("Content-Type").unwrap_or("");
    let content_type = content_type.split(';').next().unwrap_or("");
    if !content_type
        .trim_matches(|c: char| c.is_ascii_whitespace())
        .eq_ignore_ascii_case("application/json")
    {
        return Err("content type");
    }
    let Ok(Value::Object(mut payload)) = serde_json::from_slice::<Value>(body) else {
        return Err("json");
    };
    let op = match payload.get("op") {
        Some(Value::String(op))
            if MOVED.contains(&op.as_str())
                || object_worker_reads::MOVED.contains(&op.as_str())
                || brief_op::MOVED.contains(&op.as_str())
                || op == "work_overview"
                || source_reads::MOVED.contains(&op.as_str())
                || (op == source_write::OP && shared.writes(source_write::FAMILY))
                || orient::MOVED.contains(&op.as_str())
                || (leases::MOVED.contains(&op.as_str()) && shared.writes("leases"))
                || ((artifacts::MOVED.contains(&op.as_str())
                    || workspace_objects::MOVED.contains(&op.as_str()))
                    && shared.writes("artifacts"))
                // The release operation has no Python implementation and no write family: it
                // delegates to the versioned mechanical tool, so the native door always owns it.
                || op == super::release::OP
                || turn_writes(shared, op) =>
        {
            op.clone()
        }
        _ => return Err("op"),
    };
    let args = match payload.remove("args") {
        None => Map::new(),
        Some(Value::Object(args)) => args,
        Some(_) => return Err("args"),
    };
    let corpus = match payload.remove("corpus") {
        None | Some(Value::Null) => None,
        Some(Value::String(corpus)) if corpus.is_empty() => None,
        Some(Value::String(corpus)) => Some(corpus),
        Some(_) => return Err("corpus"),
    };
    Ok(Asked {
        key: hex(Sha256::digest(presented.as_bytes()).as_slice()),
        op,
        args,
        corpus,
    })
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub(super) enum DoorGrant {
    Native(native_grants::Granted),
    Mirrored(Granted<ProcessWatch, BrainFile>),
}

impl DoorGrant {
    pub(super) fn grant(&self) -> &super::grants::Grant {
        match self {
            Self::Native(g) => &g.grant,
            Self::Mirrored(g) => &g.grant,
        }
    }
    /// What a request names this front's Brain by. A mirrored grant's pull says it. A native
    /// run's bridge was started with the Brain's path (`NativeGrants::mcp`'s `record`), while its
    /// grant's `corpus` is the Brain's identity, which managed delivery reads.
    fn named<'a>(&'a self, brain: &'a str) -> &'a str {
        match self {
            Self::Native(_) => brain,
            Self::Mirrored(g) => &g.corpus,
        }
    }
    /// Whether the grant is for the Brain this front serves. A native grant was made by this
    /// front, for it.
    fn of_this_brain(&self) -> bool {
        match self {
            Self::Native(_) => true,
            Self::Mirrored(g) => g.grant.corpus == g.corpus,
        }
    }
}

pub(super) fn check_grant(granted: &DoorGrant, shared: &Shared) -> Result<(), &'static str> {
    match granted {
        DoorGrant::Native(granted) => match tail::Barrier::check(granted) {
            Ok(hold) => {
                drop(hold);
                Ok(())
            }
            Err(Refused::Discard(why) | Refused::Forward(why)) => Err(why),
        },
        DoorGrant::Mirrored(granted) => {
            let barrier = OnFiles {
                brain: shared.mirror.brain(),
                boot: &granted.boot,
                owner: &granted.owner,
                watch: &*granted.watch,
            };
            match tail::Barrier::check(&barrier) {
                Ok(hold) => {
                    drop(hold);
                    Ok(())
                }
                Err(Refused::Discard(why)) => {
                    shared.mirror.discard_boot(&granted.boot);
                    Err(why)
                }
                Err(Refused::Forward(why)) => Err(why),
            }
        }
    }
}

/// `Forward` unless this is a read the mirror answers for, then its whole answer through the tail.
///
/// WHAT THE RUN RETRIEVED (delivery observability, O3): every call whose grant names an execution
/// is noted for that run's end act, whichever way it leaves this door -- answered here (size and
/// digest of the answer produced), handed to Python (`python`, its size not observed here), busy,
/// or refused. Nothing of the answer changes.
pub(super) async fn answer(
    client: &mut TcpStream,
    head: &Head,
    target: &str,
    buffer: &mut Vec<u8>,
    still_unread: &mut bool,
    shared: &Shared,
    client_closes: bool,
) -> Door {
    let mut seen = None;
    let door = answer_seen(
        client,
        head,
        target,
        buffer,
        still_unread,
        shared,
        client_closes,
        &mut seen,
    )
    .await;
    if let Some(seen) = seen {
        let answered_by = match &door {
            Door::Forward(_) => "python",
            Door::Busy(_) => "busy",
            Door::Answered { .. } | Door::ClientGone | Door::Aborted(_) => "native",
        };
        crate::retrieval::record(seen, answered_by);
    }
    door
}

#[allow(clippy::too_many_arguments)]
async fn answer_seen(
    client: &mut TcpStream,
    head: &Head,
    target: &str,
    buffer: &mut Vec<u8>,
    still_unread: &mut bool,
    shared: &Shared,
    client_closes: bool,
    seen: &mut Option<crate::retrieval::Seen>,
) -> Door {
    let Some(length) = body_length(head, target) else {
        return Door::Forward("framing");
    };
    if !read_body(client, buffer, length).await {
        return Door::Forward("body not whole");
    }
    let Asked {
        key,
        op,
        args,
        corpus,
    } = match asked(head, shared, &buffer[..length]) {
        Ok(asked) => asked,
        Err("host") => {
            let answered = answers::refused_host(head.get("Host"), false);
            buffer.drain(..length);
            *still_unread = false;
            if client.write_all(&answered.bytes).await.is_err() {
                return Door::ClientGone;
            }
            return Door::Answered {
                closes: answered.closes,
            };
        }
        Err(why) => return Door::Forward(why),
    };
    let granted = match shared.native_grants.serve(&key) {
        Some(granted) => DoorGrant::Native(granted),
        None => match shared.mirror.serve(&key) {
            Serve::Grant(granted) => DoorGrant::Mirrored(granted),
            Serve::Forward(why) => return Door::Forward(why),
        },
    };
    *seen = Some(crate::retrieval::Seen::new(
        granted
            .grant()
            .identity
            .as_ref()
            .and_then(|identity| identity.instance.as_deref()),
        &op,
        &args,
    ));
    // A MAGNET-SCOPED GRANT is confined per target against one Magnet's collection scope
    // (`worker._magnet_confined`). Python's mirror never carries one (`mirror.mirrored`); a natively
    // dispatched Magnet run's own does. The operations in [`MAGNET_NATIVE`] its narrowed set holds
    // are confined here (`magnet_scope::decide`, held to Python's case for case) and then answered
    // as any grant's; an operation the narrowed set doesn't hold is refused here as Python's door
    // refuses it, before any confinement (`web._routes`; `_authority_now` never moves a Magnet
    // scope). Every other operation it holds is handed to Python with the grant
    // (`connection::handed_over`).
    let magnet = rules::magnet_kind(&granted.grant().scope).is_some();
    // NOTHING BEYOND A MAGNET'S NARROWED SET IS JUDGED BY THE AUTHORITY IN FORCE: Python never
    // moves a Magnet scope (`_authority_now`), so such an op is refused below, before any branch
    // that would read the work's authority (`turns::admits_in_job`) or write.
    let mut magnet_refuses = false;
    if magnet {
        let allowed = rules::permitted(
            Some(&granted.grant().scope),
            granted.grant().operations.as_deref(),
        );
        if allowed.contains(&op.as_str())
            && !MAGNET_NATIVE.contains(&op.as_str())
            && !turns::MAGNET_SERVED.contains(&op.as_str())
            && !artifacts::MAGNET_SERVED.contains(&op.as_str())
        {
            return Door::Forward("a Magnet scope Python confines");
        }
        magnet_refuses = !allowed.contains(&op.as_str());
    }
    // Python resolves the path and words the refusal. Exactly the pull's says the same as it would.
    let brain = shared.mirror.brain().to_string_lossy();
    if corpus.is_some_and(|corpus| corpus != granted.named(&brain)) {
        return Door::Forward("corpus");
    }
    // Quick Ask's grant is mirrored for its `read_artifact` only: its other reads note deleted
    // material for the banner, in Python's memory.
    // `write_source` is refused natively, in Python's words: a Quick Ask never holds it.
    if granted.grant().scope == rules::TRANSIENT_SCOPE
        && !(op == "read_artifact" && shared.writes("artifacts"))
        && op != source_write::OP
    {
        return Door::Forward("transient scope");
    }
    // A WRITE IS NEVER FORWARDED AFTER RUST COMMITS IT: Python would write it again (a second
    // supply act, a second lease). So the tail's checks are asked first, and a refusal forwards
    // with nothing written; once the job has run, the tail sends what it committed whatever its
    // checks then say (`tail::answer_committed`).
    let writes = !magnet_refuses
        && ((artifacts::MOVED.contains(&op.as_str()) && shared.writes("artifacts"))
            || (leases::MOVED.contains(&op.as_str())
                && op != "resources"
                && shared.writes("leases"))
            || op == source_write::OP
            || op == super::release::OP
            || turn_writes(shared, &op));
    if writes
        && granted.of_this_brain()
        && let Err(why) = check_grant(&granted, shared)
    {
        return Door::Forward(why);
    }
    if !rules::repr_is_simple(&granted.grant().scope) || !rules::repr_is_simple(&op) {
        return Door::Forward("repr");
    }
    let (status, body) = if !granted.of_this_brain() {
        (403, rules::refused_body(rules::OTHER_CORPUS_WORDS))
    } else {
        let mut allowed = rules::permitted(
            Some(&granted.grant().scope),
            granted.grant().operations.as_deref(),
        );
        // THE AUTHORITY IN FORCE, BEFORE THE OPERATION'S SHAPE: Python's door refuses an
        // organising operation here, in the effective scope's exact words. This includes an
        // operation added after the grant was minted: once the current authority admits it, the
        // same native handler owns it. The write job still asks again at its own record position
        // before it writes anything.
        let organising_not_minted = !allowed.contains(&op.as_str())
            && matches!(granted.grant().scope.as_str(), "worker" | "organising")
            && rules::permitted(Some("organising"), None).contains(&op.as_str());
        let authority_refusal = if turns::admits_in_job(&op) || organising_not_minted {
            match authority_now(&granted, shared).await {
                Ok((scope, held)) if !held.contains(&op.as_str()) => {
                    Some((403, rules::not_permitted_body(&op, Some(&scope), &held)))
                }
                Ok((_, held)) => {
                    allowed = held;
                    None
                }
                Err(why) => return forward_or_busy(why),
            }
        } else {
            None
        };
        // (A Magnet exchange's write is confined in its own job, inside its op key: `turns`,
        // `artifacts`.)
        let confined = if magnet
            && allowed.contains(&op.as_str())
            && !turns::MAGNET_SERVED.contains(&op.as_str())
            && !artifacts::MAGNET_SERVED.contains(&op.as_str())
        {
            match magnet_confined(&op, &args, &granted, shared).await {
                Ok(refused) => refused,
                Err(why) => return forward_or_busy(why),
            }
        } else {
            None
        };
        if let Some(refused) = authority_refusal {
            refused
        } else if let Some(refused) = confined {
            refused
        } else if magnet_refuses {
            (
                403,
                rules::not_permitted_body(&op, Some(&granted.grant().scope), &allowed),
            )
        } else if allowed.contains(&op.as_str()) && artifacts::MOVED.contains(&op.as_str()) {
            match artifact_answer(&op, &args, &granted, shared).await {
                Ok(answered) => answered,
                Err(why) => return forward_or_busy(why),
            }
        } else if op == source_write::OP {
            // The owner's later word may widen or narrow it, so the job asks the record.
            match source_answer(&args, &granted, shared).await {
                Ok(answered) => answered,
                Err(why) => return forward_or_busy(why),
            }
        } else if allowed.contains(&op.as_str()) && workspace_objects::MOVED.contains(&op.as_str())
        {
            match workspace_answer(&args, &granted, shared).await {
                Ok(answered) => answered,
                Err(why) => return forward_or_busy(why),
            }
        } else if op == super::release::OP
            && (allowed.contains(&op.as_str()) || turns::admits_in_job(&op))
        {
            super::release::answer(&args, &granted, shared).await
        } else if turns::MOVED.contains(&op.as_str())
            && (allowed.contains(&op.as_str()) || turns::admits_in_job(&op))
        {
            match turn_answer(&op, &args, &granted, shared).await {
                Ok(answered) => answered,
                Err(why) => return forward_or_busy(why),
            }
        } else if allowed.contains(&op.as_str()) && leases::MOVED.contains(&op.as_str()) {
            match lease_answer(&op, &args, &granted, shared).await {
                Ok(answered) => answered,
                Err(why) => return forward_or_busy(why),
            }
        } else if allowed.contains(&op.as_str())
            && orient::MOVED.contains(&op.as_str())
            && orient::asks_whole(&args)
        {
            match whole_orientation(&args, &granted, shared).await {
                Ok(answered) => answered,
                Err(why) => return forward_or_busy(why),
            }
        } else if allowed.contains(&op.as_str()) && orient::MOVED.contains(&op.as_str()) {
            let record = shared.context.record.clone();
            let here = granted
                .grant()
                .identity
                .as_ref()
                .and_then(|identity| identity.conversation.clone());
            let patience = shared
                .flights
                .lanes()
                .read_patience(super::lanes::Lane::Agent);
            let read = tokio::task::spawn_blocking(move || {
                crate::pressure::within(patience, || orient::read(&args, &*record, here.as_deref()))
            })
            .await;
            match read {
                Ok(Read::Body(body)) => (200, String::from_utf8_lossy(&body).into_owned()),
                Ok(Read::NotOwned) => return Door::Forward("not owned"),
                Ok(Read::Unavailable) => return Door::Forward("record unreadable"),
                Ok(Read::Busy) => return Door::Busy(READ_BUSY),
                Err(panicked) => {
                    say(&format!("worker read panicked: {panicked}"));
                    return Door::Forward("not owned");
                }
            }
        } else if allowed.contains(&op.as_str()) && source_reads::MOVED.contains(&op.as_str()) {
            let record = shared.context.record.clone();
            let window = shared.context.window.clone();
            let patience = shared
                .flights
                .lanes()
                .read_patience(super::lanes::Lane::Agent);
            let read = tokio::task::spawn_blocking(move || {
                crate::pressure::within(patience, || {
                    source_reads::read(&op, &args, &*record, &window)
                })
            })
            .await;
            match read {
                Ok(Read::Body(body)) => (200, String::from_utf8_lossy(&body).into_owned()),
                Ok(Read::NotOwned) => return Door::Forward("not owned"),
                Ok(Read::Unavailable) => return Door::Forward("record unreadable"),
                Ok(Read::Busy) => return Door::Busy(READ_BUSY),
                Err(panicked) => {
                    say(&format!("worker read panicked: {panicked}"));
                    return Door::Forward("not owned");
                }
            }
        } else if allowed.contains(&op.as_str())
            && object_worker_reads::MOVED.contains(&op.as_str())
        {
            let record = shared.context.record.clone();
            let window = shared.context.window.clone();
            let identity = object_worker_reads::ReadIdentity {
                execution: granted
                    .grant()
                    .identity
                    .as_ref()
                    .and_then(|identity| identity.instance.clone()),
            };
            let patience = shared
                .flights
                .lanes()
                .read_patience(super::lanes::Lane::Agent);
            let read = tokio::task::spawn_blocking(move || {
                crate::pressure::within(patience, || {
                    object_worker_reads::read(&op, &args, &*record, &window, &identity)
                })
            })
            .await;
            match read {
                Ok(Read::Body(body)) => (200, String::from_utf8_lossy(&body).into_owned()),
                Ok(Read::NotOwned) => return Door::Forward("not owned"),
                Ok(Read::Unavailable) => return Door::Forward("record unreadable"),
                Ok(Read::Busy) => return Door::Busy(READ_BUSY),
                Err(panicked) => {
                    say(&format!("worker read panicked: {panicked}"));
                    return Door::Forward("not owned");
                }
            }
        } else if allowed.contains(&op.as_str()) && brief_op::MOVED.contains(&op.as_str()) {
            // COMPOSED FOR WHOEVER THE GRANT NAMES, over the kept current work
            let record = shared.context.record.clone();
            let kept = shared.context.current_work.clone();
            let root = shared.context.brain.clone();
            let identity = granted.grant().identity.clone().unwrap_or_default();
            let asker = brief_op::Asker {
                participant: identity.participant,
                conversation: identity.conversation,
                expectation: identity.expectation,
            };
            let patience = shared
                .flights
                .lanes()
                .read_patience(super::lanes::Lane::Agent);
            let read = tokio::task::spawn_blocking(move || {
                crate::pressure::within(patience, || {
                    brief_op::read_brief(&args, &*record, &kept, &root, &asker)
                })
            })
            .await;
            match read {
                Ok(Read::Body(body)) => (200, String::from_utf8_lossy(&body).into_owned()),
                Ok(Read::NotOwned) => return Door::Forward("not owned"),
                Ok(Read::Unavailable) => return Door::Forward("record unreadable"),
                Ok(Read::Busy) => return Door::Busy(READ_BUSY),
                Err(panicked) => {
                    say(&format!("worker read panicked: {panicked}"));
                    return Door::Forward("not owned");
                }
            }
        } else if allowed.contains(&op.as_str()) && op == "work_overview" {
            // FROM THE KEPT MODEL (`mentis_ops::current_work`), as Python answers it from its own;
            // a model that is not current, or an item Python words, forwards
            let record = shared.context.record.clone();
            let kept = shared.context.current_work.clone();
            let root = shared.context.brain.clone();
            let patience = shared
                .flights
                .lanes()
                .read_patience(super::lanes::Lane::Agent);
            let read = tokio::task::spawn_blocking(move || {
                crate::pressure::within(patience, || {
                    crate::work_overview_op::read(&args, &*record, &kept, &root)
                })
            })
            .await;
            match read {
                Ok(Read::Body(body)) => (200, String::from_utf8_lossy(&body).into_owned()),
                Ok(Read::NotOwned) => return Door::Forward("not owned"),
                Ok(Read::Unavailable) => return Door::Forward("record unreadable"),
                Ok(Read::Busy) => return Door::Busy(READ_BUSY),
                Err(panicked) => {
                    say(&format!("worker read panicked: {panicked}"));
                    return Door::Forward("not owned");
                }
            }
        } else if allowed.contains(&op.as_str()) {
            let record = shared.context.record.clone();
            let at = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0.0, |since| since.as_secs_f64());
            let patience = shared
                .flights
                .lanes()
                .read_patience(super::lanes::Lane::Agent);
            let window = shared.context.window.clone();
            let read = tokio::task::spawn_blocking(move || {
                crate::pressure::within(patience, || {
                    worker_reads::read_with(&op, &args, &*record, at, Some(&window))
                })
            })
            .await;
            match read {
                Ok(Read::Body(body)) => (200, String::from_utf8_lossy(&body).into_owned()),
                Ok(Read::NotOwned) => return Door::Forward("not owned"),
                Ok(Read::Unavailable) => return Door::Forward("record unreadable"),
                Ok(Read::Busy) => return Door::Busy(READ_BUSY),
                Err(panicked) => {
                    say(&format!("worker read panicked: {panicked}"));
                    return Door::Forward("not owned");
                }
            }
        } else {
            (
                403,
                rules::not_permitted_body(&op, Some(&granted.grant().scope), &allowed),
            )
        }
    };
    if let Some(seen) = seen.as_mut() {
        seen.answered(status, &body);
    }
    let answered = answers::send_json(status, &body, false, client_closes);
    through_the_tail(
        client,
        buffer,
        length,
        still_unread,
        shared,
        &granted,
        answered,
        writes,
    )
    .await
}

/// The operations a Magnet-scoped grant is confined for here (`magnet_scope::decide`) and then
/// answered as any grant's: the Source reads, reads of the grant's Participant and execution at
/// most (`worker_reads`,
/// `object_worker_reads`' `check_rendering`, a Conversation's `orient`), `read_artifact` (its reach
/// is `artifacts::reachable`'s, this Magnet's own material first), and the leases, held by the
/// grant's Participant and execution as any grant's are (`worker._resource_operation`). The
/// exchange's writes are confined inside their own op keys (`turns::MAGNET_SERVED`,
/// `artifacts::MAGNET_SERVED`). Every other operation it may call is Python's, with its grant
/// handed over.
const MAGNET_NATIVE: [&str; 15] = [
    "sources",
    "source_history",
    "source_links",
    "read_source",
    "search_sources",
    "kinds",
    "read_artifact",
    "capabilities",
    "history",
    "resolve",
    "orient",
    "check_rendering",
    "claim_resource",
    "release_resource",
    "resources",
];

/// `worker._magnet_confined` for one of [`MAGNET_NATIVE`]: `Ok(None)` to answer it as any grant's,
/// `Ok(Some(refusal))` in Python's words, and `Err` to forward (Python decides) or answer busy. Read
/// in one writer job, which writes only the note of a read the owner authorized outside the
/// Magnet's collection (`magnet-outside-source-read`, once per execution and target), so a grant
/// that no longer stands is not asked.
async fn magnet_confined(
    op: &str,
    args: &Map<String, Value>,
    granted: &DoorGrant,
    shared: &Shared,
) -> Result<Option<(u16, String)>, &'static str> {
    let grant = granted.grant();
    let identity = grant.identity.clone().unwrap_or_default();
    let Some(parsed) = mentis_ops::pyjson::loads(&Value::Object(args.clone()).to_string()) else {
        return Err("arguments pyjson can't hold");
    };
    let writer = shared
        .writer()
        .ok_or("no writer to read a Magnet's scope through")?;
    check_grant(granted, shared)?;
    let root = shared.mirror.brain().to_path_buf();
    let (scope, name) = (grant.scope.clone(), op.to_owned());
    let ran = tokio::task::spawn_blocking(move || {
        writer.run(move |tx| {
            let granted = crate::magnet_scope::Granted {
                scope: &scope,
                expectation: identity.expectation.as_deref(),
                run: identity.run.as_deref(),
                participant: identity.participant.as_deref(),
                execution: identity.instance.as_deref(),
                runtime: identity.runtime.as_deref(),
            };
            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0.0, |since| since.as_secs_f64());
            let mut next = new_id;
            let mut stamp = crate::magnet_scope::Stamp {
                now,
                new_id: &mut next,
            };
            crate::magnet_scope::decide(tx, &root, &granted, &mut stamp, &name, &parsed)
        })
    })
    .await;
    match ran {
        Ok(Ok(crate::magnet_scope::Decision::Allowed)) => Ok(None),
        Ok(Ok(crate::magnet_scope::Decision::Refused(why))) => {
            let refused = leases::structured_with_message(
                op,
                "place",
                why.clone(),
                crate::magnet_scope::RECOVERY
                    .iter()
                    .map(|r| (*r).to_owned())
                    .collect(),
                Some(crate::magnet_scope::WHO.to_owned()),
                why,
            );
            Ok(Some((refused.status, refused.body.dumps())))
        }
        Ok(Ok(crate::magnet_scope::Decision::Python(why))) => {
            say(&format!("a Magnet scope is Python's to confine: {why}"));
            Err("a Magnet scope Python confines")
        }
        Ok(Err(e)) if writer_busy(&e) => Err(WRITER_BUSY),
        Ok(Err(e)) => {
            say(&format!(
                "a Magnet scope could not be read, so Python confines it: {e}"
            ));
            Err("a Magnet scope Python confines")
        }
        Err(_) => {
            say("the Magnet scope job panicked");
            Err("a Magnet scope Python confines")
        }
    }
}

/// `orient` of the whole Brain. What the caller may do is answered under the authority in force:
/// a dispatched run's is read from the record (`web._authority_now`), any other grant's is the
/// grant's own.
/// The door's `_authority_now`: the existing writer-backed authority reading, including the
/// effective scope Python uses to word a refusal. A session has no request authority to refresh.
pub(super) async fn authority_now(
    granted: &DoorGrant,
    shared: &Shared,
) -> Result<(String, Vec<&'static str>), &'static str> {
    let grant = granted.grant();
    let scope = grant.scope.clone();
    let operations = grant.operations.clone();
    let expectation = grant
        .identity
        .as_ref()
        .and_then(|identity| identity.expectation.clone())
        .filter(|expectation| !expectation.is_empty())
        .filter(|_| matches!(scope.as_str(), "organising" | "worker"));
    let Some(expectation) = expectation else {
        let held = rules::permitted(Some(&scope), operations.as_deref());
        return Ok((scope, held));
    };
    let writer = shared.writer().ok_or("no writer")?;
    let brain = shared.mirror.brain().to_path_buf();
    let read = tokio::task::spawn_blocking(move || {
        crate::mars::authority::permitted_now(&writer, brain, scope, operations, expectation)
    })
    .await;
    match read {
        Ok(Ok(now)) => Ok(now),
        Ok(Err(error)) if writer_busy(&error) => Err(WRITER_BUSY),
        Ok(Err(_)) => Err("record unreadable"),
        Err(panicked) => {
            say(&format!("authority read panicked: {panicked}"));
            Err("record unreadable")
        }
    }
}

async fn whole_orientation(
    args: &Map<String, Value>,
    granted: &DoorGrant,
    shared: &Shared,
) -> Result<(u16, String), &'static str> {
    let grant = granted.grant();
    let expectation = grant
        .identity
        .as_ref()
        .and_then(|identity| identity.expectation.clone())
        .filter(|expectation| !expectation.is_empty())
        .filter(|_| matches!(grant.scope.as_str(), "organising" | "worker"));
    // The authority reading is the writers' own, so it is asked of the writer: that job reads and
    // writes nothing.
    let writer = match &expectation {
        Some(_) => Some(shared.writer().ok_or("no writer")?),
        None => None,
    };
    let brain = shared.mirror.brain().to_path_buf();
    let path = match granted {
        DoorGrant::Mirrored(held) => held.corpus.clone(),
        DoorGrant::Native(_) => brain.to_string_lossy().into_owned(),
    };
    let scope = grant.scope.clone();
    let operations = grant.operations.clone();
    let record = shared.context.record.clone();
    let args = args.clone();
    let patience = shared
        .flights
        .lanes()
        .read_patience(super::lanes::Lane::Agent);
    let read = tokio::task::spawn_blocking(move || {
        let may = match (writer, expectation) {
            (Some(writer), Some(expectation)) => {
                match crate::mars::authority::permitted_now(
                    &writer,
                    brain,
                    scope.clone(),
                    operations,
                    expectation,
                ) {
                    Ok((_, may)) => may,
                    Err(error) if writer_busy(&error) => return Err(WRITER_BUSY),
                    Err(error) => {
                        say(&format!("orient forwards: {error}"));
                        return Err("the authority in force could not be read");
                    }
                }
            }
            _ => rules::permitted(Some(&scope), operations.as_deref()),
        };
        let caller = orient::Caller {
            path,
            may,
            session: scope == crate::session_grant::SESSION_SCOPE,
        };
        let at = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0.0, |since| since.as_secs_f64());
        Ok(crate::pressure::within(patience, || {
            orient::read_whole(&*record, &caller, &args, at)
        }))
    })
    .await;
    match read {
        Ok(Ok(Read::Body(body))) => Ok((200, String::from_utf8_lossy(&body).into_owned())),
        Ok(Ok(Read::NotOwned)) => Err("not owned"),
        Ok(Ok(Read::Unavailable)) => Err("record unreadable"),
        Ok(Ok(Read::Busy)) => Err(READ_BUSY),
        Ok(Err(why)) => Err(why),
        Err(panicked) => {
            say(&format!("worker read panicked: {panicked}"));
            Err("not owned")
        }
    }
}

/// A lease op through the M2 writer: one job holds the op key's look, the op and the key's act.
/// Every reason not to answer is a forward with nothing written. A write must carry an `op_key`
/// (the bridge keys every write). Nothing forwards after the job commits: see `answer`.
async fn lease_answer(
    op: &str,
    args: &Map<String, Value>,
    granted: &DoorGrant,
    shared: &Shared,
) -> Result<(u16, String), &'static str> {
    let identity = granted
        .grant()
        .identity
        .clone()
        .ok_or("no identity mirrored")?;
    let session = granted.grant().scope == crate::session_grant::SESSION_SCOPE;
    let participant = identity
        .participant
        .filter(|p| !p.is_empty())
        .ok_or("no participant")?;
    if op != "resources"
        && !matches!(args.get("op_key"), Some(Value::String(k)) if !k.trim().is_empty())
    {
        return Err("a write with no op_key");
    }
    let Some(parsed) = mentis_ops::pyjson::loads(&Value::Object(args.clone()).to_string()) else {
        return Err("arguments pyjson can't hold");
    };
    let writer = shared.writer().ok_or("no writer")?;
    let who = leases::Holder {
        participant,
        execution: identity.instance,
        runtime: identity.runtime,
        node: None,
        session,
    };
    let op = op.to_owned();
    // Asked inside the job, of the mirror and this front's own session grants as they stand then.
    let mirror = shared.mirror.clone();
    let native = shared.native_grants.clone();
    let ran = tokio::task::spawn_blocking(move || {
        writer.run(move |tx| {
            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0.0, |since| since.as_secs_f64());
            let mut next = || new_id("opr");
            let session_held =
                |execution: &str| native.session_held(execution) || mirror.session_held(execution);
            let mut world = leases::World {
                now,
                new_id: &mut next,
                session_held: &session_held,
            };
            leases::answer(tx, &op, &who, &parsed, &mut world)
        })
    })
    .await;
    job_answered(ran, "lease")
}

/// An artifact op through the M2 writer, as [`lease_answer`] does a lease op. The grant's identity
/// routes it; what it may reach is read from the record inside the job. `return_artifact` must
/// carry an `op_key`, as every keyed write must. `read_artifact` isn't keyed in Python either.
async fn artifact_answer(
    op: &str,
    args: &Map<String, Value>,
    granted: &DoorGrant,
    shared: &Shared,
) -> Result<(u16, String), &'static str> {
    let identity = granted
        .grant()
        .identity
        .clone()
        .ok_or("no identity mirrored")?;
    let quick = granted.grant().scope == rules::TRANSIENT_SCOPE;
    // A Magnet-scoped grant's `read_artifact` was confined at the door; its `return_artifact` is
    // confined in the job, inside its key.
    let magnet = rules::magnet_kind(&granted.grant().scope).is_some();
    if !(quick
        || magnet
        || matches!(
            granted.grant().scope.as_str(),
            "worker" | "organising" | "manual-session"
        ))
    {
        return Err("a scope whose reach is Python's");
    }
    if !quick && identity.participant.as_deref().is_none_or(str::is_empty) {
        return Err("no participant");
    }
    if op == "return_artifact"
        && !matches!(args.get("op_key"), Some(Value::String(k)) if !k.trim().is_empty())
    {
        return Err("a write with no op_key");
    }
    let Some(parsed) = mentis_ops::pyjson::loads(&Value::Object(args.clone()).to_string()) else {
        return Err("arguments pyjson can't hold");
    };
    let writer = shared.writer().ok_or("no writer")?;
    let grant = artifacts::Grant {
        scope: granted.grant().scope.clone(),
        participant: identity.participant,
        execution: identity.instance,
        runtime: identity.runtime,
        expectation: identity.expectation,
        conversation: identity.conversation,
        delivered: granted.grant().delivered.clone(),
        operations: granted.grant().operations.clone(),
        run: identity.run.clone(),
        persona: identity.persona.clone(),
        host: identity.host.clone(),
    };
    let root = shared.mirror.brain().to_path_buf();
    let op = op.to_owned();
    let context = shared.context.clone();
    let reach = reach_request(&grant, &parsed);
    let ran = tokio::task::spawn_blocking(move || {
        // The object references on the request's asking Turns and its lineage, read by the engine
        // before the job (never inside it), so its reach can follow them; unread, they forward.
        let objects = reach
            .as_deref()
            .and_then(|exp| {
                let engine = crate::objectref::Engine {
                    window: &context.window,
                    record: &*context.record,
                    class: mentis_record::ReadClass::Foreground,
                };
                crate::objectref::read_reach(&engine, &root, exp).ok()
            });
        writer.run(move |tx| {
            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0.0, |since| since.as_secs_f64());
            let mut next = new_id;
            let mut world = artifacts::World {
                now,
                root: &root,
                new_id: &mut next,
            };
            artifacts::answer_with_objects(tx, &op, &grant, &parsed, &mut world, objects.as_ref())
        })
    })
    .await;
    job_answered(ran, "artifact")
}

/// `workspace_objects`: the workspace's file read first, then one writer job that writes nothing and
/// answers it only as the record lets this run be told (`crate::workspace_objects`).
async fn workspace_answer(
    args: &Map<String, Value>,
    granted: &DoorGrant,
    shared: &Shared,
) -> Result<(u16, String), &'static str> {
    let identity = granted
        .grant()
        .identity
        .clone()
        .ok_or("no identity mirrored")?;
    let Some(parsed) = mentis_ops::pyjson::loads(&Value::Object(args.clone()).to_string()) else {
        return Err("arguments pyjson can't hold");
    };
    let writer = shared.writer().ok_or("no writer")?;
    let grant = artifacts::Grant {
        scope: granted.grant().scope.clone(),
        participant: identity.participant,
        execution: identity.instance,
        runtime: identity.runtime,
        expectation: identity.expectation,
        conversation: identity.conversation,
        delivered: granted.grant().delivered.clone(),
        operations: granted.grant().operations.clone(),
        run: identity.run,
        persona: identity.persona,
        host: identity.host,
    };
    let root = shared.mirror.brain().to_path_buf();
    let wid = args
        .get("workspace")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let context = shared.context.clone();
    let reach = reach_request(&grant, &parsed);
    let ran = tokio::task::spawn_blocking(move || {
        let manifest = wid.and_then(|wid| workspace_objects::load(&root, &wid));
        let objects = reach
            .as_deref()
            .and_then(|exp| {
                let engine = crate::objectref::Engine {
                    window: &context.window,
                    record: &*context.record,
                    class: mentis_record::ReadClass::Foreground,
                };
                crate::objectref::read_reach(&engine, &root, exp).ok()
            });
        writer.run(move |tx| {
            workspace_objects::answer_with_objects(
                tx,
                &root,
                &grant,
                &parsed,
                manifest.as_ref(),
                objects.as_ref(),
            )
        })
    })
    .await;
    job_answered(ran, "workspace read")
}

/// The request whose reach the engine reads before a job: the grant's, or for a hand-started
/// session the one it names in `under` (whether it carries it is the job's to say,
/// `session_work::carried_grant`; reading a request's object references writes nothing).
fn reach_request(grant: &artifacts::Grant, args: &mentis_ops::pyjson::Py) -> Option<String> {
    if grant.scope == "manual-session" {
        return match args.get("under") {
            Some(mentis_ops::pyjson::Py::Str(u)) if !u.trim().is_empty() => {
                Some(u.trim().to_owned())
            }
            _ => None,
        };
    }
    grant.expectation.clone().filter(|e| !e.is_empty())
}

/// A door write job's end, for the door: its answer, or a forward. A job that forwarded was rolled
/// back (`leases::rolled_back`), so nothing of it is written and Python answers it whole.
fn job_answered(
    ran: Result<Result<leases::Answer, mentis_record::write::WriteError>, tokio::task::JoinError>,
    what: &str,
) -> Result<(u16, String), &'static str> {
    match ran {
        Ok(Ok(leases::Answer { status, body })) => Ok((status, body.dumps())),
        Ok(Err(e)) if writer_busy(&e) => Err(WRITER_BUSY),
        Ok(Err(e)) if leases::unwritten(&e).is_some() => {
            let leases::Answer { status, body } = leases::unwritten(&e).expect("just read");
            Ok((status, body.dumps()))
        }
        Ok(Err(e)) => match leases::forwarded(&e) {
            Some(why) => {
                say(&format!("a {what} op forwards: {why}"));
                Err("the write job forwarded")
            }
            None => Err("the writer did not take it"),
        },
        Err(_) => {
            say(&format!("the {what} job panicked"));
            Err("the write job panicked")
        }
    }
}

/// The writer couldn't take the job just now, and nothing of it was written: its queue was full,
/// its lock stayed held, or the wait for it ran out. Busy, never forwarded: Python's write would wait
/// on the same writer.
pub(super) fn writer_busy(error: &mentis_record::write::WriteError) -> bool {
    use mentis_record::write::WriteError;
    matches!(
        error,
        WriteError::QueueFull | WriteError::WriterLockBusy | WriteError::Cancelled
    )
}

/// A job's reason not to answer: busy if the writer was, else a forward.
fn forward_or_busy(why: &'static str) -> Door {
    if why == WRITER_BUSY || why == READ_BUSY {
        Door::Busy(why)
    } else {
        Door::Forward(why)
    }
}

/// Whether `op` is a Turn op whose family `MENTIS_RUST_WRITES` names.
fn turn_writes(shared: &Shared, op: &str) -> bool {
    turns::family(op).is_some_and(|f| shared.writes(f) || shared.writes(op))
}

/// Whether this front names every family this door writes (as TEST and DAY-TO-DAY do), so that
/// a request whose op is not yet read is one this door would answer whatever its op (the agent
/// door's retired reasons met before the op, `forwards::RETIRED_BEFORE_OP`).
pub(super) fn names_every_family(shared: &Shared) -> bool {
    every_family(&|family| shared.writes(family))
}

fn every_family(writes: &dyn Fn(&str) -> bool) -> bool {
    ["leases", "artifacts", source_write::FAMILY]
        .iter()
        .all(|family| writes(family))
        && turns::MOVED
            .iter()
            .all(|op| turns::family(op).is_none_or(|family| writes(family) || writes(op)))
}

#[cfg(test)]
mod every_family_tests {
    use super::every_family;

    #[test]
    fn the_core_writes_name_every_family_the_agent_door_writes_and_one_less_does_not() {
        let core: Vec<&str> = mentis_install::runtime::CORE_WRITES.split(',').collect();
        assert!(every_family(&|family| core.contains(&family)));
        assert!(!every_family(&|_| false));
        for missing in [
            "leases",
            "artifacts",
            "write_source",
            "respond",
            "fills",
            "posting",
        ] {
            let named = |family: &str| family != missing && core.contains(&family);
            // `posting` is the post door's, not this door's.
            assert_eq!(every_family(&named), missing == "posting", "{missing}");
        }
    }
}

/// A Turn op through the M2 writer, as [`artifact_answer`] does an artifact op: the grant's
/// identity routes it, the render bundle is read before the job, and the job writes the Turn,
/// reads authority from the record and checks the Turn's rendering in one transaction. A dispatched
/// run's bridge keys every such write, so one without an `op_key` forwards.
async fn turn_answer(
    op: &str,
    args: &Map<String, Value>,
    granted: &DoorGrant,
    shared: &Shared,
) -> Result<(u16, String), &'static str> {
    let identity = granted
        .grant()
        .identity
        .clone()
        .ok_or("no identity mirrored")?;
    if !matches!(granted.grant().scope.as_str(), "worker" | "organising")
        && !(granted.grant().scope == "manual-session" && turns::SESSION_SERVED.contains(&op))
        && !(rules::magnet_kind(&granted.grant().scope).is_some()
            && turns::MAGNET_SERVED.contains(&op))
    {
        return Err("a scope whose reach is Python's");
    }
    if identity.participant.as_deref().is_none_or(str::is_empty) {
        return Err("no participant");
    }
    if !matches!(args.get("op_key"), Some(Value::String(k)) if !k.trim().is_empty()) {
        return Err("a write with no op_key");
    }
    let Some(parsed) = mentis_ops::pyjson::loads(&Value::Object(args.clone()).to_string()) else {
        return Err("arguments pyjson can't hold");
    };
    let window = shared.context.window.clone();
    let bundle = std::sync::Arc::new(
        window
            .bundle()
            .map_err(|_| "a render bundle Python words")?,
    );
    let writer = shared.writer().ok_or("no writer")?;
    let grant = artifacts::Grant {
        scope: granted.grant().scope.clone(),
        participant: identity.participant,
        execution: identity.instance,
        runtime: identity.runtime,
        expectation: identity.expectation,
        conversation: identity.conversation,
        delivered: granted.grant().delivered.clone(),
        operations: granted.grant().operations.clone(),
        run: identity.run.clone(),
        persona: identity.persona.clone(),
        host: identity.host.clone(),
    };
    let op = op.to_owned();
    let report_at = shared.native_via.clone();
    // What the render engine says of the objects a reply references (for `objectref::refusal`)
    // AND of the objects this request's asking Turns/lineage reference (for `artifacts::reachable`
    // in `respond` carrying an `adm-` part or `delegate` handing on `artifacts`) is read before
    // the writer job, never inside it.
    let mut exact: Option<std::sync::Arc<crate::objectref::Readings>> = None;
    let reply_wanted = if matches!(op.as_str(), "respond" | "record_request")
        && let Some(mentis_ops::pyjson::Py::List(items)) = parsed.get("parts")
        && items.iter().any(crate::objectref::is_object)
    {
        Some(crate::objectref::wanted(items))
    } else {
        None
    };
    let reach = reach_request(&grant, &parsed);
    let needs_reach = reach
        .as_deref()
        .filter(|_| {
            (op == "respond"
                && matches!(parsed.get("parts"), Some(mentis_ops::pyjson::Py::List(items))
                if items.iter().any(|p| p.get("ref").and_then(mentis_ops::pyjson::Py::as_str)
                    .is_some_and(|r| r.starts_with("adm-")))))
                || (op == "delegate"
                    && parsed
                        .get("artifacts")
                        .is_some_and(mentis_ops::pyjson::Py::truthy))
        });
    if reply_wanted.is_some() || needs_reach.is_some() {
        let context = shared.context.clone();
        let root = shared.mirror.brain().to_path_buf();
        let reach_exp = needs_reach.map(str::to_owned);
        let read = tokio::task::spawn_blocking(move || {
            let mut readings = crate::objectref::Readings::new();
            if let Some(exp) = reach_exp {
                let engine = crate::objectref::Engine {
                    window: &context.window,
                    record: &*context.record,
                    class: mentis_record::ReadClass::Foreground,
                };
                if let Ok(found) = crate::objectref::read_reach(&engine, &root, &exp) {
                    readings.extend(found);
                }
            }
            if let Some(wanted) = reply_wanted {
                for address in wanted {
                    if readings.contains_key(&address) {
                        continue;
                    }
                    let reached = mentis_ops::object_reads::read_exact(
                        &context.window,
                        &*context.record,
                        mentis_record::ReadClass::Foreground,
                        &address,
                    )?;
                    readings.insert(address, reached);
                }
            }
            Ok::<_, mentis_ops::OpError>(readings)
        })
        .await;
        match read {
            Ok(Ok(readings)) => exact = Some(std::sync::Arc::new(readings)),
            _ => return Err("the objects a reply references could not be read"),
        }
    }
    // ONE JOB, AND A SECOND GIVEN THE CATALOGUES only when the first says it must judge a runtime
    // against them (`turns::NEEDS_OFFERS`): the first wrote nothing (a forward rolls it back).
    let mut offers: Option<Vec<crate::mars::NodeOffer>> = None;
    // The linked nodes' job catalogue, synchronous and in-memory (unlike `offers`, it needs no
    // round trip): given only to `submit_job`, so it can tell an unplaceable job at submission.
    let job_nodes: Option<Vec<crate::front::jobs::NodeJobs>> =
        (op == "submit_job").then(|| crate::front::jobs::linked_node_jobs(shared));
    let ran = loop {
        let judged = offers.is_some();
        let (writer, window, bundle, report_at) = (
            writer.clone(),
            window.clone(),
            bundle.clone(),
            report_at.clone(),
        );
        let (grant, op, parsed, offered) =
            (grant.clone(), op.clone(), parsed.clone(), offers.take());
        let exact = exact.clone();
        let job_nodes = job_nodes.clone();
        let ran = tokio::task::spawn_blocking(move || {
            writer.run(move |tx| {
                let now = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map_or(0.0, |since| since.as_secs_f64());
                let mut next = new_id;
                let token = || crate::session_grant::token().ok();
                let mut world = turns::World {
                    now,
                    new_id: &mut next,
                    window: &window,
                    bundle: &bundle,
                    report_at: Some(&report_at),
                    token: &token,
                    offers: offered.as_deref(),
                    exact: exact.as_deref(),
                    job_nodes: job_nodes.as_deref(),
                };
                turns::job(tx, &op, &grant, &parsed, &mut world)
            })
        })
        .await;
        let wants_offers = matches!(&ran, Ok(Err(e))
            if leases::forwarded(e).is_some_and(|why| why == turns::NEEDS_OFFERS));
        if wants_offers && !judged {
            offers = Some(shared.mars.offers().await);
            continue;
        }
        break ran;
    };
    // What the op asked the door to start, now that its write is durable: taken out of the answer
    // (the caller is not told it) and handed to the native dispatcher, as Python's route hands
    // `dispatches` to `dispatch_soon`. A replayed answer carries none.
    let ran = ran.map(|done| {
        done.map(|mut answer| {
            // Runs a coordination hold asked to stop (`dependency::hold`): cancelled now that
            // the ask is durable. A run this server does not hold ends by its own process.
            for run in crate::dependency::take_list(&mut answer.body, "cancel") {
                if shared.native_control.cancel_run(&run).is_none() {
                    say(&format!("the held run {run} is not one this server holds"));
                }
            }
            // Jobs it submitted (`submit_job`), now durable: to the scheduler (`jobs.rs`).
            let runs = crate::jobs::take_runs(&mut answer.body);
            if !runs.is_empty() {
                match shared.writer() {
                    Some(writer) => super::jobs::submit(shared, writer, runs),
                    None => say("jobs were recorded but not queued: no writer"),
                }
            }
            for asked in turns::take_dispatches(&mut answer.body) {
                match shared.writer() {
                    Some(writer) => super::dispatch::hand_off_asked(shared, writer, asked),
                    None => say(&format!(
                        "the start of {} was recorded but not made: no writer",
                        asked.expectation
                    )),
                }
            }
            answer
        })
    });
    job_answered(ran, "Turn")
}

/// `write_source` ([`source_write`]): admitted in one writer job that writes nothing, prepared
/// outside the writer (the optional host's check or survey), and recorded in a second job under
/// the operation key. A call whose key is already being answered is told Mentis is busy, and so
/// is one whose grant stopped standing while it fetched: nothing of either is written.
async fn source_answer(
    args: &Map<String, Value>,
    granted: &DoorGrant,
    shared: &Shared,
) -> Result<(u16, String), &'static str> {
    let identity = granted
        .grant()
        .identity
        .clone()
        .ok_or("no identity mirrored")?;
    let Some(parsed) = mentis_ops::pyjson::loads(&Value::Object(args.clone()).to_string()) else {
        return Err("arguments pyjson can't hold");
    };
    let writer = shared.writer().ok_or("no writer")?;
    let grant = artifacts::Grant {
        scope: granted.grant().scope.clone(),
        participant: identity.participant,
        execution: identity.instance,
        runtime: identity.runtime,
        expectation: identity.expectation,
        conversation: identity.conversation,
        delivered: granted.grant().delivered.clone(),
        operations: granted.grant().operations.clone(),
        run: identity.run.clone(),
        persona: identity.persona.clone(),
        host: identity.host.clone(),
    };
    let Some(_flight) = source_write::InFlight::enter(&shared.source_writes, &grant, &parsed)
    else {
        return Err(WRITER_BUSY);
    };
    let root = shared.mirror.brain().to_path_buf();
    let record = shared.context.record.clone();
    let plans = shared.source_plans.clone();
    let now = || {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0.0, |since| since.as_secs_f64())
    };

    let (first, job_grant, job_args, job_root) =
        (writer.clone(), grant.clone(), parsed.clone(), root.clone());
    let admitted = tokio::task::spawn_blocking(move || {
        first.run(move |tx| {
            let mut next = new_id;
            let mut world = source_write::World {
                now: now(),
                new_id: &mut next,
            };
            source_write::admit(tx, &job_root, &job_grant, &job_args, &mut world)
        })
    })
    .await;
    match admitted {
        Ok(Ok(source_write::Admitted::Proceed)) => {}
        Ok(Ok(source_write::Admitted::Answered(answer))) => {
            return Ok((answer.status, answer.body.dumps()));
        }
        Ok(Err(error)) => return job_answered(Ok(Err(error)), "Source"),
        Err(panicked) => return job_answered(Err(panicked), "Source"),
    }

    let (read_plans, read_args, read_root) = (plans.clone(), parsed.clone(), root.clone());
    let prepared = tokio::task::spawn_blocking(move || {
        source_write::prepare(&*record, &read_root, &read_plans, now(), &read_args)
    })
    .await;
    let prepared = match prepared {
        Ok(Ok(prepared)) => prepared,
        Ok(Err(refused)) => return Ok((refused.status, refused.body.dumps())),
        Err(panicked) => {
            say(&format!("a Source step panicked: {panicked}"));
            return Err("the Source step panicked");
        }
    };
    // A survey can take minutes: the grant is asked again before anything is written.
    check_grant(granted, shared)?;
    let ran = tokio::task::spawn_blocking(move || {
        let job = Arc::new(prepared);
        let recording = job.clone();
        let ran = writer.run(move |tx| {
            let mut next = new_id;
            let mut world = source_write::World {
                now: now(),
                new_id: &mut next,
            };
            source_write::commit(tx, &root, &grant, &parsed, &recording, &mut world)
        });
        match ran {
            Ok(answer) => {
                if answer.status == 200 {
                    source_write::finish(&plans, &job);
                }
                Ok(answer)
            }
            Err(error) => source_write::refusal(error),
        }
    })
    .await;
    job_answered(ran, "Source")
}

/// `_new_id(prefix)`: the prefix, `-` and 12 hex digits, from the process's OS-seeded hasher keys.
pub(super) fn new_id(prefix: &str) -> String {
    use std::collections::hash_map::RandomState;
    use std::hash::{BuildHasher, Hasher};
    let mut h = RandomState::new().build_hasher();
    h.write_u128(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos()),
    );
    format!("{prefix}-{:012x}", h.finish() & 0xffff_ffff_ffff)
}

#[allow(
    clippy::too_many_arguments,
    reason = "the door's state, passed as it is held"
)]
async fn through_the_tail(
    client: &mut TcpStream,
    buffer: &mut Vec<u8>,
    length: usize,
    still_unread: &mut bool,
    shared: &Shared,
    granted: &DoorGrant,
    answered: Written,
    committed: bool,
) -> Door {
    match granted {
        DoorGrant::Native(granted) => {
            let (ended, refused) = if committed {
                tail::answer_committed(
                    &mut *client,
                    &answered.bytes,
                    granted,
                    probe::send_bound(SEND_BOUND),
                )
                .await
            } else {
                (
                    tail::answer(
                        &mut *client,
                        &answered.bytes,
                        granted,
                        probe::send_bound(SEND_BOUND),
                    )
                    .await,
                    None,
                )
            };
            if let Some(refused) = refused {
                say(&format!(
                    "a committed native-grant write passed a refused tail check: {refused:?}"
                ));
            }
            finish_tail(
                ended,
                buffer,
                length,
                still_unread,
                answered.closes,
                TailHold::Native,
                None,
                shared,
            )
        }
        DoorGrant::Mirrored(granted) => {
            let barrier = OnFiles {
                brain: shared.mirror.brain(),
                boot: &granted.boot,
                owner: &granted.owner,
                watch: &*granted.watch,
            };
            let (ended, refused) = if committed {
                tail::answer_committed(
                    &mut *client,
                    &answered.bytes,
                    &barrier,
                    probe::send_bound(SEND_BOUND),
                )
                .await
            } else {
                (
                    tail::answer(
                        &mut *client,
                        &answered.bytes,
                        &barrier,
                        probe::send_bound(SEND_BOUND),
                    )
                    .await,
                    None,
                )
            };
            if let Some(Refused::Discard(why)) = refused {
                say(&format!(
                    "a committed write was answered past a refused check: {why}"
                ));
                shared.mirror.discard_boot(&granted.boot);
            }
            finish_tail(
                ended,
                buffer,
                length,
                still_unread,
                answered.closes,
                TailHold::Mirrored,
                Some(&granted.boot),
                shared,
            )
        }
    }
}

#[allow(
    clippy::too_many_arguments,
    reason = "the common result of two grant barriers"
)]
fn finish_tail<H>(
    ended: Tailed<H>,
    buffer: &mut Vec<u8>,
    length: usize,
    still_unread: &mut bool,
    closes: bool,
    wrap: impl FnOnce(H) -> TailHold,
    mirrored_boot: Option<&str>,
    shared: &Shared,
) -> Door {
    match ended {
        // Past the first accepted byte nothing forwards, so only these leave the buffer as it was.
        Tailed::Forward(Refused::Discard(why)) => {
            if let Some(boot) = mirrored_boot {
                shared.mirror.discard_boot(boot);
            }
            Door::Forward(why)
        }
        Tailed::Forward(Refused::Forward(why)) => Door::Forward(why),
        Tailed::Sent => {
            buffer.drain(..length);
            *still_unread = false;
            Door::Answered { closes }
        }
        Tailed::ClientGone => {
            buffer.drain(..length);
            *still_unread = false;
            Door::ClientGone
        }
        Tailed::Aborted { hold, id } => Door::Aborted(Box::new(AbortedHold {
            hold: hold.map(wrap),
            id,
        })),
    }
}

/// `POST /private/grants`'s answer, the front's own. A malformed push discards, **and only then**
/// answers 400, so Python takes it as a failed push and fences.
pub(super) async fn push(
    client: &mut TcpStream,
    head: &Head,
    buffer: &mut Vec<u8>,
    still_unread: &mut bool,
    shared: &Shared,
) -> Written {
    let refused = |shared: &Shared| {
        shared.mirror.pushed(None);
        answers::send_json(400, "{\"error\": \"a malformed push\"}", false, true)
    };
    let declared = head.content_length_if_framed();
    if head.has_value("Transfer-Encoding") || declared == 0 || declared > BODY_LOOK {
        return refused(shared);
    }
    let length = declared as usize;
    if !read_body(client, buffer, length).await {
        return refused(shared);
    }
    let body: Vec<u8> = buffer.drain(..length).collect();
    *still_unread = false;
    if shared.mirror.pushed(super::grants::parse_push(&body)) {
        answers::send_json(200, "{\"ok\": true}", false, true)
    } else {
        refused(shared)
    }
}

#[cfg(test)]
mod governed_tests {
    use std::collections::BTreeSet;

    use serde_json::json;

    use super::*;

    #[test]
    fn every_governed_worker_tool_has_a_reachable_door_route() {
        let python = include_str!("../../../../mentis/worker.py");
        let governed_line = python
            .lines()
            .find(|line| line.starts_with("GOVERNED = "))
            .expect("worker.py declares GOVERNED");
        let governed = governed_line
            .split('"')
            .skip(1)
            .step_by(2)
            .collect::<Vec<_>>();
        assert!(!governed.is_empty(), "GOVERNED was not parsed");

        let catalogue: Value = serde_json::from_str(include_str!("../../../mentis-mcp/tools.json"))
            .expect("tools.json is JSON");
        let tools = catalogue["tools"]
            .as_array()
            .expect("tools is an array")
            .iter()
            .filter_map(|tool| tool["name"].as_str())
            .collect::<BTreeSet<_>>();

        for op in governed {
            assert!(
                tools.contains(op),
                "governed operation {op} has no worker tool"
            );
            let native = op == super::super::release::OP || turns::family(op).is_some();
            let compatibility = python.contains(&format!("if name == \"{op}\""));
            assert!(
                native || compatibility,
                "governed worker tool {op} is neither admitted by the native door nor handled by Python"
            );
            if !compatibility {
                assert_eq!(
                    op,
                    super::super::release::OP,
                    "a governed operation with no Python handler must be the door's unconditional native operation"
                );
            }
        }
    }

    /// E-19: a governed operation's own argument check takes every argument a run's bridge adds
    /// (`op_key`, on every write: `mentis-mcp` `write_key`) and every session argument its schema
    /// advertises; a schema never advertises what the check refuses.
    #[test]
    fn every_governed_op_takes_what_the_bridge_adds_and_its_schema_advertises() {
        let python = include_str!("../../../../mentis/worker.py");
        let governed = python
            .lines()
            .find(|line| line.starts_with("GOVERNED = "))
            .expect("worker.py declares GOVERNED")
            .split('"')
            .skip(1)
            .step_by(2)
            .collect::<Vec<_>>();
        let catalogue: Value = serde_json::from_str(include_str!("../../../mentis-mcp/tools.json"))
            .expect("tools.json is JSON");
        let not_writes = catalogue["not_writes"].as_array().unwrap();
        for op in governed {
            assert!(
                !not_writes.iter().any(|name| name == op),
                "{op} is a write, so the bridge keys it"
            );
            let schema = catalogue["tools"]
                .as_array()
                .unwrap()
                .iter()
                .find(|tool| tool["name"] == op)
                .unwrap()["inputSchema"]["properties"]
                .as_object()
                .unwrap()
                .clone();
            let (base, check): (Value, fn(&Map<String, Value>) -> Result<(), String>) = match op {
                "initiate_release" => (json!({"release": "r1", "environment": "test"}), |args| {
                    super::super::release::checked(args)
                        .map(|_| ())
                        .map_err(|(_, body)| body.to_string())
                }),
                "submit_job" => (
                    json!({"what": "build", "steps": [{"argv": ["cargo", "build"]}]}),
                    |args| crate::jobs::spec(args).map(|_| ()),
                ),
                other => panic!("governed operation {other} has no argument check in this test"),
            };
            let mut sent = base.as_object().unwrap().clone();
            check(&sent).unwrap_or_else(|why| panic!("{op} base: {why}"));
            sent.insert("op_key".into(), json!("6f1c0d2e-bridge-key"));
            check(&sent).unwrap_or_else(|why| panic!("{op} with the bridge's op_key: {why}"));
            assert!(schema.contains_key("op_key"), "{op} advertises op_key");
            let samples = [
                (
                    "authorized_by",
                    json!({"source": "request", "request": "opr-1"}),
                ),
                ("under", json!("opr-1")),
            ];
            for (field, value) in samples {
                if schema.contains_key(field) {
                    let mut with = sent.clone();
                    with.insert(field.into(), value);
                    check(&with).unwrap_or_else(|why| {
                        panic!("{op} advertises {field} but refuses it: {why}")
                    });
                }
            }
        }
    }
}
