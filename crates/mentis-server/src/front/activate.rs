//! `POST /fluid/api/magnets/<id>/activate`: the front's half of a Magnet's manual activation. Contract:
//! `docs/magnets/M1-contract.md`, "Manual activation", whose fixtures are
//! `tests/fixtures/magnet-conformance/activation/`.
//!
//! **Rust owns the door, the read, the artifact's bytes and the ordinary manual commit.** Shapes not yet
//! admitted by the native preflight and scheduled activity retain Python's private protocol while they
//! move. Nothing here retries or queues: the next request simply tries again.
//!
//! **The owner's authentication stays at the public door.** Activating writes the record, so it needs the
//! live owner session every other owner write needs. Rust checks that session immediately before a native
//! commit. Both private fallback steps carry the public request's owner credential ([`credentials`]), and
//! Python checks it immediately before its commit too: 401 `OwnerAuthRequired`, nothing read or written.
//!
//! **What may have happened decides the answer.** Before the first byte of a commit nothing can have been
//! written, so anything going wrong says so plainly. From that byte on, a whole and well-formed answer is
//! the only thing that says what happened, and anything else is `OutcomeUnknown`.

use std::io::Write;
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use std::time::{SystemTime, UNIX_EPOCH};

use mentis_ops::magnet::{MagnetDefinition, NotADefinition, is_information_type};
use mentis_ops::pyjson::{self, Py, dict};
use mentis_ops::{OpError, RecordError};
use mentis_record::write::{ActRecord, EntryRecord, Txn, WriteError};
use mentis_record::{Flow, Param, Position, ReadClass, Value};
use serde_json::Value as Json;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::net::tcp::ReadHalf;

use super::answers::{self, Written};
use super::door::read_body;
use super::forward::{answer_head_end, read_answer_head};
use super::head::{Head, python_space};
use super::{Shared, say};
use crate::handlers::magnet::activation_page;
use crate::launch::SECRET_HEADER;

/// Its name in a route table and in [`crate::HANDLERS`].
pub const HANDLER: &str = "magnet-activate";
/// `request.identity.route`.
pub const IDENTITY_ROUTE: &str = "fluid-magnet-activate";
/// Wire bytes of the public body.
pub const PUBLIC_BODY_MOST: u64 = 65_536;
/// Exact bytes of a definition.
pub const DEFINITION_MOST: usize = 262_144;
/// Wire bytes of a private answer's body.
pub const PRIVATE_ANSWER_MOST: u64 = 1_048_576;
/// Exact bytes of an artifact.
pub const ARTIFACT_MOST: usize = 26_214_400;
/// A preflight, connecting through its whole answer.
pub const PREFLIGHT_WITHIN: Duration = Duration::from_secs(2);
/// A commit, from its first byte through its whole answer. Its connection has this much again.
pub const COMMIT_WITHIN: Duration = Duration::from_secs(5);
/// The private protocol's version.
const PROTOCOL: &str = "1";
/// The longest head of a private answer read before calling it no answer of this protocol's.
const ANSWER_HEAD_MOST: usize = 64 * 1024;
/// How long the whole of the last check gives a client's leaving to be seen, however many reads it takes,
/// and all a commit waits for it.
const LAST_LOOK: Duration = Duration::from_millis(1);
/// What a client's bytes sent ahead may come to in the connection's buffer while an activation runs.
const AHEAD_MOST: usize = 64 * 1024;
const AHEAD_AT_A_TIME: usize = 16 * 1024;
const ARTIFACT_HEADER: &str = "X-Mentis-Artifact-SHA256";
/// The most `Cookie` lines a private request carries on: well inside `http.server`'s 100 headers with the
/// head's own five. Past it the owner's cookie may not reach Python, which then refuses: never wider.
const COOKIE_LINES_MOST: usize = 64;

/// A Participant by its durable id. The primary key answers the entry; the second statement uses
/// `idx_entry_link_from`, so a renamed Participant's superseding link is found without a history scan.
const AUTHOR: &str = "SELECT family, def_name FROM entry WHERE id = ?1";
const AUTHOR_SUPERSEDED: &str = "SELECT 1 FROM entry INDEXED BY idx_entry_link_from \
    WHERE link_from = ?1 AND link_relation = 'supersedes' LIMIT 1";
/// `anchors.prior_outcome`'s ordinary scope: this actor's acts through `idx_operational_actor`.
/// A matching key stays Python's until the native commit owns replay and collision wording too.
const PRIOR_KEY: &str = "SELECT id, detail FROM operational INDEXED BY idx_operational_actor \
    WHERE actor = ?1 AND act = 'operation-keyed' ORDER BY seq";
const CLAIMED: &str = "SELECT conversation FROM operational INDEXED BY idx_operational_act \
    WHERE act = 'own-conversation-claimed' AND json_extract(detail, '$.magnet') = ?1 ORDER BY seq LIMIT 1";
const KEY_ACROSS_ACTORS: &str = "SELECT id, detail FROM operational INDEXED BY idx_operational_act \
    WHERE act = 'operation-keyed' AND json_extract(detail, '$.op') = ?1 ORDER BY seq";
const ENTRY_KIND: &str = "SELECT family, def_name, body FROM entry WHERE id = ?1";
const DEFINITION_VERSION: &str = "SELECT def_version FROM entry WHERE family = 'definition' \
    AND def_name = ?1 ORDER BY def_version DESC, seq LIMIT 1";
const TOP_ENTRY: &str = "SELECT COALESCE(MAX(seq), 0) FROM entry";
const TOP_OPERATIONAL: &str = "SELECT COALESCE(MAX(seq), 0) FROM operational";
const TOP_DELIVERY: &str = "SELECT COALESCE(MAX(seq), 0) FROM delivery";

/// Every statement the native commit adds. The plan guard runs these as written, including the two
/// JSON predicates whose candidate rows must come from `idx_operational_act`, never the Brain.
pub const NATIVE_COMMIT_STATEMENTS: [&str; 9] = [
    PRIOR_KEY,
    CLAIMED,
    KEY_ACROSS_ACTORS,
    ENTRY_KIND,
    DEFINITION_VERSION,
    TOP_ENTRY,
    TOP_OPERATIONAL,
    TOP_DELIVERY,
    AUTHOR_SUPERSEDED,
];

/// How a request this door took ended.
pub(super) enum Ended {
    Answered(Written),
    ClientGone,
}

/// The longest segment whose preflight `http.server` still reads: its request line, ending included, is at
/// most 65,536 bytes, and one is 8 bytes longer than the public request's.
const SEGMENT_MOST: usize = 65_536 - "POST /private/magnets//activate/preflight HTTP/1.1\r\n".len();

/// The Magnet's segment of an activation's path, raw: a malformed one is Python's to refuse. A `#` is the
/// one thing in a segment that Python's `urlparse` would read as something else, so it isn't this route.
/// Nor is a segment too long to ask about privately: it can't be an id, so Python's door refuses it, from
/// the public line that did fit. A head is Latin-1, so a character here is one byte there.
pub fn segment(path: &str) -> Option<&str> {
    let segment = path
        .strip_prefix("/fluid/api/magnets/")?
        .strip_suffix("/activate")?;
    let fits = segment.chars().count() <= SEGMENT_MOST;
    (fits && !segment.is_empty() && !segment.contains(['/', '#'])).then_some(segment)
}

/// Rows 6 and 7 of the door, once its first five have passed: a body of the wrong type, then one over the
/// limit, by the number its length spells. Nothing has been read of it.
pub(super) fn body_refused(head: &Head) -> Option<Written> {
    let length = head.content_length();
    if length == 0 {
        return None;
    }
    let content_type = head.get("Content-Type").unwrap_or("");
    let content_type = content_type.split(';').next().unwrap_or("");
    let is_json = content_type
        .trim_matches(|c: char| u8::try_from(c).is_ok_and(python_space))
        .eq_ignore_ascii_case("application/json");
    if !is_json {
        return Some(answers::send_json(
            415,
            &answers::json_object(&[
                ("error", "a JSON route takes Content-Type: application/json"),
                ("kind", "PermissionError"),
            ]),
            false,
            true,
        ));
    }
    (length > PUBLIC_BODY_MOST).then(|| {
        let body = public_body_too_large();
        answers::send_json(413, &body.dumps(), false, true)
    })
}

/// One of Rust's refusals: its status and its whole body. `refusals.json` has them, and the magnet in
/// each is the raw segment asked about.
pub type Said = (u16, Py);

fn reason(code: &str, words: &str, retryable: bool) -> Py {
    dict([
        ("code", Py::str(code)),
        ("message", Py::str(words)),
        ("retryable", Py::Bool(retryable)),
    ])
}

/// The neighbouring shape of a refusal about what runs, with `kind` where it has one.
fn refusal(magnet: &str, kind: Option<&str>, code: &str, words: &str, retryable: bool) -> Py {
    let mut body = dict([("error", Py::str(words))]);
    if let Some(kind) = kind {
        body.set("kind", Py::str(kind));
    }
    body.set("refused", Py::Bool(true));
    body.set("magnet", Py::str(magnet));
    body.set("reason", reason(code, words, retryable));
    body
}

pub fn public_body_too_large() -> Py {
    dict([
        (
            "error",
            Py::str(
                "this request's body is over the 65,536 bytes an activation takes, so nothing was \
                 read or recorded",
            ),
        ),
        ("kind", Py::str("ContentTooLarge")),
        ("limit", Py::int(PUBLIC_BODY_MOST)),
    ])
}

pub fn busy(magnet: &str) -> Said {
    let words = "another activation holds the one place, so nothing was recorded. Ask again";
    (503, refusal(magnet, Some("Busy"), "busy", words, true))
}

pub fn preflight_interrupted(magnet: &str) -> Said {
    let words =
        "this activation could not be prepared in time, so nothing was read or recorded. Ask again";
    let code = "preflight-interrupted";
    (503, refusal(magnet, Some("Busy"), code, words, true))
}

pub fn sources_busy(magnet: &str) -> Said {
    let words = "no source produced a useful result and at least one was busy, so nothing was \
                 recorded. Ask again";
    (
        503,
        refusal(magnet, Some("Busy"), "sources-busy", words, true),
    )
}

pub fn no_readable_source(magnet: &str) -> Said {
    let words = "no source produced a useful result: none could be read, or what could be read gave \
                 no results. Nothing was recorded";
    (
        422,
        refusal(magnet, None, "no-readable-source", words, false),
    )
}

fn deleted(magnet: &str) -> Said {
    let words = "this Magnet was deleted during its activation, so nothing was recorded";
    (
        422,
        refusal(
            magnet,
            None,
            "magnet-deleted-during-activation",
            words,
            false,
        ),
    )
}

fn owner_required() -> Said {
    (
        401,
        dict([
            (
                "error",
                Py::str(
                    "this is an owner operation: log in as the owner (a local process or shell is not the owner)",
                ),
            ),
            ("kind", Py::str("OwnerAuthRequired")),
            ("login", Py::str("/owner/login")),
            ("configured", Py::Bool(true)),
        ]),
    )
}

fn brain_refusal(shared: &Shared, head: &Head) -> Option<Said> {
    let named = head.get("X-Mentis-Brain")?;
    let (kind, words) = match &shared.brain_key {
        Err(_) => (
            "BrainUnconfirmed",
            "Nothing was recorded: the server could not confirm which Brain it serves. Try again in a moment.",
        ),
        Ok(Some(here)) if named.trim() == here => return None,
        Ok(_) => (
            "BrainChanged",
            "Nothing was recorded: this page was opened on another Brain than the one this server serves now. Reload the page to see this Brain's own requests; what you typed is still on the page.",
        ),
    };
    Some((
        409,
        dict([("error", Py::str(words)), ("kind", Py::str(kind))]),
    ))
}

pub fn artifact_too_large(magnet: &str) -> Said {
    let words =
        "this activation's page is over the 25 MiB an artifact may be, so nothing was recorded";
    let code = "artifact-too-large";
    (
        413,
        refusal(magnet, Some("ContentTooLarge"), code, words, false),
    )
}

pub fn internal_protocol_error(magnet: &str) -> Said {
    let words = "this server's two halves disagree about this activation, and nothing was written. It \
                 is a defect to report, not a configuration to change";
    let body = dict([
        ("error", Py::str(words)),
        ("kind", Py::str("InternalProtocolError")),
        ("magnet", Py::str(magnet)),
        ("reason", reason("internal-protocol-error", words, false)),
    ]);
    (502, body)
}

pub fn outcome_unknown(magnet: &str, op: &str) -> Said {
    let words = "this activation may or may not have been recorded. Retry with the same operation key \
                 to find out; a new key may record a second activation";
    let body = dict([
        ("error", Py::str(words)),
        ("kind", Py::str("OutcomeUnknown")),
        ("magnet", Py::str(magnet)),
        ("op", Py::str(op)),
        ("reason", reason("outcome-unknown", words, true)),
    ]);
    (503, body)
}

/// What one exchange with Python's private port came to, before anybody reads what it said.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Exchange {
    /// A whole answer, however it is spelt inside.
    Whole { status: u16, body: Vec<u8> },
    /// Whole enough to say it is no answer of this protocol's: over 1 MiB, or not framed by a length.
    NoAnswer,
    /// Timeout, reset, disconnect, a truncated answer, or no connection at all.
    Interrupted,
}

/// What a `ready` holds, which goes on to the read and into the artifact as it came.
#[derive(Clone, Debug)]
pub struct Ready {
    pub author: String,
    pub op: String,
    pub sha256: String,
    pub raw: String,
    pub value: Py,
    /// The one operation's `name`, and `options` as the definition says them.
    pub name: Py,
    pub options: Py,
    /// `MagnetDefinition::parse` of `raw`, and nothing else's reading of it.
    pub magnet: MagnetDefinition,
}

/// What a preflight decides.
#[derive(Debug)]
pub enum Preflight {
    Ready(Box<Ready>),
    /// A public answer, as Python said it or as `said` makes it.
    Says(Said),
}

/// What a commit decides. `OutcomeUnknown` is one of these: there's no other way for it to end.
pub type Commit = Said;

pub fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// Standard base64 with padding.
pub fn base64(bytes: &[u8]) -> String {
    const LETTERS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for three in bytes.chunks(3) {
        let at = |i: usize| three.get(i).copied().unwrap_or(0);
        let word = u32::from(at(0)) << 16 | u32::from(at(1)) << 8 | u32::from(at(2));
        for place in 0..4 {
            if place <= three.len() {
                let index = (word >> (18 - 6 * place)) & 63;
                out.push(char::from(LETTERS[index as usize]));
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// The public request's owner credential, as header lines for both private steps: its first `Authorization`
/// and every `Cookie`, as they came, which is all `owner_auth.presented_token` reads. Python checks them, as
/// it checks every other owner write (`_owner_session`); nothing here judges them, and nothing else of the
/// public head goes on. A value a line can't carry whole (a CR, LF or NUL in it) isn't sent, so it can
/// neither add a header nor end the head: without it Python refuses, which is the safe side. A first
/// `Authorization` dropped so is not replaced by a later one: Python reads only the first, so that stays
/// a refusal too. The front's own headers come first in each private head, these after them.
pub fn credentials(head: &Head) -> String {
    let fits = |value: &str| !value.contains(['\r', '\n', '\0']);
    let mut lines = String::new();
    // This is the binding of the owner's action, checked by Python at BOTH phases.
    // Never turn an unforwardable binding into an unbound write.
    if let Some(value) = head.get("X-Mentis-Brain") {
        let value = if fits(value) {
            value
        } else {
            "invalid-binding"
        };
        lines.push_str(&format!("X-Mentis-Brain: {value}\r\n"));
    }
    if let Some(value) = head.get("Authorization").filter(|value| fits(value)) {
        lines.push_str(&format!("Authorization: {value}\r\n"));
    }
    let cookies = head
        .headers
        .iter()
        .filter(|header| header.name.eq_ignore_ascii_case("Cookie") && fits(&header.value))
        .take(COOKIE_LINES_MOST);
    for cookie in cookies {
        lines.push_str(&format!("Cookie: {}\r\n", cookie.value));
    }
    lines
}

/// A preflight's bytes: the exact public body, whatever it holds.
pub fn preflight_body(magnet: &str, public_body: &[u8]) -> String {
    dict([
        ("protocol", Py::int(PROTOCOL)),
        ("magnet", Py::str(magnet)),
        ("public_body_base64", Py::Str(base64(public_body))),
    ])
    .dumps()
}

fn has_exactly(value: &Py, names: &[&str]) -> bool {
    match value {
        Py::Dict(items) => {
            items.len() == names.len() && names.iter().all(|name| value.get(name).is_some())
        }
        _ => false,
    }
}

fn identity_of(magnet: &str) -> Py {
    dict([
        ("route", Py::str(IDENTITY_ROUTE)),
        ("magnet", Py::str(magnet)),
    ])
}

/// `anchors.digest` for the Magnet Conversation route's deliberately shared operation key. Python
/// sorts object keys before hashing, so `magnet` precedes `route` in these bytes. Only the route row
/// for the id carried by the key is beside an activation; every other digest is still a collision.
fn magnet_conversation_digest(op: &str) -> Option<String> {
    let magnet = op.strip_prefix("magnet-conversation:")?;
    let request = dict([
        ("magnet", Py::str(magnet)),
        ("route", Py::str("fluid-magnet-conversation")),
    ]);
    Some(sha256_hex(request.dumps().as_bytes()))
}

fn keyed_digest(detail: &str) -> Option<String> {
    pyjson::loads(detail)?
        .get("digest")?
        .as_str()
        .map(str::to_owned)
}

fn is_magnet_conversation_beside(op: &str, detail: &str) -> bool {
    let Some(beside) = magnet_conversation_digest(op) else {
        return false;
    };
    keyed_digest(detail).as_deref() == Some(beside.as_str())
}

fn text_col(row: &dyn mentis_record::Row, at: usize) -> Option<String> {
    match row.value(at).ok()? {
        Value::Text(bytes) => std::str::from_utf8(bytes).ok().map(str::to_owned),
        _ => None,
    }
}

/// The deliberately bounded native preflight slice. It accepts every executable shape in the M1
/// activation conformance record, including a scheduled collection activated by hand, an already
/// named Magnet Conversation, and unavailable web sources beside a readable Conversation. Anything
/// outside this fully checked shape goes through Python's preflight unchanged; accepting less is
/// safe, accepting a definition Rust has not checked is not.
/// `checked(asked, json.loads(raw))` where this can be sure Python accepts it (the fully checked
/// first slice); `None` for anything else, which only Python reads.
pub(crate) fn native_definition(asked: &str, raw: &str) -> Option<(Py, Py, Py, MagnetDefinition)> {
    let value: Json = serde_json::from_str(raw).ok()?;
    let object = value.as_object()?;
    const TOP: &[&str] = &[
        "id",
        "sources",
        "selection",
        "collection",
        "synthesis",
        "notifications",
        "presentation",
        "activation",
        "processing",
        "schema_version",
        "ai",
        "outputs",
        "destinations",
        "conversation",
    ];
    if object.keys().any(|key| !TOP.contains(&key.as_str()))
        || object.get("id")?.as_str()? != asked
        || object
            .get("schema_version")
            .is_some_and(|version| version.as_u64() != Some(1))
    {
        return None;
    }
    let sources = object.get("sources")?.as_array()?;
    let conversation_source = |source: &serde_json::Map<String, Json>| {
        source.len() == 2
            && source.get("kind").and_then(Json::as_str) == Some("conversation")
            && source
                .get("conversation")
                .and_then(Json::as_str)
                .is_some_and(|id| id.starts_with("ent-") && id.len() <= 64)
    };
    let web_source = |source: &serde_json::Map<String, Json>| {
        source.get("kind").and_then(Json::as_str) == Some("web")
            && source
                .keys()
                .all(|key| matches!(key.as_str(), "kind" | "url" | "domain"))
            && source.get("url").is_some_and(|url| {
                url.as_str().is_some_and(|url| {
                    url.len() <= 2_000
                        && (url.starts_with("http://") || url.starts_with("https://"))
                })
            })
            && source
                .get("domain")
                .is_none_or(|domain| domain.as_str().is_some_and(|domain| domain.len() <= 253))
    };
    if sources.is_empty()
        || !sources
            .iter()
            .any(|source| source.as_object().is_some_and(conversation_source))
        || sources.iter().any(|source| {
            source
                .as_object()
                .is_none_or(|source| !conversation_source(source) && !web_source(source))
        })
    {
        return None;
    }
    if object.get("conversation").is_some_and(|conversation| {
        !conversation.is_null()
            && conversation
                .as_str()
                .is_none_or(|id| !id.starts_with("ent-") || id.len() > 64)
    }) {
        return None;
    }
    let selection = object.get("selection")?.as_object()?;
    if selection.len() != 1
        || selection
            .get("informationTypes")?
            .as_array()?
            .iter()
            .any(|kind| kind.as_str().is_none_or(|kind| !is_information_type(kind)))
    {
        return None;
    }
    let exactly = |name: &str, field: &str, word: &str| {
        object
            .get(name)
            .and_then(Json::as_object)
            .is_some_and(|value| {
                value.len() == 1 && value.get(field).and_then(Json::as_str) == Some(word)
            })
    };
    let collection = object.get("collection")?.as_object()?;
    let collection_ok = match collection.get("mode").and_then(Json::as_str) {
        Some("one-time") => collection.len() == 1,
        Some("scheduled") => {
            collection.len() == 2
                && collection
                    .get("schedule")
                    .and_then(Json::as_str)
                    .is_some_and(|schedule| {
                        !schedule.is_empty()
                            && schedule.len() <= 120
                            && (schedule.starts_with('P')
                                || schedule.split_whitespace().count() == 5)
                    })
        }
        _ => false,
    };
    if !collection_ok
        || !exactly("synthesis", "mode", "manual")
        || !exactly("presentation", "renderer", "disc")
        || !exactly("activation", "mode", "manual")
    {
        return None;
    }
    let notifications = object.get("notifications")?.as_object()?;
    if notifications.len() != 3
        || ["newItems", "changes", "failures"]
            .iter()
            .any(|name| notifications.get(*name).and_then(Json::as_bool) != Some(false))
    {
        return None;
    }
    let operations = object
        .get("processing")?
        .as_object()
        .filter(|processing| processing.len() == 1)?
        .get("operations")?
        .as_array()?;
    let [operation] = operations.as_slice() else {
        return None;
    };
    let operation = operation.as_object()?;
    if operation.len() > 3
        || operation.get("op").and_then(Json::as_str) != Some("extract")
        || operation
            .get("name")
            .is_some_and(|name| name.as_str().is_none())
    {
        return None;
    }
    let options = operation.get("options");
    if options.is_some_and(|options| {
        options.as_object().is_none_or(|options| {
            !(options.is_empty()
                || (options.len() == 1
                    && options.get("mode").and_then(Json::as_str) == Some("m1-page")))
        })
    }) {
        return None;
    }
    if object.get("ai").is_some() && !exactly("ai", "mode", "none") {
        return None;
    }
    if object.get("outputs").is_some_and(|outputs| {
        outputs
            .as_array()
            .is_none_or(|outputs| outputs.as_slice() != [Json::String("records".into())])
    }) {
        return None;
    }
    if object.get("destinations").is_some_and(|destinations| {
        destinations.as_array().is_none_or(|destinations| {
            destinations.len() != 1
                || destinations[0].as_object().is_none_or(|destination| {
                    destination.len() != 1
                        || destination.get("kind").and_then(Json::as_str)
                            != Some("magnet-conversation")
                })
        })
    }) {
        return None;
    }
    let magnet = MagnetDefinition::parse(asked, raw).ok()?;
    let mut checked = pyjson::loads(raw)?;
    let Py::Dict(fields) = &mut checked else {
        return None;
    };
    fields.retain(|(name, _)| name != "schema_version");
    let name = operation
        .get("name")
        .and_then(Json::as_str)
        .map_or(Py::None, Py::str);
    let options = options
        .and_then(|options| pyjson::loads(&options.to_string()))
        .unwrap_or_else(|| Py::Dict(Vec::new()));
    Some((checked, name, options, magnet))
}

fn native_prior(
    asked: &str,
    op: &str,
    first: &str,
    detail: &str,
    position: mentis_record::Position,
) -> Option<Said> {
    let detail = pyjson::loads(detail)?;
    let digest = detail.get("digest")?.as_str()?;
    let request = dict([
        ("magnet", Py::str(asked)),
        ("route", Py::str(IDENTITY_ROUTE)),
    ]);
    let expected = sha256_hex(request.dumps().as_bytes());
    if digest != expected {
        return Some((
            422,
            dict([
                (
                    "error",
                    Py::str(
                        "this operation key was already used for a different request; nothing \
                         was written. A new occurrence uses a new key",
                    ),
                ),
                ("op", Py::str(op)),
                ("first", Py::str(first)),
                ("refused", Py::Bool(true)),
            ]),
        ));
    }
    let mut result = detail.get("result")?.clone();
    result.set("replayed", Py::Bool(true));
    result.set("cursor", mentis_ops::window::reads::change_cursor(position));
    is_result(&result).then_some((200, result))
}

/// A fresh, ordinary manual activation that Rust can prove is ready. Replays, collisions, malformed
/// requests and definitions outside [`native_definition`] deliberately return `None` and keep the
/// existing private preflight as their oracle. Every record read is index-led and one bounded scope.
fn native_ready(
    context: &crate::handlers::Context,
    asked: &str,
    body: &[u8],
) -> Option<Result<Ready, Said>> {
    let body = pyjson::loads(std::str::from_utf8(body).ok()?)?;
    let Py::Dict(fields) = &body else {
        return None;
    };
    if fields
        .iter()
        .any(|(name, _)| name != "author" && name != "op")
    {
        return None;
    }
    let author = body.get("author")?.as_str()?.trim().to_owned();
    let op = body.get("op")?.as_str()?.to_owned();
    if author.is_empty() || op.trim().is_empty() || op.chars().count() > 200 {
        return None;
    }
    let mut scope = context.record.read_scope(ReadClass::Background).ok()?;
    let mut participant = false;
    scope
        .query(AUTHOR, &[Param::Text(&author)], &mut |row| {
            participant = text_col(row, 0).as_deref() == Some("entry")
                && text_col(row, 1).as_deref() == Some("participant");
            Ok(Flow::Stop)
        })
        .ok()?;
    if !participant {
        return None;
    }
    let mut superseded = false;
    scope
        .query(AUTHOR_SUPERSEDED, &[Param::Text(&author)], &mut |_row| {
            superseded = true;
            Ok(Flow::Stop)
        })
        .ok()?;
    if superseded {
        return None;
    }
    let mut prior = None;
    scope
        .query(PRIOR_KEY, &[Param::Text(&author)], &mut |row| {
            let detail = text_col(row, 1);
            let same = detail
                .as_deref()
                .and_then(|detail| pyjson::loads(&detail))
                .and_then(|detail| detail.get("op").and_then(Py::as_str).map(str::to_owned))
                .as_deref()
                == Some(op.as_str());
            if same {
                let is_beside = detail
                    .as_deref()
                    .is_some_and(|detail| is_magnet_conversation_beside(&op, detail));
                if !is_beside {
                    prior = text_col(row, 0).zip(detail);
                }
            }
            Ok(if prior.is_some() {
                Flow::Stop
            } else {
                Flow::Continue
            })
        })
        .ok()?;
    if let Some((first, detail)) = prior {
        return native_prior(asked, &op, &first, &detail, scope.position()).map(Err);
    }
    let path = context
        .window
        .root()
        .join("presentation")
        .join("magnets")
        .join(format!("{asked}.json"));
    let meta = std::fs::metadata(&path).ok()?;
    if !meta.is_file() || meta.len() > DEFINITION_MOST as u64 {
        return None;
    }
    let raw = std::fs::read_to_string(path).ok()?;
    let (value, name, options, magnet) = native_definition(asked, &raw)?;
    Some(Ok(Ready {
        author,
        op,
        sha256: sha256_hex(raw.as_bytes()),
        raw,
        value,
        name,
        options,
        magnet,
    }))
}

fn tx_text(
    tx: &mut Txn<'_>,
    sql: &'static str,
    params: &[Param<'_>],
) -> Result<Option<String>, WriteError> {
    let mut got = None;
    tx.query(sql, params, &mut |row| {
        got = text_col(row, 0);
        Ok(Flow::Stop)
    })?;
    Ok(got)
}

fn tx_i64(tx: &mut Txn<'_>, sql: &'static str, params: &[Param<'_>]) -> Result<i64, WriteError> {
    let mut got = 0;
    tx.query(sql, params, &mut |row| {
        got = row.value(0)?.integer().unwrap_or(0);
        Ok(Flow::Stop)
    })?;
    Ok(got)
}

fn definition_version(tx: &mut Txn<'_>, name: &str) -> Result<i64, WriteError> {
    let version = tx_i64(tx, DEFINITION_VERSION, &[Param::Text(name)])?;
    if version > 0 {
        Ok(version)
    } else {
        Err(WriteError::Unsure {
            detail: format!("no current definition for {name}"),
        })
    }
}

fn position_in(tx: &mut Txn<'_>) -> Result<Position, WriteError> {
    Ok(Position {
        entry: tx_i64(tx, TOP_ENTRY, &[])?.try_into().unwrap_or(0),
        operational: tx_i64(tx, TOP_OPERATIONAL, &[])?.try_into().unwrap_or(0),
        delivery: tx_i64(tx, TOP_DELIVERY, &[])?.try_into().unwrap_or(0),
    })
}

fn entry_is_conversation(tx: &mut Txn<'_>, id: &str) -> Result<bool, WriteError> {
    let mut yes = false;
    tx.query(ENTRY_KIND, &[Param::Text(id)], &mut |row| {
        yes = text_col(row, 0).as_deref() == Some("entry")
            && text_col(row, 1).as_deref() == Some("conversation");
        Ok(Flow::Stop)
    })?;
    Ok(yes)
}

fn conversation_name(tx: &mut Txn<'_>, id: &str) -> Result<Option<String>, WriteError> {
    let mut name = None;
    tx.query(ENTRY_KIND, &[Param::Text(id)], &mut |row| {
        if text_col(row, 0).as_deref() == Some("entry")
            && text_col(row, 1).as_deref() == Some("conversation")
        {
            name = text_col(row, 2)
                .as_deref()
                .and_then(pyjson::loads)
                .and_then(|body| body.get("name").and_then(Py::as_str).map(str::to_owned));
        }
        Ok(Flow::Stop)
    })?;
    Ok(name)
}

fn append_link(
    tx: &mut Txn<'_>,
    now: f64,
    id: String,
    from: &str,
    to: &str,
    relation: &str,
    version: i64,
    reason: &str,
    actor: &str,
) -> Result<(), WriteError> {
    tx.append_entry(&EntryRecord {
        id,
        family: "entry".into(),
        def_name: Some(relation.into()),
        def_version: Some(version),
        body: dict([("reason", Py::str(reason))]),
        attributed_to: actor.into(),
        written_by: Some("unattributed-local-request".into()),
        recorded_at: now,
        origin: None,
        link_from: Some(from.into()),
        link_to: Some(to.into()),
        link_relation: Some(relation.into()),
        link_relation_version: Some(version),
    })?;
    Ok(())
}

fn append_act(
    tx: &mut Txn<'_>,
    now: f64,
    id: String,
    actor: &str,
    act: &str,
    conversation: Option<&str>,
    turn: Option<&str>,
    because: Option<&str>,
    about: Vec<Py>,
    detail: Py,
) -> Result<(), WriteError> {
    tx.append_act(&ActRecord {
        id,
        at: now,
        actor: actor.into(),
        act: act.into(),
        conversation: conversation.map(str::to_owned),
        turn: turn.map(str::to_owned),
        execution: None,
        runtime: None,
        because: because.map(str::to_owned),
        caused_by: None,
        about: Some(Py::List(about)),
        detail: Some(detail),
    })?;
    Ok(())
}

fn activation_summary(page: &Py) -> Option<(String, Py)> {
    let sources = page.get("sources")?.as_list()?;
    let kept = page.get("kept")?.as_list()?.to_vec();
    let mut counts = [
        ("ok", 0usize),
        ("partial", 0),
        ("busy", 0),
        ("unavailable", 0),
    ];
    let mut results = 0usize;
    for source in sources {
        let status = source.get("status")?.as_str()?;
        let row = counts.iter_mut().find(|(name, _)| *name == status)?;
        row.1 += 1;
        results += source.get("results")?.as_list()?.len();
    }
    let state = if kept.is_empty() && counts[0].1 == sources.len() {
        "complete"
    } else {
        "partial"
    };
    Some((
        state.into(),
        dict([
            ("cursor", page.get("cursor")?.clone()),
            ("sources", Py::int(sources.len())),
            ("results", Py::int(results)),
            ("statuses", dict(counts.map(|(name, n)| (name, Py::int(n))))),
            ("kept", Py::List(kept)),
        ]),
    ))
}

fn activation_digest(magnet: &str) -> String {
    sha256_hex(
        dict([
            ("magnet", Py::str(magnet)),
            ("route", Py::str(IDENTITY_ROUTE)),
        ])
        .dumps()
        .as_bytes(),
    )
}

fn native_prior_in(
    tx: &mut Txn<'_>,
    ready: &Ready,
    magnet: &str,
) -> Result<Option<Said>, WriteError> {
    let mut prior = None;
    tx.query(PRIOR_KEY, &[Param::Text(&ready.author)], &mut |row| {
        let id = text_col(row, 0);
        let detail = text_col(row, 1);
        let same = detail
            .as_deref()
            .and_then(pyjson::loads)
            .and_then(|d| d.get("op").and_then(Py::as_str).map(str::to_owned))
            .as_deref()
            == Some(ready.op.as_str());
        if same
            && !detail
                .as_deref()
                .is_some_and(|d| is_magnet_conversation_beside(&ready.op, d))
        {
            prior = id.zip(detail);
            return Ok(Flow::Stop);
        }
        Ok(Flow::Continue)
    })?;
    let Some((first, detail)) = prior else {
        return Ok(None);
    };
    Ok(native_prior(
        magnet,
        &ready.op,
        &first,
        &detail,
        position_in(tx)?,
    ))
}

fn claimed_conversation(tx: &mut Txn<'_>, magnet: &str) -> Result<Option<String>, WriteError> {
    tx_text(tx, CLAIMED, &[Param::Text(magnet)])
}

fn stable_conversation(tx: &mut Txn<'_>, magnet: &str) -> Result<Option<String>, WriteError> {
    let op = format!("magnet-conversation:{magnet}");
    let digest = magnet_conversation_digest(&op).expect("stable key");
    let mut found = None;
    tx.query(KEY_ACROSS_ACTORS, &[Param::Text(&op)], &mut |row| {
        let Some(detail) = text_col(row, 1).and_then(|d| pyjson::loads(&d)) else {
            return Ok(Flow::Continue);
        };
        if detail.get("digest").and_then(Py::as_str) == Some(digest.as_str()) {
            found = detail
                .get("result")
                .and_then(|r| r.get("conversation"))
                .and_then(Py::as_str)
                .map(str::to_owned);
            return Ok(Flow::Stop);
        }
        Ok(Flow::Continue)
    })?;
    Ok(found)
}

fn native_record(
    tx: &mut Txn<'_>,
    root: &std::path::Path,
    magnet: &str,
    ready: &Ready,
    bytes: &str,
    digest: &str,
) -> Result<(Said, String), WriteError> {
    if let Some(said) = native_prior_in(tx, ready, magnet)? {
        let conversation = said
            .1
            .get("conversation")
            .and_then(Py::as_str)
            .unwrap_or("")
            .to_owned();
        return Ok((said, conversation));
    }
    let path = root
        .join("presentation")
        .join("magnets")
        .join(format!("{magnet}.json"));
    if !path.is_file() {
        return Ok((deleted(magnet), String::new()));
    }
    let artifact = pyjson::loads(bytes).ok_or_else(|| WriteError::Unsure {
        detail: "the native Magnet artifact no longer parses".into(),
    })?;
    let page = artifact.get("page").ok_or_else(|| WriteError::Unsure {
        detail: "the native Magnet artifact has no page".into(),
    })?;
    let (state, summary) = activation_summary(page).ok_or_else(|| WriteError::Unsure {
        detail: "the native Magnet page cannot be summarized".into(),
    })?;

    // Resolve every schema dependency before the first append. A refusal below this point is a
    // writer error and therefore rolls the whole transaction back.
    let conversation_v = definition_version(tx, "conversation")?;
    let establishes_v = definition_version(tx, "establishes")?;
    let participates_v = definition_version(tx, "participates-in")?;
    // Admission is the spine boundary's fixed built-in shape, pinned at version 1; it is not a
    // Kind definition row (`Corpus.admit`).
    let admission_v = 1;
    let contribution_v = definition_version(tx, "contribution")?;
    let in_conversation_v = definition_version(tx, "in-conversation")?;
    let produced_v = definition_version(tx, "produced")?;

    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64());
    let next = |prefix: &str| super::door::new_id(prefix);
    let mut created = false;
    let mut needs_claim = false;
    let mut conversation = claimed_conversation(tx, magnet)?;
    if conversation.is_none() {
        conversation = stable_conversation(tx, magnet)?;
        if let Some(id) = conversation.as_deref()
            && !entry_is_conversation(tx, id)?
        {
            conversation = None;
        }
        needs_claim = conversation.is_some();
    }
    if conversation.is_none() {
        let named = ready
            .value
            .get("conversation")
            .and_then(Py::as_str)
            .map(str::to_owned);
        if let Some(named) = named {
            if entry_is_conversation(tx, &named)? {
                conversation = Some(named);
                needs_claim = true;
            }
        }
    }
    if conversation.is_none() {
        let source_name = ready
            .value
            .get("sources")
            .and_then(Py::as_list)
            .and_then(|sources| {
                let [source] = sources else {
                    return None;
                };
                (source.get("kind").and_then(Py::as_str) == Some("conversation"))
                    .then(|| source.get("conversation").and_then(Py::as_str))
                    .flatten()
            })
            .map(str::to_owned);
        let mut name = match source_name {
            Some(source) => {
                conversation_name(tx, &source)?.map(|name| format!("{} (Magnet)", name.trim()))
            }
            None => None,
        };
        if name.as_deref().is_none_or(str::is_empty) {
            name = ready
                .name
                .as_str()
                .filter(|name| !name.trim().is_empty())
                .map(|name| format!("{} (Magnet)", name.trim()));
        }
        let name = name.unwrap_or_else(|| format!("Magnet {magnet}"));
        let cid = next("ent");
        tx.append_entry(&EntryRecord {
            id: cid.clone(),
            family: "entry".into(),
            def_name: Some("conversation".into()),
            def_version: Some(conversation_v),
            body: dict([("name", Py::str(&name)), ("about", Py::str(""))]),
            attributed_to: ready.author.clone(),
            written_by: Some("unattributed-local-request".into()),
            recorded_at: now,
            origin: Some("human".into()),
            link_from: None,
            link_to: None,
            link_relation: None,
            link_relation_version: None,
        })?;
        append_link(
            tx,
            now,
            next("ent"),
            &cid,
            &cid,
            "establishes",
            establishes_v,
            "created directly",
            &ready.author,
        )?;
        append_link(
            tx,
            now,
            next("ent"),
            &ready.author,
            &cid,
            "participates-in",
            participates_v,
            "takes part",
            &ready.author,
        )?;
        let stable_op = format!("magnet-conversation:{magnet}");
        let stable_result = dict([
            ("conversation", Py::str(&cid)),
            ("name", Py::str(&name)),
            ("provisional", Py::Bool(false)),
        ]);
        append_act(
            tx,
            now,
            next("opr"),
            &ready.author,
            "operation-keyed",
            None,
            None,
            None,
            vec![Py::str(&cid)],
            dict([
                ("op", Py::str(&stable_op)),
                (
                    "digest",
                    Py::Str(magnet_conversation_digest(&stable_op).expect("stable key")),
                ),
                ("result", stable_result),
            ]),
        )?;
        conversation = Some(cid);
        created = true;
        needs_claim = true;
    }
    let conversation = conversation.expect("resolved");
    if needs_claim {
        append_act(
            tx,
            now,
            next("opr"),
            &ready.author,
            "own-conversation-claimed",
            Some(&conversation),
            None,
            None,
            Vec::new(),
            dict([("magnet", Py::str(magnet))]),
        )?;
    }

    let adm = next("adm");
    tx.append_entry(&EntryRecord {
        id: adm.clone(),
        family: "admission".into(),
        def_name: Some("admission".into()),
        def_version: Some(admission_v),
        body: dict([
            ("source", Py::str(format!("magnet:{magnet}"))),
            ("locator", Py::str(format!("sha256:{digest}"))),
            ("observed_at", Py::None),
            ("admitted_at", Py::Float(now)),
            ("payload", Py::None),
            ("payload_type", Py::str("application/json")),
            (
                "envelope",
                dict([
                    ("size", Py::int(bytes.len())),
                    ("door", Py::str("magnet-extract")),
                    ("claimed_name", Py::str(format!("{magnet}-extract.json"))),
                    ("claimed_media_type", Py::str("application/json")),
                ]),
            ),
            ("content", Py::str("held")),
            ("batch", Py::None),
        ]),
        attributed_to: ready.author.clone(),
        written_by: Some("unattributed-local-request".into()),
        recorded_at: now,
        origin: None,
        link_from: None,
        link_to: None,
        link_relation: None,
        link_relation_version: None,
    })?;
    let results = summary
        .get("results")
        .cloned()
        .unwrap_or_else(|| Py::int(0));
    let sources = summary
        .get("sources")
        .cloned()
        .unwrap_or_else(|| Py::int(0));
    let result_n = results.dumps();
    let source_n = sources.dumps();
    let words = format!(
        "Extracted one page from this Magnet ({state}): {result_n} result{} from {source_n} source{}.",
        if result_n == "1" { "" } else { "s" },
        if source_n == "1" { "" } else { "s" }
    );
    let post = next("ent");
    tx.append_entry(&EntryRecord {
        id: post.clone(),
        family: "entry".into(),
        def_name: Some("contribution".into()),
        def_version: Some(contribution_v),
        body: dict([
            (
                "parts",
                Py::List(vec![
                    dict([("type", Py::str("text")), ("text", Py::str(words))]),
                    dict([
                        ("type", Py::str("file")),
                        ("ref", Py::str(&adm)),
                        ("media_type", Py::str("application/json")),
                        ("alt", Py::str(format!("{magnet}-extract.json"))),
                    ]),
                ]),
            ),
            ("addressed_to", Py::List(Vec::new())),
        ]),
        attributed_to: ready.author.clone(),
        written_by: Some("unattributed-local-request".into()),
        recorded_at: now,
        origin: None,
        link_from: None,
        link_to: None,
        link_relation: None,
        link_relation_version: None,
    })?;
    append_link(
        tx,
        now,
        next("ent"),
        &post,
        &conversation,
        "in-conversation",
        in_conversation_v,
        "said here",
        &ready.author,
    )?;
    append_act(
        tx,
        now,
        next("opr"),
        &ready.author,
        "turn-said",
        Some(&conversation),
        Some(&post),
        None,
        Vec::new(),
        dict([("action", Py::str("record-only"))]),
    )?;

    let operation = dict([
        ("index", Py::int(0)),
        ("op", Py::str("extract")),
        ("mode", Py::str("m1-page")),
        ("name", ready.name.clone()),
    ]);
    let artifact_result = dict([
        ("ref", Py::str(&adm)),
        ("digest", Py::str(digest)),
        ("size", Py::int(bytes.len())),
        ("media_type", Py::str("application/json")),
    ]);
    let made = next("opr");
    append_act(
        tx,
        now,
        made.clone(),
        &ready.author,
        "magnet-extracted",
        Some(&conversation),
        Some(&post),
        Some(if ready.op.starts_with("magnet-due:") {
            "its Magnet's collection was due on the schedule its configuration sets"
        } else {
            "its Magnet was activated by hand"
        }),
        vec![Py::str(&adm)],
        dict([
            ("magnet", Py::str(magnet)),
            ("mode", Py::str("m1-page")),
            (
                "operation",
                dict([("index", Py::int(0)), ("name", ready.name.clone())]),
            ),
            ("definition_sha256", Py::str(&ready.sha256)),
            (
                "page",
                dict([
                    ("cursor", summary.get("cursor").cloned().unwrap_or(Py::None)),
                    ("state", Py::str(&state)),
                    ("results", results.clone()),
                    (
                        "statuses",
                        summary.get("statuses").cloned().unwrap_or(Py::None),
                    ),
                ]),
            ),
            (
                "artifact",
                dict([
                    ("ref", Py::str(&adm)),
                    ("digest", Py::str(digest)),
                    ("size", Py::int(bytes.len())),
                ]),
            ),
        ]),
    )?;
    append_link(
        tx,
        now,
        next("ent"),
        &made,
        &adm,
        "produced",
        produced_v,
        "made here from what was read",
        &ready.author,
    )?;
    let result = dict([
        ("magnet", Py::str(magnet)),
        ("operation", operation),
        ("state", Py::str(&state)),
        ("conversation", Py::str(&conversation)),
        ("conversation_created", Py::Bool(created)),
        ("post", Py::str(&post)),
        ("artifact", artifact_result),
        ("page", summary),
    ]);
    append_act(
        tx,
        now,
        next("opr"),
        &ready.author,
        "operation-keyed",
        Some(&conversation),
        None,
        None,
        vec![Py::str(&conversation), Py::str(&post)],
        dict([
            ("op", Py::str(&ready.op)),
            ("digest", Py::Str(activation_digest(magnet))),
            ("result", result.clone()),
        ]),
    )?;
    let mut body = result;
    body.set("replayed", Py::Bool(false));
    body.set(
        "cursor",
        mentis_ops::window::reads::change_cursor(position_in(tx)?),
    );
    Ok(((201, body), conversation))
}

#[cfg(unix)]
fn replace_file(from: &std::path::Path, to: &std::path::Path) -> std::io::Result<()> {
    std::fs::rename(from, to)
}

#[cfg(windows)]
fn replace_file(from: &std::path::Path, to: &std::path::Path) -> std::io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{
        MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW,
    };

    let from: Vec<u16> = from.as_os_str().encode_wide().chain(Some(0)).collect();
    let to: Vec<u16> = to.as_os_str().encode_wide().chain(Some(0)).collect();
    // SAFETY: both arguments are live, NUL-terminated UTF-16 paths for the duration of the call.
    if unsafe {
        MoveFileExW(
            from.as_ptr(),
            to.as_ptr(),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
    } == 0
    {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(())
    }
}

fn correct_definition_conversation(root: &std::path::Path, magnet: &str, conversation: &str) {
    if conversation.is_empty() {
        return;
    }
    let path = root
        .join("presentation")
        .join("magnets")
        .join(format!("{magnet}.json"));
    let Ok(raw) = std::fs::read_to_string(&path) else {
        return;
    };
    let Ok(mut value) = serde_json::from_str::<Json>(&raw) else {
        return;
    };
    let Some(object) = value.as_object_mut() else {
        return;
    };
    if object.get("conversation").and_then(Json::as_str) == Some(conversation) {
        return;
    }
    object.insert("conversation".into(), Json::String(conversation.into()));
    object.entry("schema_version").or_insert(Json::from(1));
    let Ok(body) = serde_json::to_string_pretty(&value) else {
        return;
    };
    let tmp = path.with_extension(format!("incoming-{}.json", super::door::new_id("mag")));
    let written = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp)
        .and_then(|mut file| {
            file.write_all(body.as_bytes())?;
            file.sync_all()
        });
    if written.is_ok() && replace_file(&tmp, &path).is_ok() {
        return;
    }
    let _ = std::fs::remove_file(tmp);
}

fn int_is(value: Option<&Py>, want: &str) -> bool {
    matches!(value, Some(Py::Int(digits)) if digits == want)
}

fn status_of(value: Option<&Py>) -> Option<u16> {
    match value {
        Some(Py::Int(digits)) => digits.parse().ok(),
        _ => None,
    }
}

fn is_identity(value: Option<&Py>) -> bool {
    matches!(value, Some(Py::None | Py::Str(_)))
}

fn is_text(value: Option<&Py>) -> bool {
    matches!(value, Some(Py::Str(_)))
}

fn is_count(value: Option<&Py>) -> bool {
    matches!(value, Some(Py::Int(digits)) if !digits.starts_with('-'))
}

/// A `committed` or `replay` body: the contract's "The answer", all of it and nothing else, which is what
/// `results.json` holds and what Python builds. A replay's comes through `_as_stored`, so a result
/// recorded earlier has this shape too.
fn is_result(body: &Py) -> bool {
    let fields = [
        "magnet",
        "operation",
        "state",
        "conversation",
        "conversation_created",
        "post",
        "artifact",
        "page",
        "replayed",
        "cursor",
    ];
    if !has_exactly(body, &fields) {
        return false;
    }
    let is_operation = body.get("operation").is_some_and(|operation| {
        has_exactly(operation, &["index", "op", "mode", "name"])
            && is_count(operation.get("index"))
            && is_text(operation.get("op"))
            && is_text(operation.get("mode"))
            && matches!(operation.get("name"), Some(Py::None | Py::Str(_)))
    });
    let is_artifact = body.get("artifact").is_some_and(|artifact| {
        has_exactly(artifact, &["ref", "digest", "size", "media_type"])
            && is_text(artifact.get("ref"))
            && is_text(artifact.get("digest"))
            && is_count(artifact.get("size"))
            && is_text(artifact.get("media_type"))
    });
    let is_kept = |kept: &Py| {
        has_exactly(kept, &["facet", "reason"])
            && is_text(kept.get("facet"))
            && is_text(kept.get("reason"))
    };
    let is_page = body.get("page").is_some_and(|page| {
        const STATUSES: [&str; 4] = ["ok", "partial", "busy", "unavailable"];
        has_exactly(page, &["cursor", "sources", "results", "statuses", "kept"])
            && is_text(page.get("cursor"))
            && is_count(page.get("sources"))
            && is_count(page.get("results"))
            && page.get("statuses").is_some_and(|statuses| {
                has_exactly(statuses, &STATUSES)
                    && STATUSES.iter().all(|name| is_count(statuses.get(name)))
            })
            && page
                .get("kept")
                .and_then(Py::as_list)
                .is_some_and(|kept| kept.iter().all(is_kept))
    });
    is_operation
        && is_artifact
        && is_page
        && matches!(
            body.get("state").and_then(Py::as_str),
            Some("complete" | "partial")
        )
        && is_text(body.get("conversation"))
        && matches!(body.get("conversation_created"), Some(Py::Bool(_)))
        && is_text(body.get("post"))
        && is_text(body.get("cursor"))
}

/// An answer, as far as `protocol`, `magnet` and being an object go. `None` is no answer.
fn read_answer(body: &[u8], asked: &str) -> Option<Py> {
    let answer = pyjson::loads(std::str::from_utf8(body).ok()?)?;
    let fits = answer.is_dict()
        && int_is(answer.get("protocol"), PROTOCOL)
        && answer.get("magnet").and_then(Py::as_str) == Some(asked);
    fits.then_some(answer)
}

/// `refused`, `internal-protocol-error`, `committed` and `replay`, in the same envelope: which fields
/// their state has, the state against its status and body, and the body's shape. The public answer.
fn enveloped(answer: &Py, state: &str, asked: &str, refused_statuses: &[u16]) -> Option<Said> {
    const ENVELOPE: &[&str] = &[
        "protocol", "state", "magnet", "author", "op", "status", "body",
    ];
    if !has_exactly(answer, ENVELOPE)
        || !is_identity(answer.get("author"))
        || !is_identity(answer.get("op"))
    {
        return None;
    }
    let status = status_of(answer.get("status"))?;
    let body = answer.get("body").filter(|body| body.is_dict())?;
    let error_is_text = match body.get("error") {
        None => true,
        Some(error) => error.as_str().is_some(),
    };
    if !error_is_text {
        return None;
    }
    let said = match state {
        "refused" => refused_statuses.contains(&status) && body.get("error").is_some(),
        "internal-protocol-error" => status == 502 && body.get("error").is_some(),
        "committed" | "replay" => {
            let (want_status, want_replayed) = if state == "committed" {
                (201, false)
            } else {
                (200, true)
            };
            status == want_status
                && body.get("replayed") == Some(&Py::Bool(want_replayed))
                && body.get("magnet").and_then(Py::as_str) == Some(asked)
                && is_result(body)
                && answer.get("author").and_then(Py::as_str).is_some()
                && answer.get("op").and_then(Py::as_str).is_some()
        }
        _ => false,
    };
    said.then(|| (status, body.clone()))
}

/// A `ready`, if that's what this is. Its definition is parsed from `raw`: refusing what Python approved
/// is a disagreement between implementations, not configuration.
fn ready_of(answer: &Py, asked: &str) -> Option<Ready> {
    if !has_exactly(
        answer,
        &["protocol", "state", "magnet", "request", "definition"],
    ) {
        return None;
    }
    let request = answer.get("request")?;
    if !has_exactly(request, &["author", "op", "identity"])
        || request.get("identity") != Some(&identity_of(asked))
    {
        return None;
    }
    let definition = answer.get("definition")?;
    if !has_exactly(definition, &["sha256", "raw", "value"]) {
        return None;
    }
    let raw = definition.get("raw")?.as_str()?;
    let sha256 = definition.get("sha256")?.as_str()?;
    if raw.len() > DEFINITION_MOST || sha256_hex(raw.as_bytes()) != sha256 {
        return None;
    }
    let value = definition.get("value").filter(|value| value.is_dict())?;
    let magnet = match MagnetDefinition::parse(asked, raw) {
        Ok(magnet) => magnet,
        Err(NotADefinition::Malformed(_) | NotADefinition::LaterSchema(_)) => return None,
    };
    // What Python approved is one `extract`, and the artifact has to say so from the checked value.
    let operations = value.get("processing")?.get("operations")?.as_list()?;
    let [operation] = operations else {
        return None;
    };
    if operation.get("op").and_then(Py::as_str) != Some("extract") {
        return None;
    }
    let options = operation
        .get("options")
        .cloned()
        .unwrap_or_else(|| Py::Dict(Vec::new()));
    Some(Ready {
        author: request.get("author")?.as_str()?.to_owned(),
        op: request.get("op")?.as_str()?.to_owned(),
        sha256: sha256.to_owned(),
        raw: raw.to_owned(),
        value: value.clone(),
        name: operation.get("name").cloned().unwrap_or(Py::None),
        options,
        magnet,
    })
}

/// A preflight's statuses that say something. `answers.json`'s `refused_statuses`.
/// 401 is the owner's authentication, which Python asks of both steps.
const PREFLIGHT_REFUSES: &[u16] = &[400, 401, 404, 409, 422, 503];
const COMMIT_REFUSES: &[u16] = &[401, 409, 413, 422, 503];

/// What Rust makes of a preflight. It has nothing to compare an identity with: it doesn't read the body.
pub fn preflight_decides(asked: &str, exchange: &Exchange) -> Preflight {
    let disagree = || Preflight::Says(internal_protocol_error(asked));
    let body = match exchange {
        Exchange::Interrupted => return Preflight::Says(preflight_interrupted(asked)),
        Exchange::NoAnswer => return disagree(),
        Exchange::Whole { status: 200, body } => body,
        Exchange::Whole { .. } => return disagree(),
    };
    let Some(answer) = read_answer(body, asked) else {
        return disagree();
    };
    match answer.get("state").and_then(Py::as_str) {
        Some("ready") => ready_of(&answer, asked)
            .map_or_else(disagree, |ready| Preflight::Ready(Box::new(ready))),
        Some(state @ ("refused" | "internal-protocol-error" | "replay")) => {
            enveloped(&answer, state, asked, PREFLIGHT_REFUSES)
                .map_or_else(disagree, Preflight::Says)
        }
        _ => disagree(),
    }
}

/// What Rust makes of a commit, holding the `ready` it came from. Everything but a whole, well-formed
/// answer for this request is `OutcomeUnknown`: only that says what happened.
pub fn commit_decides(asked: &str, held: &Ready, exchange: &Exchange) -> Commit {
    let unknown = || outcome_unknown(asked, &held.op);
    let Exchange::Whole { status: 200, body } = exchange else {
        return unknown();
    };
    let Some(answer) = read_answer(body, asked) else {
        return unknown();
    };
    let state = answer.get("state").and_then(Py::as_str);
    let Some(state @ ("refused" | "internal-protocol-error" | "committed" | "replay")) = state
    else {
        return unknown();
    };
    let Some(said) = enveloped(&answer, state, asked, COMMIT_REFUSES) else {
        return unknown();
    };
    let names_another = |field: &str, held: &str| {
        answer
            .get(field)
            .and_then(Py::as_str)
            .is_some_and(|named| named != held)
    };
    if names_another("author", &held.author) || names_another("op", &held.op) {
        return unknown();
    }
    said
}

/// What a page comes to, by its sources alone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PageSays {
    Complete,
    Partial,
    SourcesBusy,
    NoReadableSource,
}

/// The useful-source rule. A source is useful only if it contributes a result.
pub fn page_says(page: &Py) -> PageSays {
    let sources = page.get("sources").and_then(Py::as_list).unwrap_or(&[]);
    fn says(source: &Py) -> &str {
        source.get("status").and_then(Py::as_str).unwrap_or("")
    }
    let useful = sources.iter().any(|source| {
        source
            .get("results")
            .and_then(Py::as_list)
            .is_some_and(|results| !results.is_empty())
    });
    if !useful {
        return if sources.iter().any(|source| says(source) == "busy") {
            PageSays::SourcesBusy
        } else {
            PageSays::NoReadableSource
        };
    }
    let kept = page.get("kept").and_then(Py::as_list).unwrap_or(&[]);
    if kept.is_empty() && sources.iter().all(|source| says(source) == "ok") {
        PageSays::Complete
    } else {
        PageSays::Partial
    }
}

/// An artifact's exact bytes: `json.dumps(artifact)`'s default form, members in the contract's order.
pub fn artifact(asked: &str, ready: &Ready, page: Py) -> String {
    dict([
        ("format", Py::str("mentis.magnet-extract")),
        ("version", Py::int(1)),
        ("mode", Py::str("m1-page")),
        ("magnet", Py::str(asked)),
        (
            "request",
            dict([
                ("author", Py::str(ready.author.as_str())),
                ("op", Py::str(ready.op.as_str())),
                ("identity", identity_of(asked)),
            ]),
        ),
        (
            "definition",
            dict([
                ("sha256", Py::str(ready.sha256.as_str())),
                ("raw", Py::str(ready.raw.as_str())),
                ("value", ready.value.clone()),
            ]),
        ),
        (
            "operation",
            dict([
                ("index", Py::int(0)),
                ("op", Py::str("extract")),
                ("mode", Py::str("m1-page")),
                ("name", ready.name.clone()),
                ("options", ready.options.clone()),
            ]),
        ),
        ("page", page),
    ])
    .dumps()
}

/// A private request's head. Its text is Latin-1, as the segment came: Python decodes a request line so.
fn private_head(
    upstream: SocketAddr,
    secret: &str,
    path: &str,
    extra: &str,
    length: usize,
) -> Vec<u8> {
    format!(
        "POST {path} HTTP/1.1\r\nHost: {upstream}\r\n{SECRET_HEADER}: {secret}\r\nContent-Type: \
         application/json\r\n{extra}Content-Length: {length}\r\nConnection: close\r\n\r\n"
    )
    .chars()
    .map(|c| u8::try_from(u32::from(c)).unwrap_or(b'?'))
    .collect()
}

/// Up to the end of one answer, keeping at most what the bounds allow.
async fn read_whole(python: &mut ReadHalf<'_>) -> Exchange {
    let mut held = Vec::with_capacity(4096);
    let mut chunk = [0; 16 * 1024];
    let head_end = loop {
        if let Some(end) = answer_head_end(&held) {
            break end;
        }
        if held.len() > ANSWER_HEAD_MOST {
            return Exchange::NoAnswer;
        }
        match python.read(&mut chunk).await {
            Ok(0) | Err(_) => return Exchange::Interrupted,
            Ok(got) => held.extend_from_slice(&chunk[..got]),
        }
    };
    let Some(head) = read_answer_head(&held[..head_end]) else {
        return Exchange::NoAnswer;
    };
    let length = match head.content_length {
        Some(length)
            if !head.other_framing
                && length <= PRIVATE_ANSWER_MOST
                && !(100..200).contains(&head.status) =>
        {
            length as usize
        }
        _ => return Exchange::NoAnswer,
    };
    while held.len() < head_end + length {
        match python.read(&mut chunk).await {
            Ok(0) | Err(_) => return Exchange::Interrupted,
            Ok(got) => held.extend_from_slice(&chunk[..got]),
        }
    }
    Exchange::Whole {
        status: head.status,
        body: held[head_end..head_end + length].to_vec(),
    }
}

/// Sends and reads at once: Python may answer before it has read everything, and a whole answer then
/// decides however far the sending got. Not being able to send only means an answer may still come.
async fn send_and_read(python: &mut TcpStream, head: &[u8], body: &[u8]) -> Exchange {
    let _ = python.set_nodelay(true);
    let (mut from_python, mut to_python) = python.split();
    let sending = async {
        let _ = to_python.write_all(head).await;
        let _ = to_python.write_all(body).await;
    };
    let reading = read_whole(&mut from_python);
    tokio::pin!(sending, reading);
    let mut sent = false;
    loop {
        tokio::select! {
            answer = &mut reading => return answer,
            () = &mut sending, if !sent => sent = true,
        }
    }
}

async fn preflight(
    upstream: SocketAddr,
    secret: &str,
    magnet: &str,
    body: &[u8],
    credentials: &str,
) -> Exchange {
    let path = format!("/private/magnets/{magnet}/activate/preflight");
    let wire = preflight_body(magnet, body);
    let head = private_head(upstream, secret, &path, credentials, wire.len());
    let exchange = async {
        let Ok(mut python) = TcpStream::connect(upstream).await else {
            return Exchange::Interrupted;
        };
        send_and_read(&mut python, &head, wire.as_bytes()).await
    };
    tokio::time::timeout(PREFLIGHT_WITHIN, exchange)
        .await
        .unwrap_or(Exchange::Interrupted)
}

/// Whether the client has gone: the end of its stream, or its socket failing. What it sent ahead goes in
/// `buffer` for the next request, so those bytes can't hide its end, up to [`AHEAD_MOST`]: past that it
/// can't be seen, and the contract says so. The whole look has [`LAST_LOOK`], so bytes still arriving
/// can't keep it going: a client still there when that's up hasn't left.
pub async fn has_left(client: &mut TcpStream, buffer: &mut Vec<u8>) -> bool {
    let look = async {
        let mut chunk = [0; AHEAD_AT_A_TIME];
        while buffer.len() < AHEAD_MOST {
            let room = (AHEAD_MOST - buffer.len()).min(chunk.len());
            match client.read(&mut chunk[..room]).await {
                Ok(0) | Err(_) => return true,
                Ok(got) => buffer.extend_from_slice(&chunk[..got]),
            }
        }
        false
    };
    tokio::time::timeout(LAST_LOOK, look).await.unwrap_or(false)
}

/// The read's task, and word to it if the client leaves first, by what [`has_left`] sees. Whichever, the
/// task is seen through to its end: what it holds goes back when it stops.
async fn until_it_leaves<T>(
    client: &mut TcpStream,
    buffer: &mut Vec<u8>,
    mut task: tokio::task::JoinHandle<T>,
    gone: &AtomicBool,
) -> Result<T, tokio::task::JoinError> {
    let mut chunk = [0; AHEAD_AT_A_TIME];
    while buffer.len() < AHEAD_MOST {
        let room = (AHEAD_MOST - buffer.len()).min(chunk.len());
        tokio::select! {
            biased;
            done = &mut task => return done,
            read = client.read(&mut chunk[..room]) => match read {
                Ok(0) | Err(_) => {
                    gone.store(true, Ordering::Relaxed);
                    break;
                }
                Ok(got) => buffer.extend_from_slice(&chunk[..got]),
            },
        }
    }
    task.await
}

/// What a whole page comes to: the artifact to commit and its digest, or the refusal that needs no
/// commit. A refusal writes nothing.
pub fn materialized(asked: &str, ready: &Ready, page: Py) -> Result<(String, String), Said> {
    match page_says(&page) {
        PageSays::SourcesBusy => return Err(sources_busy(asked)),
        PageSays::NoReadableSource => return Err(no_readable_source(asked)),
        PageSays::Complete | PageSays::Partial => {}
    }
    let bytes = artifact(asked, ready, page);
    if bytes.len() > ARTIFACT_MOST {
        return Err(artifact_too_large(asked));
    }
    let sha256 = sha256_hex(bytes.as_bytes());
    Ok((bytes, sha256))
}

/// The read and the artifact, off the connection's thread: both can take a moment.
fn read_and_serialize(
    context: &crate::handlers::Context,
    asked: &str,
    ready: &Ready,
    gone: &Arc<AtomicBool>,
) -> Result<(String, String), Said> {
    match activation_page(context, ready.magnet.clone(), gone) {
        Ok(page) => materialized(asked, ready, page),
        // No place in the class, or its time gone: every source is busy, and asking again may find one.
        Err(OpError::Busy { .. } | OpError::Record(RecordError::ScopeExpired)) => {
            Err(sources_busy(asked))
        }
        // Nothing of it could be read, and nothing says that asking again would help.
        Err(error) => {
            say(&format!("activating {asked}: {error}"));
            Err(no_readable_source(asked))
        }
    }
}

const SCHEDULED_SCOPE_ERROR: &str = "the server's scheduled-activity authority collects a scheduled Magnet when it is due, by the author its own record names, and nothing else";

fn scheduled_scope() -> (u16, Json) {
    (
        403,
        serde_json::json!({"error": SCHEDULED_SCOPE_ERROR, "kind": "ScheduledActivityScope"}),
    )
}

fn said_json((status, body): Said) -> Result<(u16, Json), String> {
    serde_json::from_str(&body.dumps())
        .map(|body| (status, body))
        .map_err(|error| error.to_string())
}

/// The due runner's only activation hook. Its scope is rechecked before the read and again at the
/// writer position; it takes the same single activation place and calls the same native record path
/// as a manual press, but presents no owner session and opens no HTTP or worker authority.
pub(super) fn scheduled_activate(
    shared: &Shared,
    due: &crate::magnet_due::Due,
    gone: Arc<AtomicBool>,
) -> Result<(u16, Json), String> {
    if gone.load(Ordering::Relaxed) {
        return Err("the scheduled Magnet pass ended before activation".into());
    }
    let root = shared.mirror.brain();
    if !shared.owner_write.scheduled_allowed()
        || !crate::magnet_due::due_footing(
            shared.context.record.as_ref(),
            root,
            &due.magnet,
            &due.author,
            &due.op,
        )?
    {
        return Ok(scheduled_scope());
    }
    let body = serde_json::to_vec(&serde_json::json!({
        "author": due.author, "op": due.op
    }))
    .expect("JSON encodes");
    let ready = match native_ready(&shared.context, &due.magnet, &body) {
        Some(Ok(ready)) => Arc::new(ready),
        Some(Err(said)) => return said_json(said),
        None => return said_json(internal_protocol_error(&due.magnet)),
    };
    let Ok(_place) = shared.activating.try_acquire() else {
        return said_json(busy(&due.magnet));
    };
    let (bytes, sha256) = match read_and_serialize(&shared.context, &due.magnet, &ready, &gone) {
        Ok(artifact) => artifact,
        Err(said) => return said_json(said),
    };
    if gone.load(Ordering::Relaxed)
        || !shared.owner_write.scheduled_allowed()
        || !crate::magnet_due::due_footing(
            shared.context.record.as_ref(),
            root,
            &due.magnet,
            &due.author,
            &due.op,
        )?
    {
        return Ok(scheduled_scope());
    }
    let root = root.to_path_buf();
    let target = root
        .join("artifacts")
        .join("sha256")
        .join(&sha256[..2])
        .join(&sha256);
    if crate::artifacts::put(&target, bytes.as_bytes(), &sha256).is_err() {
        return said_json(internal_protocol_error(&due.magnet));
    }
    let Some(writer) = shared.writer() else {
        return said_json(internal_protocol_error(&due.magnet));
    };
    let asked = due.magnet.clone();
    let held = ready.clone();
    let raw = bytes;
    let digest = sha256;
    let conversation = due
        .config
        .get("conversation")
        .and_then(Json::as_str)
        .ok_or_else(|| "a due Magnet lost its Magnet Conversation".to_string())?
        .to_owned();
    let author = due.author.clone();
    let magnet = due.magnet.clone();
    let job_root = root.clone();
    let recorded = writer.run(move |tx| {
        if !crate::magnet_due::due_author_in(tx, &magnet, &conversation, &author)? {
            return Err(WriteError::Refused {
                detail: SCHEDULED_SCOPE_ERROR.into(),
            });
        }
        native_record(tx, &job_root, &asked, &held, &raw, &digest)
    });
    match recorded {
        Ok((said, conversation)) => {
            if said.0 == 201 {
                correct_definition_conversation(&root, &due.magnet, &conversation);
            }
            said_json(said)
        }
        Err(WriteError::Refused { ref detail }) if detail == SCHEDULED_SCOPE_ERROR => {
            Ok(scheduled_scope())
        }
        Err(error) if super::door::writer_busy(&error) => said_json(busy(&due.magnet)),
        Err(error) => {
            say(&format!(
                "recording due activation {}: {error:?}",
                due.magnet
            ));
            said_json(internal_protocol_error(&due.magnet))
        }
    }
}

/// Past the door, with a body it hasn't read yet. The Magnet's place is taken only once preflight says
/// there's something to do, so a replay never waits on it, and two preflights may both be done.
pub(super) async fn activate(
    client: &mut TcpStream,
    head: &Head,
    magnet: &str,
    buffer: &mut Vec<u8>,
    still_unread: &mut bool,
    shared: &Shared,
    client_closes: bool,
) -> Ended {
    let length = head.content_length() as usize;
    if !read_body(client, buffer, length).await {
        return Ended::ClientGone;
    }
    let public_body: Vec<u8> = buffer.drain(..length).collect();
    *still_unread = false;

    let answered = |(status, body): Said| {
        Ended::Answered(answers::send_json(
            status,
            &body.dumps(),
            false,
            client_closes,
        ))
    };
    let (upstream, secret) = (shared.upstream, shared.secret.as_str());
    let credentials = credentials(head);
    if let Some(said) = brain_refusal(shared, head) {
        return answered(said);
    }
    // Scheduled activity remains on Python's deliberately scoped credential until the Rust due
    // runner owns that authority. Fresh manual activations of the fully checked native shape need
    // no private round trip; commit still rechecks the owner session and every artifact fact.
    let native =
        shared.owner_write.admits_write(head) && head.get("X-Mentis-Lane") != Some("background");
    let ready = if native {
        let context = shared.context.clone();
        let asked = magnet.to_owned();
        let body = public_body.clone();
        tokio::task::spawn_blocking(move || native_ready(&context, &asked, &body))
            .await
            .ok()
            .flatten()
            .map(|ready| ready.map(Arc::new))
    } else {
        None
    };
    let (ready, native_commit) = match ready {
        Some(Ok(ready)) => (ready, true),
        Some(Err(said)) => return answered(said),
        None => {
            let exchange = preflight(upstream, secret, magnet, &public_body, &credentials).await;
            match preflight_decides(magnet, &exchange) {
                Preflight::Says(said) => return answered(said),
                Preflight::Ready(ready) => (Arc::new(*ready), false),
            }
        }
    };
    let Ok(_place) = shared.activating.try_acquire() else {
        return answered(busy(magnet));
    };

    let gone = Arc::new(AtomicBool::new(false));
    let task = {
        let (context, asked, ready, gone) = (
            shared.context.clone(),
            magnet.to_owned(),
            ready.clone(),
            gone.clone(),
        );
        tokio::task::spawn_blocking(move || read_and_serialize(&context, &asked, &ready, &gone))
    };
    let read = until_it_leaves(client, buffer, task, &gone).await;
    if gone.load(Ordering::Relaxed) {
        return Ended::ClientGone;
    }
    let (bytes, sha256) = match read {
        Ok(Ok(artifact)) => artifact,
        Ok(Err(said)) => return answered(said),
        // Nothing was sent: a defect here, and nothing was written.
        Err(panicked) => {
            say(&format!("activating {magnet} panicked: {panicked}"));
            return answered(internal_protocol_error(magnet));
        }
    };

    let unknown = || answered(outcome_unknown(magnet, &ready.op));
    let connecting = tokio::time::timeout(COMMIT_WITHIN, TcpStream::connect(upstream));
    let Ok(Ok(mut python)) = connecting.await else {
        return unknown();
    };
    // The last point a client leaving means nothing is written: `until_it_leaves` stopped looking.
    if has_left(client, buffer).await {
        return Ended::ClientGone;
    }
    if native_commit {
        if !shared.owner_write.admits_write(head) {
            return answered(owner_required());
        }
        let root = shared.mirror.brain().to_path_buf();
        let target = root
            .join("artifacts")
            .join("sha256")
            .join(&sha256[..2])
            .join(&sha256);
        if crate::artifacts::put(&target, bytes.as_bytes(), &sha256).is_err() {
            return answered(internal_protocol_error(magnet));
        }
        let Some(writer) = shared.writer() else {
            return answered(internal_protocol_error(magnet));
        };
        let asked = magnet.to_owned();
        let held = ready.clone();
        let raw = bytes.clone();
        let digest = sha256.clone();
        let job_root = root.clone();
        let ran = tokio::task::spawn_blocking(move || {
            writer.run(move |tx| native_record(tx, &job_root, &asked, &held, &raw, &digest))
        })
        .await;
        return match ran {
            Ok(Ok((said, conversation))) => {
                if said.0 == 201 {
                    correct_definition_conversation(&root, magnet, &conversation);
                }
                answered(said)
            }
            Ok(Err(error)) if super::door::writer_busy(&error) => answered(busy(magnet)),
            Ok(Err(error)) => {
                say(&format!("recording activation {magnet}: {error:?}"));
                answered(internal_protocol_error(magnet))
            }
            Err(panicked) => {
                say(&format!(
                    "recording activation {magnet} panicked: {panicked}"
                ));
                answered(internal_protocol_error(magnet))
            }
        };
    }
    let path = format!("/private/magnets/{magnet}/activate/commit");
    let extra = format!("{ARTIFACT_HEADER}: {sha256}\r\n{credentials}");
    let commit_head = private_head(upstream, secret, &path, &extra, bytes.len());
    let sending = send_and_read(&mut python, &commit_head, bytes.as_bytes());
    let exchange = tokio::time::timeout(COMMIT_WITHIN, sending)
        .await
        .unwrap_or(Exchange::Interrupted);
    answered(commit_decides(magnet, &ready, &exchange))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use mentis_record::{Position, ReadScope, RecordReader, Row};
    use tokio::net::TcpListener;

    use super::*;

    async fn pair() -> (TcpStream, TcpStream) {
        let listening = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let at = listening.local_addr().unwrap();
        let (accepted, there) = tokio::join!(listening.accept(), TcpStream::connect(at));
        (accepted.unwrap().0, there.unwrap())
    }

    #[test]
    fn base64_is_the_standard_one_with_padding() {
        for (bytes, text) in [
            (&b""[..], ""),
            (b"f", "Zg=="),
            (b"fo", "Zm8="),
            (b"foo", "Zm9v"),
            (b"foob", "Zm9vYg=="),
            (b"\xff\xfe\xfd", "//79"),
        ] {
            assert_eq!(base64(bytes), text);
        }
    }

    fn parsed(text: &[u8]) -> Head {
        super::super::head::parse(text.to_vec())
    }

    #[test]
    fn native_definition_accepts_only_the_fully_checked_first_slice() {
        let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/fixtures/magnet-conformance/activation/definitions.json");
        let fixture: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        let magnet = fixture["magnet"].as_str().unwrap();
        for row in fixture["executable"].as_array().unwrap() {
            let id = row["id"].as_str().unwrap();
            let raw = row["definition"].to_string();
            let got = native_definition(magnet, &raw);
            assert_eq!(got.is_some(), row["answer"] == "ready", "{id}");
            if let Some((checked, _, _, _)) = got {
                assert!(checked.get("schema_version").is_none(), "{id}");
            }
        }
    }

    #[test]
    fn native_prior_answers_the_frozen_replay_or_the_exact_collision() {
        let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/fixtures/magnet-conformance/activation/results.json");
        let fixture = pyjson::loads(&std::fs::read_to_string(path).unwrap()).unwrap();
        let magnet = fixture
            .get("identity")
            .unwrap()
            .get("magnet")
            .unwrap()
            .as_str()
            .unwrap();
        let digest = fixture.get("identity_digest").unwrap().as_str().unwrap();
        let stored = fixture
            .get("complete")
            .unwrap()
            .get("stored")
            .unwrap()
            .clone();
        let detail = dict([
            ("op", Py::str("activate-0001")),
            ("digest", Py::str(digest)),
            ("result", stored.clone()),
        ])
        .dumps();
        let replay = native_prior(
            magnet,
            "activate-0001",
            "ent-keyed",
            &detail,
            Position {
                entry: 1,
                operational: 2,
                delivery: 9,
            },
        )
        .unwrap();
        assert_eq!(replay.0, 200);
        assert_eq!(
            replay.1.dumps(),
            fixture
                .get("complete")
                .unwrap()
                .get("replay")
                .unwrap()
                .get("bytes")
                .unwrap()
                .as_str()
                .unwrap()
        );

        let collision_detail = dict([
            ("op", Py::str("activate-0001")),
            ("digest", Py::str("another-request")),
            ("result", stored),
        ])
        .dumps();
        let collision = native_prior(
            magnet,
            "activate-0001",
            "ent-first",
            &collision_detail,
            Position::default(),
        )
        .unwrap();
        assert_eq!(collision.0, 422);
        assert_eq!(
            collision.1.dumps(),
            "{\"error\": \"this operation key was already used for a different request; nothing was written. A new occurrence uses a new key\", \"op\": \"activate-0001\", \"first\": \"ent-first\", \"refused\": true}"
        );
    }

    #[test]
    fn the_magnet_conversation_key_skips_only_its_route_request_digest() {
        let op = "magnet-conversation:mag-shared";
        let expected =
            sha256_hex(br#"{"magnet": "mag-shared", "route": "fluid-magnet-conversation"}"#);
        assert_eq!(
            magnet_conversation_digest(op).as_deref(),
            Some(expected.as_str())
        );
        assert_ne!(
            magnet_conversation_digest("magnet-conversation:mag-other"),
            Some(expected)
        );
        assert_eq!(magnet_conversation_digest("ordinary-activation"), None);
        let detail = dict([
            ("op", Py::str(op)),
            ("digest", Py::str(magnet_conversation_digest(op).unwrap())),
            ("result", Py::Dict(Vec::new())),
        ])
        .dumps();
        assert!(is_magnet_conversation_beside(op, &detail));
        assert!(!is_magnet_conversation_beside(
            "ordinary-activation",
            &detail
        ));
        assert!(!is_magnet_conversation_beside(op, "{}"));
    }

    struct NativeRow(Vec<String>);

    impl Row for NativeRow {
        fn column_count(&self) -> usize {
            self.0.len()
        }

        fn value(&self, column: usize) -> Result<Value<'_>, RecordError> {
            self.0
                .get(column)
                .map(|value| Value::Text(value.as_bytes()))
                .ok_or(RecordError::NoSuchColumn { column })
        }
    }

    struct NativeScope;

    impl ReadScope for NativeScope {
        fn position(&self) -> Position {
            Position::default()
        }

        fn query(
            &mut self,
            sql: &'static str,
            _params: &[Param<'_>],
            each: &mut dyn FnMut(&dyn Row) -> Result<Flow, RecordError>,
        ) -> Result<(), RecordError> {
            if sql == AUTHOR {
                let row = NativeRow(vec!["entry".into(), "participant".into()]);
                let _ = each(&row)?;
            } else if sql != AUTHOR_SUPERSEDED && sql != PRIOR_KEY {
                panic!("unscoped native preflight statement: {sql}");
            }
            Ok(())
        }

        fn statements(&self) -> u32 {
            3
        }
    }

    struct NativeRecord;

    impl RecordReader for NativeRecord {
        fn read_scope(&self, class: ReadClass) -> Result<Box<dyn ReadScope>, RecordError> {
            assert_eq!(class, ReadClass::Background);
            Ok(Box::new(NativeScope))
        }

        fn corpus_id(&self) -> &str {
            "native-preflight"
        }
    }

    #[test]
    fn fresh_native_preflight_reads_three_scoped_statements_and_the_exact_definition() {
        let root =
            std::env::temp_dir().join(format!("mentis-native-preflight-{}", std::process::id()));
        let folder = root.join("presentation").join("magnets");
        std::fs::create_dir_all(&folder).unwrap();
        let fixture: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(
                std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                    .join("../../tests/fixtures/magnet-conformance/activation/definitions.json"),
            )
            .unwrap(),
        )
        .unwrap();
        let magnet = fixture["magnet"].as_str().unwrap();
        let raw = fixture["executable"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["id"] == "plain")
            .unwrap()["definition"]
            .to_string();
        std::fs::write(folder.join(format!("{magnet}.json")), &raw).unwrap();
        let record: Arc<dyn RecordReader> = Arc::new(NativeRecord);
        let context = crate::handlers::Context {
            dist: root.join("dist"),
            brain: root.join("brain"),
            record,
            snapshots: Arc::new(
                super::super::snapshot::Snapshots::held_without_record_for_server_test(Arc::new(
                    crate::mars::runs::Runs::new(),
                )),
            ),
            window: Arc::new(mentis_ops::window::Window::new(&root, &root.join("dist"))),
            runs: Arc::new(mentis_ops::working_views::Registry::new(1)),
            needs_you: Arc::new(mentis_ops::working_views::Registry::new(1)),
        current_work: mentis_ops::current_work::CurrentWork::new(),
        };
        let ready = native_ready(
            &context,
            magnet,
            br#"{"author":" ent-author ","op":"activate-native"}"#,
        )
        .unwrap()
        .unwrap();
        assert_eq!(ready.author, "ent-author");
        assert_eq!(ready.op, "activate-native");
        assert_eq!(ready.raw, raw);
        assert_eq!(ready.sha256, sha256_hex(raw.as_bytes()));
        assert!(ready.value.get("schema_version").is_none());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn the_owner_s_credential_goes_on_as_it_came_and_nothing_else_of_the_head_does() {
        let head = parsed(
            b"POST /fluid/api/magnets/mag-a/activate HTTP/1.1\r\nHost: localhost\r\n\
              X-Mentis-Client: 1\r\nX-Mentis-Worker: forged\r\nX-Mentis-Boot-Secret: guessed\r\n\
              authorization: Bearer tok-1\r\nAuthorization: Bearer tok-2\r\n\
              Cookie: a=1; mentis_owner_x=tok-3\r\ncookie: b=2\r\n\r\n",
        );
        assert_eq!(
            credentials(&head),
            "Authorization: Bearer tok-1\r\nCookie: a=1; mentis_owner_x=tok-3\r\nCookie: b=2\r\n"
        );
        let none =
            parsed(b"POST /x HTTP/1.1\r\nHost: localhost\r\nX-Mentis-Worker: forged\r\n\r\n");
        assert_eq!(credentials(&none), "");
    }

    #[test]
    fn a_credential_a_line_can_t_carry_whole_is_not_sent() {
        // A folded value keeps its line ending: sent on, it would add a line of its own to the private head.
        let head = parsed(
            b"POST /x HTTP/1.1\r\nAuthorization: Bearer tok\r\n X-Mentis-Peer: 1.2.3.4\r\n\
              Cookie: a=1\r\n\tb=2\r\nCookie: c=3\r\n\r\n",
        );
        assert_eq!(credentials(&head), "Cookie: c=3\r\n");
    }

    #[test]
    fn the_brain_binding_goes_with_both_phases_credentials_and_cannot_be_dropped() {
        let head = parsed(b"POST /x HTTP/1.1\r\nX-Mentis-Brain: brain-instance\r\n\r\n");
        assert_eq!(credentials(&head), "X-Mentis-Brain: brain-instance\r\n");
        let folded = parsed(b"POST /x HTTP/1.1\r\nX-Mentis-Brain: brain\r\n other\r\n\r\n");
        assert_eq!(credentials(&folded), "X-Mentis-Brain: invalid-binding\r\n");
    }

    #[test]
    fn at_most_the_stated_cookie_lines_go_on() {
        let mut text = b"POST /x HTTP/1.1\r\n".to_vec();
        for at in 0..(COOKIE_LINES_MOST + 10) {
            text.extend_from_slice(format!("Cookie: n{at}=v\r\n").as_bytes());
        }
        text.extend_from_slice(b"\r\n");
        let sent = credentials(&parsed(&text));
        assert_eq!(sent.matches("Cookie: ").count(), COOKIE_LINES_MOST);
    }

    #[test]
    fn a_401_from_either_step_is_python_s_refusal_and_decides() {
        let body = r#"{"error": "this is an owner operation: log in as the owner (a local process or shell is not the owner)", "kind": "OwnerAuthRequired", "login": "/owner/login", "configured": true}"#;
        let wire = format!(
            r#"{{"protocol": 1, "state": "refused", "magnet": "mag-a", "author": null, "op": null, "status": 401, "body": {body}}}"#
        );
        let exchange = Exchange::Whole {
            status: 200,
            body: wire.into_bytes(),
        };
        match preflight_decides("mag-a", &exchange) {
            Preflight::Says((status, said)) => {
                assert_eq!(status, 401);
                assert_eq!(said.dumps(), body);
            }
            Preflight::Ready(_) => panic!("a refusal is not ready"),
        }
    }

    #[test]
    fn a_brain_refusal_at_commit_is_a_known_non_mutating_answer() {
        let table: serde_json::Value = serde_json::from_str(include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../tests/fixtures/magnet-conformance/activation/answers.json"
        )))
        .unwrap();
        let ready_wire = table["rows"][0]["wire_text"].as_str().unwrap();
        let magnet = "mag-a1c7e2f09b3d4e68";
        let Preflight::Ready(held) = preflight_decides(
            magnet,
            &Exchange::Whole {
                status: 200,
                body: ready_wire.as_bytes().to_vec(),
            },
        ) else {
            panic!("the ready fixture is ready");
        };
        for kind in ["BrainChanged", "BrainUnconfirmed"] {
            let body = dict([
                ("error", Py::str("Nothing was recorded")),
                ("kind", Py::str(kind)),
            ]);
            let wire = dict([
                ("protocol", Py::int(1)),
                ("state", Py::str("refused")),
                ("magnet", Py::str(magnet)),
                ("author", Py::None),
                ("op", Py::None),
                ("status", Py::int(409)),
                ("body", body.clone()),
            ]);
            assert_eq!(
                commit_decides(
                    magnet,
                    &held,
                    &Exchange::Whole {
                        status: 200,
                        body: wire.dumps().into_bytes(),
                    }
                ),
                (409, body)
            );
        }
    }

    #[test]
    fn only_one_spelling_of_the_path_is_this_route() {
        for (path, segment_) in [
            ("/fluid/api/magnets/mag-a/activate", Some("mag-a")),
            ("/fluid/api/magnets/mag-bad!/activate", Some("mag-bad!")),
            ("/fluid/api/magnets/mag-a%2fb/activate", Some("mag-a%2fb")),
            ("/fluid/api/magnets/mag-a;b/activate", Some("mag-a;b")),
            ("/fluid/api/magnets/mag-a#b/activate", None),
            ("/fluid/api/magnets//activate", None),
            ("/fluid/api/magnets/a/b/activate", None),
            ("/fluid/api/magnets/mag-a/activate/", None),
            ("/fluid/api/magnets/mag-a/read", None),
        ] {
            assert_eq!(segment(path), segment_, "{path}");
        }
    }

    #[test]
    fn a_segment_is_this_route_only_while_its_preflight_fits_python_s_line_limit() {
        let path = |segment: &str| format!("/fluid/api/magnets/{segment}/activate");
        let line = |segment: &str| {
            format!("POST /private/magnets/{segment}/activate/preflight HTTP/1.1\r\n").len()
        };
        let longest = "m".repeat(SEGMENT_MOST);
        assert_eq!(longest.len(), 65_484);
        assert_eq!(line(&longest), 65_536);
        assert_eq!(segment(&path(&longest)), Some(longest.as_str()));
        let over = "m".repeat(SEGMENT_MOST + 1);
        assert_eq!(segment(&path(&over)), None);
        // By the bytes Latin-1 sends, not by how this text spells them.
        let wide = "\u{e9}".repeat(SEGMENT_MOST);
        assert_eq!(segment(&path(&wide)), Some(wide.as_str()));
    }

    #[tokio::test]
    async fn a_client_that_has_gone_is_seen_and_one_still_there_is_not_taken_for_it() {
        let mut buffer = Vec::new();
        let (mut here, mut there) = pair().await;
        assert!(!has_left(&mut here, &mut buffer).await);
        there.write_all(b"GET").await.unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(!has_left(&mut here, &mut buffer).await, "bytes sent ahead");
        assert_eq!(buffer, b"GET", "they stay for the next request");

        drop(there);
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(has_left(&mut here, &mut buffer).await, "behind those bytes");
        assert_eq!(buffer, b"GET");

        let (mut here, there) = pair().await;
        drop(there);
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(has_left(&mut here, &mut Vec::new()).await);
    }

    #[tokio::test]
    async fn bytes_sent_ahead_stop_being_read_at_the_bound_and_the_end_behind_them_isn_t_seen() {
        let (mut here, mut there) = pair().await;
        there.write_all(&[b'G'; AHEAD_MOST + 10]).await.unwrap();
        drop(there);
        tokio::time::sleep(Duration::from_millis(50)).await;
        let mut buffer = Vec::new();
        assert!(
            !has_left(&mut here, &mut buffer).await,
            "the contract's exception"
        );
        assert_eq!(buffer.len(), AHEAD_MOST);
    }

    #[tokio::test]
    async fn a_client_trickling_bytes_does_not_keep_the_last_look_going() {
        let (mut here, there) = pair().await;
        there.set_nodelay(true).unwrap();
        let mut there = there.into_std().unwrap();
        there.set_nonblocking(false).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let told = stop.clone();
        // A byte every 100 us, spun because a sleep is too coarse: per read, this took 7.6 s to the bound.
        let trickle = std::thread::spawn(move || {
            use std::io::Write;
            while !told.load(Ordering::Relaxed) && there.write_all(b"G").is_ok() {
                let sent = std::time::Instant::now();
                while sent.elapsed() < Duration::from_micros(100) {
                    std::hint::spin_loop();
                }
            }
        });
        tokio::time::sleep(Duration::from_millis(50)).await;

        let mut buffer = Vec::new();
        let began = std::time::Instant::now();
        let left = has_left(&mut here, &mut buffer).await;
        let took = began.elapsed();
        stop.store(true, Ordering::Relaxed);
        trickle.join().unwrap();

        assert!(!left, "it's still there");
        assert!(
            !buffer.is_empty(),
            "what it sent stays for the next request"
        );
        assert!(
            buffer.len() < AHEAD_MOST,
            "the deadline ended it, not the bound"
        );
        // Far above 1 ms for a loaded machine, far below the seconds a look per read took.
        assert!(took < Duration::from_secs(2), "the look took {took:?}");
    }

    #[tokio::test]
    async fn while_it_reads_a_client_leaving_behind_bytes_it_sent_ahead_tells_the_task() {
        let (mut here, mut there) = pair().await;
        let gone = Arc::new(AtomicBool::new(false));
        let told = gone.clone();
        let task = tokio::task::spawn_blocking(move || {
            while !told.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(1));
            }
            7
        });
        there.write_all(b"GET").await.unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
        drop(there);
        let mut buffer = Vec::new();
        let done = until_it_leaves(&mut here, &mut buffer, task, &gone).await;
        assert_eq!(done.unwrap(), 7);
        assert_eq!(buffer, b"GET");
    }
}
