//! A post (`posting.post`, actions `record-only`, `ask-participant` and `ask-mentis`, the last in
//! `crate::agent_post_intake`) on the one writer:
//! the Turn, its reply link and Topic filings, `turn-said`, what each addressed Participant now
//! owes (`owe`), the coordination it grants, a claim an answered question was holding, and the
//! author's operation key, in one transaction. The caller hands each recorded request to native
//! dispatch only after it commits; nothing is dispatched from here.
//!
//! **Owned shape** (everything else is forwarded, nothing written): plain text and inline
//! references (Topic, Turn, Conversation, acquired source) as parts. For `ask-participant`: new
//! work, or a reply that may continue work (`crate::agent_post_reply`); one or more dispatch specs naming a
//! current Participant, each with an optional named runtime, model, effort, Persona (or `none`),
//! `coordinate`, `authority`, `follow_up`, `consent` and `governed`; `replies_to` a Turn that
//! stands, `addressed_to`, `topics` of this Conversation, `because` and `op`; for `ask-mentis`
//! no spec, with `ask_mentis` and `governed`; for `record-only`, what a post that only records
//! ignores. No answer chosen, execution mode, repository, reach, stated requirements, staged
//! artifact, object or anchor parts.
//!
//! **Authority and facts are read from the record inside the job.** The only outside fact is the
//! MARS catalogue, asked for only when a Participant's declared default runtime must be judged
//! (`runtime_judge`): the first pass writes nothing and says so, and the second is given it.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use mentis_record::pyjson::{self, Py, dict};
use mentis_record::write::opkeys;
use mentis_record::write::{ActRecord, EntryRecord, Txn, WriteError, Writer};
use mentis_record::{Flow, Param, RecordError, Row, Value};
use serde_json::{Map, Value as Json};

use crate::agent_post_chose::{self as choosing, Choice};
use crate::agent_post_decided as decided;
use crate::agent_post_intake::{self as intake, Designated};
use crate::agent_post_reply::{self as reply, Plan, Said};
use crate::artifacts::{R, Rec, Stop, fwd, py_repr, standings, text_col};
use crate::mars::handoff::CallerSaid;
use crate::mars::{NodeOffer, admission, auth, model, quota, selection};
use crate::outcomes::strip;
use crate::pypath;
use crate::resumption;
use crate::turns::{CONTRIBUTION, IN_CONVERSATION, definition, links_from, owner};

pub const ACTION: &str = "ask-participant";
pub const RECORD_ONLY: &str = "record-only";
const UNATTRIBUTED: &str = "unattributed-local-request";
const KEYED: &str = "operation-keyed";
const ABOUT_TOPIC: &str = "about-topic";
const TOPIC_OF: &str = "topic-of";
const DESIGNATED_AS: &str = "designated-as";
const REPLIES_TO: &str = "replies-to";
const NO_PERSONA: &str = "none";

pub(crate) const PRIOR_KEY: &str = "SELECT id, at, detail FROM operational INDEXED BY idx_operational_actor \
    WHERE actor = ?1 AND act = 'operation-keyed' AND json_extract(detail, '$.op') = ?2 ORDER BY seq";

/// The one shared interpretation of a [`PRIOR_KEY`] row. Keeping the selected columns and their
/// Python-shaped values here prevents keyed-write callers from silently disagreeing when the query
/// grows a column.
pub(crate) struct PriorKeyRow {
    pub id: String,
    pub at: Py,
    pub detail: Py,
}

pub(crate) fn prior_key_row(row: &dyn Row) -> Result<Option<PriorKeyRow>, RecordError> {
    let id = text_col(row, 0)?.unwrap_or_default();
    let at = match row.value(1)? {
        Value::Real(value) => Py::Float(value),
        Value::Integer(value) => Py::Float(value as f64),
        _ => return Ok(None),
    };
    let Some(detail) = text_col(row, 2)?.and_then(|raw| pyjson::loads(&raw)) else {
        return Ok(None);
    };
    Ok(Some(PriorKeyRow { id, at, detail }))
}
const CONVERSATION_ENTRY: &str = "SELECT 1 FROM entry WHERE id = ?1 AND family = 'entry' \
    AND def_name = 'conversation' AND link_relation IS NULL LIMIT 1";
const LATER_VERSION: &str = "SELECT 1 FROM entry WHERE link_from = ?1 \
    AND link_relation = 'supersedes' LIMIT 1";
const PARTICIPANT: &str = "SELECT 1 FROM entry e WHERE e.id = ?1 AND e.family = 'entry' \
    AND e.def_name = 'participant' AND e.link_relation IS NULL AND NOT EXISTS (SELECT 1 FROM entry s \
    WHERE s.link_from = e.id AND s.link_relation = 'supersedes') LIMIT 1";
/// `association(cv, conversation)`: every Magnet a claim or an owner route names here.
const CLAIMED: &str = "SELECT json_extract(detail, '$.magnet') FROM operational \
    INDEXED BY idx_operational_conversation \
    WHERE conversation = ?1 AND act = 'own-conversation-claimed' \
    AND json_extract(detail, '$.magnet') IS NOT NULL";
const ROUTED: &str = "SELECT json_extract(detail, '$.own[1]') FROM operational \
    INDEXED BY idx_operational_conversation \
    WHERE conversation = ?1 AND act = 'agent-request-routed' \
    AND json_extract(detail, '$.own[0]') = 'magnet'";
const INTAKE_LINKS: &str = "SELECT id, link_from, link_to FROM entry \
    WHERE def_name = 'carries-intake' AND link_relation = 'carries-intake' ORDER BY seq";
const NUMBER: &str = "WITH members AS (SELECT DISTINCT e.id, e.recorded_at, e.seq FROM entry h \
    JOIN entry e ON e.id = h.link_from WHERE h.link_to = ?1 AND h.link_relation = 'in-conversation' \
    AND e.family = 'entry' AND e.def_name = 'contribution' AND e.link_relation IS NULL), \
    numbered AS (SELECT id, ROW_NUMBER() OVER (ORDER BY recorded_at, seq) AS n FROM members) \
    SELECT n FROM numbered WHERE id = ?2";
/// Every newest live `scoped-to` placement of one entry (`placement_delivery`).
const PLACEMENTS: &str = "SELECT id, link_to, body, recorded_at FROM entry \
    WHERE link_from = ?1 AND link_relation = 'scoped-to' ORDER BY seq";
const WHOLE_BRAIN: &str = "SELECT id FROM entry WHERE +family = 'entry' \
    AND def_name = 'whole-brain' ORDER BY seq";

/// The deliberate whole-Brain placement destinations, in record order. Placement writers and
/// dispatch must resolve the same entries; the statement stays registered once in this module.
pub(crate) fn whole_brain_destinations(rec: &mut Rec<'_, '_>) -> R<Vec<String>> {
    let mut ids = Vec::new();
    rec.tx.query(WHOLE_BRAIN, &[], &mut |row| {
        if let Some(id) = text_col(row, 0)? {
            ids.push(id);
        }
        Ok(Flow::Continue)
    })?;
    Ok(ids)
}
/// Every read this module runs itself, registered with the door's EXPLAIN-plan guard. The rest are
/// `artifacts`', `turns`', `mentis-rules`' and the native dispatch reads.
pub const STATEMENTS: [&str; 10] = [
    PRIOR_KEY,
    CONVERSATION_ENTRY,
    LATER_VERSION,
    PARTICIPANT,
    CLAIMED,
    ROUTED,
    INTAKE_LINKS,
    NUMBER,
    PLACEMENTS,
    WHOLE_BRAIN,
];

/// One addressee marked for work.
#[derive(Clone, Debug)]
pub struct Spec {
    participant: String,
    /// The words this addressee is asked, when they differ from the post's shared text.
    work: Option<String>,
    runtime: Option<String>,
    /// The execution node the author named: that node or a refusal, never another.
    node: Option<String>,
    model: Option<String>,
    effort: Option<String>,
    persona: Option<String>,
    coordinate: bool,
    authority: Option<Vec<String>>,
    /// What the author said may follow, and which operations need no asking, as said: judged
    /// in the job, in Python's order.
    follow_up: Option<Py>,
    consent: Option<Py>,
    /// The governing material the author named; `[]` says nothing governs this work.
    governed: Option<Vec<String>>,
    solution: Option<Py>,
    reasoning: Option<Py>,
    difficulty: Option<String>,
    relation: Option<Py>,
    relation_ref: Option<Py>,
    exploratory: Option<Py>,
    done_when: Option<Py>,
    scope: Option<Py>,
    requires: Vec<String>,
    activity: Option<String>,
    advisory_tier: Option<Py>,
    authority_sensitive: Option<Py>,
    execution_mode: Option<Py>,
    execution_mode_ack: Option<Py>,
    repository: Option<Py>,
    reach: Option<Py>,
    /// `deadline_s` as sent, absent when the spec has no such key (`"deadline_s" in spec`):
    /// handed to dispatch, which reads it as the run's `hard_s` (`agents_perform`).
    deadline_s: Option<Py>,
}

/// The request as the author sent it, in the one shape this module owns.
#[derive(Clone, Debug)]
pub struct Asked {
    pub conversation: String,
    author: String,
    parts: Vec<Py>,
    /// The post's `text`, as sent: the words an agent is asked in (`body.get("text")`).
    text: Option<String>,
    addressed_to: Vec<Py>,
    replies_to: Option<String>,
    topics: Vec<String>,
    because: Option<String>,
    specs: Vec<Spec>,
    action: Action,
    /// The decision this post chooses, answers or withdraws, as sent.
    chose: Option<Py>,
    op: Option<String>,
    /// What the operation key's digest covers (`keyed_request`).
    request: Py,
    /// What the render engine said of each exact address the post's object references name
    /// (`objectref`), read before the writer job; `None` when it was not asked.
    pub exact: Option<crate::objectref::Readings>,
}

/// What the author asked the post to do.
#[derive(Clone, Debug)]
enum Action {
    AskParticipant,
    AskMentis(Intake),
    /// A post that only records, and the keys it was sent that it never acts on.
    RecordOnly(Vec<&'static str>),
}

/// What an `ask-mentis` post says of its request: the permissions, as sent, and what governs it.
#[derive(Clone, Debug)]
struct Intake {
    permissions: Option<Py>,
    governed: Option<Vec<String>>,
}

impl Asked {
    /// The exact addresses the engine is asked about before this post is written, when it
    /// carries object references (`objectref::wanted`); `None` when it carries none.
    pub fn object_addresses(&self) -> Option<Vec<String>> {
        self.parts
            .iter()
            .any(crate::objectref::is_object)
            .then(|| crate::objectref::wanted(&self.parts))
    }

    /// WHAT THIS DOOR RECEIVED, as a receipt the sender can check (`fluid.commands.received`):
    /// the words of every part that carries any, joined in order, counted in characters and
    /// hashed (SHA-256 of their UTF-8). A composer compares it with what it sent, so text lost
    /// between the editor and the record can't pass unnoticed.
    pub fn received(&self) -> Py {
        received_of(self.parts.iter().filter_map(|part| part.get("text").and_then(Py::as_str)))
    }

    fn action(&self) -> &'static str {
        match self.action {
            Action::AskParticipant => ACTION,
            Action::AskMentis(_) => intake::ACTION,
            Action::RecordOnly(_) => RECORD_ONLY,
        }
    }
}

/// The receipt of some words: `{"parts_text_chars": n, "parts_text_sha256": hex}` over the
/// pieces joined, `n` in Unicode characters as Python's `len` counts them.
pub fn received_of<'a>(pieces: impl Iterator<Item = &'a str>) -> Py {
    use sha2::{Digest, Sha256};
    let words: String = pieces.collect();
    let digest = Sha256::digest(words.as_bytes());
    let hex: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();
    dict([
        ("parts_text_chars", Py::Int(words.chars().count().to_string())),
        ("parts_text_sha256", Py::str(hex)),
    ])
}

/// What one call came to.
#[derive(Clone, Debug)]
pub struct Posted {
    /// `posting.post`'s own answer (a replay carries `replayed`).
    pub operation: Py,
    /// The requests recorded now, each to be handed to dispatch once, with why and in what
    /// words (`dispatch_soon`'s `because` and `work`). Empty on a replay.
    pub dispatch: Vec<(String, CallerSaid)>,
    /// The work a closed decision form resumes, as `(work, its work-resumed act)`.
    pub resumed: Vec<(String, String)>,
    /// The Conversation's current name.
    pub home_name: String,
    /// What the door received ([`Asked::received`]), answered to the sender to check.
    pub received: Py,
}

#[derive(Clone, Debug)]
pub enum Decision {
    Posted(Box<Posted>),
    /// Python's refusal, status and body; nothing written.
    Refused {
        status: u16,
        body: Py,
    },
    /// A declared default runtime must be judged: nothing written; run again with the offers.
    NeedsOffers,
    /// Not a case this owns: nothing written.
    Forward(&'static str),
}

/// What the job needs from outside the record.
pub struct World<'a> {
    pub root: &'a Path,
    pub now: f64,
    pub new_id: &'a mut dyn FnMut(&str) -> String,
    /// The execution nodes' catalogues, when the first pass asked for them.
    pub offers: Option<&'a [NodeOffer]>,
}

/// Whether this body names an action that asks an agent at all.
pub fn addresses_an_agent(body: &Json) -> bool {
    matches!(
        body.get("action").and_then(Json::as_str),
        Some(ACTION | intake::ACTION)
    )
}

fn json_py(value: &Json) -> Option<Py> {
    pyjson::loads(&value.to_string())
}

/// `None` or text: `Err` for anything else.
fn optional_text(object: &Map<String, Json>, key: &str) -> Result<Option<String>, ()> {
    match object.get(key) {
        None | Some(Json::Null) => Ok(None),
        Some(Json::String(value)) => Ok(Some(value.clone())),
        _ => Err(()),
    }
}

fn non_empty(object: &Map<String, Json>, key: &str) -> Result<Option<String>, ()> {
    match optional_text(object, key)? {
        Some(value) if value.is_empty() || value.trim() != value => Err(()),
        value => Ok(value),
    }
}

fn optional_bool(object: &Map<String, Json>, key: &str) -> Result<bool, ()> {
    match object.get(key) {
        None | Some(Json::Null) => Ok(false),
        Some(Json::Bool(value)) => Ok(*value),
        _ => Err(()),
    }
}

fn spec(value: &Json) -> Option<Spec> {
    const ALLOWED: [&str; 30] = [
        "participant",
        "work",
        "node",
        "runtime",
        "model",
        "effort",
        "persona",
        "new_instance",
        "coordinate",
        "authority",
        "follow_up",
        "consent",
        "governed",
        "solution",
        "reasoning",
        "difficulty",
        "relation",
        "relation_ref",
        "exploratory",
        "done_when",
        "scope",
        "requires",
        "activity",
        "advisory_tier",
        "authority_sensitive",
        "execution_mode",
        "execution_mode_ack",
        "repository",
        "reach",
        "deadline_s",
    ];
    let object = value.as_object()?;
    if object.keys().any(|key| !ALLOWED.contains(&key.as_str())) {
        return None;
    }
    // `new_instance` is told to the hand-off only; it records nothing.
    optional_bool(object, "new_instance").ok()?;
    let persona = optional_text(object, "persona")
        .ok()?
        .map(|persona| persona.trim().to_owned())
        .filter(|persona| !persona.is_empty());
    let requires = match object.get("requires") {
        None | Some(Json::Null) => Vec::new(),
        Some(Json::Array(items)) => items
            .iter()
            .map(|item| item.as_str().map(str::to_owned))
            .collect::<Option<Vec<_>>>()?,
        _ => return None,
    };
    Some(Spec {
        participant: non_empty(object, "participant").ok()??,
        work: optional_text(object, "work").ok()?,
        runtime: non_empty(object, "runtime").ok()?,
        node: non_empty(object, "node").ok()?,
        model: non_empty(object, "model").ok()?,
        effort: non_empty(object, "effort").ok()?,
        persona,
        coordinate: optional_bool(object, "coordinate").ok()?,
        authority: texts(object.get("authority"))?,
        follow_up: said(object.get("follow_up"))?,
        consent: said(object.get("consent"))?,
        governed: texts(object.get("governed"))?,
        solution: said(object.get("solution"))?,
        reasoning: said(object.get("reasoning"))?,
        difficulty: optional_text(object, "difficulty").ok()?,
        relation: said(object.get("relation"))?,
        relation_ref: said(object.get("relation_ref"))?,
        exploratory: said(object.get("exploratory"))?,
        done_when: said(object.get("done_when"))?,
        scope: said(object.get("scope"))?,
        requires,
        activity: optional_text(object, "activity").ok()?,
        advisory_tier: said(object.get("advisory_tier"))?,
        authority_sensitive: said(object.get("authority_sensitive"))?,
        execution_mode: said(object.get("execution_mode"))?,
        execution_mode_ack: said(object.get("execution_mode_ack"))?,
        repository: said(object.get("repository"))?,
        reach: said(object.get("reach"))?,
        // Any value is carried as said; only a positive number becomes a limit.
        deadline_s: match object.get("deadline_s") {
            None => None,
            Some(value) => Some(json_py(value)?),
        },
    })
}

/// A field absent (or null), or a list of text. `None` for anything else.
fn texts(value: Option<&Json>) -> Option<Option<Vec<String>>> {
    match value {
        None | Some(Json::Null) => Some(None),
        Some(Json::Array(items)) => items
            .iter()
            .map(|item| item.as_str().map(str::to_owned))
            .collect::<Option<Vec<_>>>()
            .map(Some),
        _ => None,
    }
}

/// A field absent (or null), or whatever was said.
fn said(value: Option<&Json>) -> Option<Option<Py>> {
    match value {
        None | Some(Json::Null) => Some(None),
        Some(value) => json_py(value).map(Some),
    }
}

/// `operational.follow_up_value`, or Python's words refusing it.
pub(crate) fn follow_up_value(raw: &Py) -> Result<Py, &'static str> {
    match raw {
        Py::Str(word) if word == "ask" || word == "unrestricted" => Ok(raw.clone()),
        Py::Dict(_) => match raw.get("depth") {
            Some(Py::Int(depth)) if !depth.starts_with('-') && depth.chars().any(|c| c != '0') => {
                Ok(dict([("depth", Py::Int(depth.clone()))]))
            }
            _ => Err(FOLLOW_UP_WORDS),
        },
        _ => Err(FOLLOW_UP_WORDS),
    }
}

const FOLLOW_UP_WORDS: &str = "follow_up is \"ask\", \"unrestricted\", or {\"depth\": N} with N a \
     whole number of 1 or more";

fn strings(value: Option<&Json>) -> Option<Vec<String>> {
    match value {
        None => Some(Vec::new()),
        Some(Json::Array(items)) => items
            .iter()
            .map(|item| item.as_str().filter(|s| !s.is_empty()).map(str::to_owned))
            .collect(),
        _ => None,
    }
}

/// The inline references a part may be, beside text.
const REFERENCES: [&str; 4] = ["topic", "turn", "conversation", "acquired"];

/// A part naming staged bytes, as a composer attaches them: its `type`, `ref`, `media_type`, `alt`
/// and `text` and nothing else.
fn staged_part(object: &Map<String, Json>) -> Option<Py> {
    let reference = object.get("ref")?.as_str()?;
    if !reference.starts_with("sha256:") {
        return None;
    }
    object.get("type")?.as_str()?;
    let mut fields = Vec::new();
    for name in ["type", "ref", "media_type", "alt", "text"] {
        match object.get(name) {
            None => {}
            Some(value @ (Json::Null | Json::String(_))) => {
                fields.push((name.to_owned(), json_py(value)?))
            }
            Some(_) => return None,
        }
    }
    (fields.len() == object.len()).then_some(Py::Dict(fields))
}

/// One content part this module records as sent: text, an inline reference by id, an anchor
/// (`anchors::check_parts`), or staged bytes. Objects are Python's to check.
fn part(value: &Json) -> Option<Py> {
    let object = value.as_object()?;
    if let Some(staged) = staged_part(object) {
        return Some(staged);
    }
    let kind = object.get("type")?.as_str()?;
    if kind == crate::objectref::PART {
        // Whatever shape it has: `objectref.refusal` judges it, in Python's words.
        return json_py(value);
    }
    if kind == "anchor" {
        let anchor = object.get("ref")?.as_str()?;
        return (object.len() == 2 && !anchor.starts_with("staged:"))
            .then(|| dict([("type", Py::str("anchor")), ("ref", Py::str(anchor))]));
    }
    let text = object.get("text")?.as_str()?;
    if kind == "text" {
        return (object.len() == 2)
            .then(|| dict([("type", Py::str("text")), ("text", Py::str(text))]));
    }
    let reference = object.get("ref")?.as_str()?;
    (REFERENCES.contains(&kind) && object.len() == 3 && !reference.starts_with("staged:")).then(
        || {
            dict([
                ("type", Py::str(kind)),
                ("ref", Py::str(reference)),
                ("text", Py::str(text)),
            ])
        },
    )
}

/// The body of a post, when it is the shape this module owns.
pub fn asked(body: &Json) -> Option<Asked> {
    asked_shape(body, false)
}

/// [`asked`]; `wordless` admits work asked in no authored words, which only a managed request
/// may be: its words are its frozen context's.
fn asked_shape(body: &Json, wordless: bool) -> Option<Asked> {
    const ALLOWED: [&str; 14] = [
        "chose",
        "ask_mentis",
        "governed",
        "conversation",
        "author",
        "text",
        "parts",
        "addressed_to",
        "topics",
        "because",
        "action",
        "dispatch",
        "op",
        "replies_to",
    ];
    let object = body.as_object()?;
    let action = object.get("action")?.as_str()?;
    let known = [ACTION, intake::ACTION, RECORD_ONLY].contains(&action);
    if !known || object.keys().any(|key| !ALLOWED.contains(&key.as_str())) {
        return None;
    }
    let replies_to = non_empty(object, "replies_to").ok()?;
    let conversation = non_empty(object, "conversation").ok()??;
    let author = non_empty(object, "author").ok()??;
    let parts = match object.get("parts") {
        None | Some(Json::Null) => Vec::new(),
        Some(Json::Array(parts)) => parts.clone(),
        _ => return None,
    };
    let parts = if parts.is_empty() {
        let text = match object.get("text") {
            None => "",
            Some(Json::String(text)) => text,
            _ => return None,
        };
        vec![dict([("type", Py::str("text")), ("text", Py::str(text))])]
    } else {
        parts.iter().map(part).collect::<Option<Vec<_>>>()?
    };
    // Work with no words is refused at admission; Python's words for it are its own.
    if !wordless
        && action != RECORD_ONLY
        && parts.iter().all(|part| {
            part.get("text")
                .and_then(Py::as_str)
                .is_none_or(|t| t.trim().is_empty())
        })
    {
        return None;
    }
    let present = |key: &str| object.get(key).is_some_and(|v| !v.is_null());
    let dispatched = match object.get("dispatch") {
        None | Some(Json::Null) => &[][..],
        Some(Json::Array(specs)) => specs.as_slice(),
        _ => return None,
    };
    let (specs, action) = match action {
        ACTION => {
            if present("ask_mentis") || present("governed") || dispatched.is_empty() {
                return None;
            }
            let specs = dispatched.iter().map(spec).collect::<Option<Vec<_>>>()?;
            (specs, Action::AskParticipant)
        }
        RECORD_ONLY => {
            // Permissions on a post that asks nobody are refused in Python's words.
            if present("ask_mentis") {
                return None;
            }
            let mut ignored = Vec::new();
            if !dispatched.is_empty() {
                ignored.push("dispatch");
            }
            if present("governed") {
                ignored.push("governed");
            }
            (Vec::new(), Action::RecordOnly(ignored))
        }
        // Specs beside an unaddressed request are Python's.
        _ => {
            if !dispatched.is_empty() {
                return None;
            }
            let asked = Intake {
                permissions: said(object.get("ask_mentis"))?,
                governed: texts(object.get("governed"))?,
            };
            (Vec::new(), Action::AskMentis(asked))
        }
    };
    let op = match object.get("op") {
        None | Some(Json::Null) => None,
        Some(Json::String(op)) if !op.trim().is_empty() && op.chars().count() <= 200 => {
            Some(op.clone())
        }
        _ => return None,
    };
    // An object reference on a post that asks for work is native too: its run is given the object
    // by native dispatch (`objectref::prepare`, `objectref.for_request`).
    let mut keyed = Map::new();
    keyed.insert("route".into(), Json::String("turn".into()));
    keyed.insert("conversation".into(), Json::String(conversation.clone()));
    for key in [
        "parts",
        "text",
        "replies_to",
        "addressed_to",
        "action",
        "dispatch",
        "chose",
        "topics",
        "because",
        "requires",
        "ask_mentis",
        "governed",
    ] {
        keyed.insert(key.into(), object.get(key).cloned().unwrap_or(Json::Null));
    }
    Some(Asked {
        addressed_to: strings(object.get("addressed_to"))?
            .into_iter()
            .map(Py::Str)
            .collect(),
        replies_to,
        topics: strings(object.get("topics"))?,
        because: optional_text(object, "because").ok()?,
        conversation,
        author,
        parts,
        text: object.get("text").and_then(Json::as_str).map(str::to_owned),
        specs,
        action,
        chose: said(object.get("chose"))?,
        op,
        request: json_py(&Json::Object(keyed))?,
        exact: None,
    })
}

/// The server-built Send back adapter is the one posting caller allowed to supply dispatch
/// `work`: Python keys the post over those exact words, while public post bodies remain unable
/// to override dispatch words.
pub(crate) fn asked_with_dispatch_work(body: &Json) -> Option<Asked> {
    let mut accepted = body.clone();
    let dispatch = accepted.get_mut("dispatch")?.as_array_mut()?;
    for spec in dispatch {
        let object = spec.as_object_mut()?;
        object.remove("work")?.as_str()?;
    }
    let mut asked = asked(&accepted)?;
    let object = body.as_object()?;
    let mut keyed = Map::new();
    keyed.insert("route".into(), Json::String("turn".into()));
    keyed.insert(
        "conversation".into(),
        Json::String(asked.conversation.clone()),
    );
    for key in [
        "parts",
        "text",
        "replies_to",
        "addressed_to",
        "action",
        "dispatch",
        "chose",
        "topics",
        "because",
        "requires",
        "ask_mentis",
        "governed",
    ] {
        keyed.insert(key.into(), object.get(key).cloned().unwrap_or(Json::Null));
    }
    asked.request = json_py(&Json::Object(keyed))?;
    Some(asked)
}

/// The server-built managed request adapter. Public post bodies still cannot carry managed
/// context; this preserves Python posting's operation-key identity after the managed door has
/// prepared and admitted that exact selector.
pub(crate) fn asked_managed(body: &Json) -> Option<Asked> {
    let object = body.as_object()?;
    let context = object.get("magnet_context")?.clone();
    let mut accepted = body.clone();
    let accepted_object = accepted.as_object_mut()?;
    accepted_object.remove("magnet_context");
    if let Some(Json::Array(parts)) = accepted_object.get_mut("parts") {
        for part in parts {
            let part = part.as_object_mut()?;
            if part.get("type").and_then(Json::as_str) == Some("turn") && !part.contains_key("text")
            {
                part.insert("text".into(), Json::String(String::new()));
            }
        }
    }
    let mut asked = asked_shape(&accepted, true)?;
    for part in &mut asked.parts {
        if part.get("type").and_then(Py::as_str) == Some("turn")
            && part.get("text").and_then(Py::as_str) == Some("")
            && let Py::Dict(members) = part
        {
            members.retain(|(key, _)| key != "text");
        }
    }
    let mut keyed = match &asked.request {
        Py::Dict(items) => items
            .iter()
            .map(|(key, value)| (key.clone(), serde_json::from_str(&value.dumps()).ok()))
            .map(|(key, value)| Some((key, value?)))
            .collect::<Option<Map<String, Json>>>()?,
        _ => return None,
    };
    keyed.insert("parts".into(), object.get("parts")?.clone());
    keyed.insert("magnet_context".into(), context);
    keyed.insert("magnet_context_present".into(), Json::Bool(true));
    asked.request = json_py(&Json::Object(keyed))?;
    Some(asked)
}

// -- the record ----------------------------------------------------------------------------------

fn found(rec: &mut Rec<'_, '_>, sql: &'static str, params: &[Param<'_>]) -> R<bool> {
    let mut any = false;
    rec.tx.query(sql, params, &mut |_| {
        any = true;
        Ok(Flow::Stop)
    })?;
    Ok(any)
}

fn stands(rec: &mut Rec<'_, '_>, id: &str) -> R<bool> {
    Ok(standings(rec, &[id.to_owned()])?
        .get(id)
        .is_some_and(|s| s.0))
}

/// Whether a Magnet claims this Conversation, so a request in it is a managed one.
pub(crate) fn claimed_by_a_magnet(rec: &mut Rec<'_, '_>, conversation: &str) -> R<bool> {
    Ok(magnet_of(rec, conversation)?.is_some())
}

/// The Magnet whose durable claim makes this Conversation managed.
pub(crate) fn claimed_magnet(rec: &mut Rec<'_, '_>, conversation: &str) -> R<Option<String>> {
    magnet_of(rec, conversation)
}

/// Why a post is forwarded when it is a Magnet Conversation's managed request.
pub const MANAGED_REQUEST: &str = "a managed request in a Magnet's Conversation";

/// `message_context.DOOR_REFUSAL`: what a door that cannot send a managed request answers, in
/// words a person can act on. It names no route; the machine `code` is what clients recognise.
pub fn managed_door_refusal_body() -> Py {
    dict([
        (
            "error",
            Py::str(
                "Nothing was recorded: this Conversation belongs to a Magnet, and this way of posting cannot send a request on its behalf. Send it from the Conversation's own message box in Quiet; your words are kept.",
            ),
        ),
        ("code", Py::str("managed-request-door")),
        ("refused", Py::Bool(true)),
    ])
}

/// `message_context.post_refusal`, in a Conversation a Magnet claims: whether this post is the
/// Conversation's managed request, or an anchor refusal if an anchored comment fails
/// `anchors.check_parts`. Work asked of anybody is a managed request; so is a record-only post that
/// carries a dispatch, and the owner's own plain post. A post by anybody but the owner may be
/// recorded, and so may the owner's anchored comment (checked here by `anchors.check_parts`) or
/// answer to a question already asked (`chose`, which `posting.chosen` then checks). (The intent
/// keys `gate` reads and `magnet_context` are not in a body this module owns.)
///
/// A managed request is FORWARDED, never refused here: the request door (`commands.agent_request`,
/// reached from `POST /fluid/api/posts` by `commands.post_command`) is its one implementation --
/// the owner-only author, the confirmed Brain, replay, the frozen context and the Work it creates.
/// Its refusal, where a door cannot reach it, is `message_context.DOOR_REFUSAL`, in plain words.
fn managed_door_refusal(rec: &mut Rec<'_, '_>, asked: &Asked) -> R<Option<Decision>> {
    let door = || Decision::Forward(MANAGED_REQUEST);
    let ignored = match &asked.action {
        Action::RecordOnly(ignored) => ignored,
        _ => return Ok(Some(door())),
    };
    if ignored.contains(&"dispatch") {
        return Ok(Some(door()));
    }
    if crate::turns::owner(rec)?.as_deref() != Some(asked.author.as_str()) {
        return Ok(None);
    }
    let answers = asked.replies_to.is_some() && !ignored.contains(&"governed");
    if answers
        && asked
            .parts
            .iter()
            .any(|p| p.get("type").and_then(Py::as_str) == Some("anchor"))
    {
        if let Some(body) = crate::anchors::check_parts(
            rec,
            &asked.conversation,
            &asked.parts,
            asked.replies_to.as_deref(),
        )? {
            return Ok(Some(refusal(body)));
        }
        return Ok(None);
    }
    let chooses = asked
        .chose
        .as_ref()
        .and_then(|chose| chose.get("expectation"))
        .is_some_and(|e| matches!(e, Py::Str(_)));
    Ok((!(answers && chooses)).then(door))
}

/// The one Magnet this Conversation is claimed by, `Ok(None)` for none.
fn magnet_of(rec: &mut Rec<'_, '_>, conversation: &str) -> R<Option<String>> {
    let mut magnets = BTreeSet::new();
    let mut odd = false;
    for sql in [CLAIMED, ROUTED] {
        rec.tx
            .query(sql, &[Param::Text(conversation)], &mut |row| {
                match text_col(row, 0)? {
                    Some(magnet) if !magnet.is_empty() => {
                        magnets.insert(magnet);
                    }
                    _ => odd = true,
                }
                Ok(Flow::Continue)
            })?;
    }
    if odd || magnets.len() > 1 {
        return fwd("Magnet claims Python words");
    }
    Ok(magnets.into_iter().next())
}

/// `intake_carrier()`: the one standing designation whose Persona stands, as (participant, persona).
fn intake_carrier(rec: &mut Rec<'_, '_>) -> R<Option<(String, String)>> {
    let mut links = Vec::new();
    rec.tx.query(INTAKE_LINKS, &[], &mut |row| {
        links.push((
            text_col(row, 0)?.unwrap_or_default(),
            text_col(row, 1)?.unwrap_or_default(),
            text_col(row, 2)?.unwrap_or_default(),
        ));
        Ok(Flow::Continue)
    })?;
    let ids: Vec<String> = links.iter().map(|link| link.0.clone()).collect();
    let standing = standings(rec, &ids)?;
    links.retain(|link| standing.get(&link.0).is_some_and(|s| s.0));
    let [(_, participant, persona)] = links.as_slice() else {
        return Ok(None);
    };
    if !stands(rec, persona)? {
        return Ok(None);
    }
    Ok(Some((participant.clone(), persona.clone())))
}

/// `designated_persona`: the Persona a Participant wears when addressed and nobody chooses one, or
/// why none resolves, as the request records it.
fn designated_persona(rec: &mut Rec<'_, '_>, participant: &str) -> R<Vec<(&'static str, Py)>> {
    let links = links_from(rec, participant, DESIGNATED_AS)?;
    let ids: Vec<String> = links.iter().map(|(id, _)| id.clone()).collect();
    let standing = standings(rec, &ids)?;
    let standing: Vec<&(String, String)> = links
        .iter()
        .filter(|(id, _)| standing.get(id).is_some_and(|s| s.0))
        .collect();
    let unresolved = |why: &str| {
        vec![
            ("persona", Py::None),
            ("persona_from", Py::str("unresolved")),
            ("persona_why", Py::str(why)),
        ]
    };
    let resolved = |persona: &str, source: &str| {
        vec![
            ("persona", Py::str(persona)),
            ("persona_from", Py::str(source)),
        ]
    };
    match standing.as_slice() {
        [_, _, ..] => Ok(unresolved(
            "several designations stand at once; which one applies is a decision only a person can make",
        )),
        [(_, persona)] => {
            if stands(rec, persona)? {
                Ok(resolved(persona, "designation"))
            } else {
                Ok(unresolved(
                    "the designated Persona is not established, or has been superseded, so the designation cannot be honoured as it was made",
                ))
            }
        }
        [] => match intake_carrier(rec)? {
            Some((carrier, persona)) if carrier == participant => Ok(resolved(&persona, "intake")),
            _ => Ok(unresolved("no Persona is designated for this Participant")),
        },
    }
}

/// `addressed_persona`: absent is the designation (the owner's addressing only), `none` is none.
fn addressed_persona(
    rec: &mut Rec<'_, '_>,
    spec: &Spec,
    by_owner: bool,
) -> R<Vec<(&'static str, Py)>> {
    match spec.persona.as_deref() {
        Some(NO_PERSONA) => Ok(vec![
            ("persona", Py::None),
            ("persona_from", Py::str("none-chosen")),
        ]),
        Some(persona) => Ok(vec![
            ("persona", Py::str(persona)),
            ("persona_from", Py::str("chosen")),
        ]),
        None if !by_owner => Ok(Vec::new()),
        None => designated_persona(rec, &spec.participant),
    }
}

/// What `resolve_runtime` binds new work to.
struct Binding {
    runtime: Option<String>,
    source: &'static str,
    declaration: Option<String>,
    /// The request whose runtime this one keeps.
    continues: Option<String>,
}

// -- what a declared default is judged by ----------------------------------------------------------

/// The delivery the newest live placement of `entry` at any of `at` declares.
fn delivery_at(rec: &mut Rec<'_, '_>, entry: &str, at: &[String]) -> R<(bool, Option<String>)> {
    let mut rows = Vec::new();
    let mut odd = false;
    rec.tx
        .query(PLACEMENTS, &[Param::Text(entry)], &mut |row| {
            let at = match row.value(3)? {
                mentis_record::Value::Real(at) => at,
                mentis_record::Value::Integer(at) => at as f64,
                _ => 0.0,
            };
            match text_col(row, 2)?.and_then(|body| pyjson::loads(&body)) {
                Some(body) => rows.push((
                    text_col(row, 0)?.unwrap_or_default(),
                    text_col(row, 1)?.unwrap_or_default(),
                    body,
                    at,
                )),
                None => odd = true,
            }
            Ok(Flow::Continue)
        })?;
    if odd {
        return fwd("a placement body this can't read");
    }
    let ids: Vec<String> = rows.iter().map(|row| row.0.clone()).collect();
    let standing = standings(rec, &ids)?;
    rows.retain(|row| !standing.get(&row.0).is_some_and(|s| s.1));
    let placed = !rows.is_empty();
    let newest = rows
        .into_iter()
        .enumerate()
        .filter(|(_, row)| at.contains(&row.1))
        .max_by(|(i, left), (j, right)| left.3.total_cmp(&right.3).then(i.cmp(j)));
    let delivery = newest.and_then(|(_, row)| {
        row.2.get("delivery").map(|level| {
            level
                .as_str()
                .filter(|l| !l.is_empty())
                .unwrap_or("full")
                .to_owned()
        })
    });
    Ok((placed, delivery))
}

/// This Kind's fields whose current `form` declares one of `input`.
pub(crate) fn fields_with_input(rec: &mut Rec<'_, '_>, kind: &str, input: &str) -> R<Vec<String>> {
    let Some((_, body)) = definition(rec, kind)? else {
        return Ok(Vec::new());
    };
    Ok(match body.get("form") {
        Some(Py::Dict(fields)) => fields
            .iter()
            .filter(|(_, declared)| declared.get("input").and_then(Py::as_str) == Some(input))
            .map(|(name, _)| name.clone())
            .collect(),
        _ => Vec::new(),
    })
}

/// `requirements_of(delivered_in_full(governing_ids(...)))`: what the governing material this work
/// is given in full requires of a runtime, with what its activities' Disciplines require.
pub(crate) fn material_requirements(
    rec: &mut Rec<'_, '_>,
    conversation: &str,
    persona: Option<&str>,
    named: &[String],
) -> R<Vec<String>> {
    let governing = admission::governing_components(rec, conversation, persona, named)?;
    let carried = match persona {
        Some(persona) => admission::placed_at(rec, persona)?,
        None => Vec::new(),
    };
    let mut brain = Vec::new();
    rec.tx.query(WHOLE_BRAIN, &[], &mut |row| {
        brain.push(text_col(row, 0)?.unwrap_or_default());
        Ok(Flow::Continue)
    })?;
    let mut held = Vec::new();
    for item in governing {
        // Only material that directs work: the Persona itself, and anything placed on it that
        // doesn't, are what the work is done as or with, never what governs it.
        if !item.governs || Some(item.id.as_str()) == persona {
            continue;
        }
        if !carried.contains(&item.id) && !named.contains(&item.id) {
            let here = vec![conversation.to_owned()];
            let (placed, local) = delivery_at(rec, &item.id, &here)?;
            let (_, everywhere) = delivery_at(rec, &item.id, &brain)?;
            let levels: Vec<String> = [local, everywhere].into_iter().flatten().collect();
            if placed && !levels.is_empty() && !levels.iter().any(|level| level == "full") {
                continue;
            }
        }
        held.push((item.id, item.kind, item.body));
    }
    let mut activities = Vec::new();
    for (_, kind, body) in &held {
        for field in fields_with_input(rec, kind, "activities")? {
            let Some(Py::List(rows)) = body.get(&field) else {
                continue;
            };
            for row in rows {
                if !row.get("key").is_some_and(Py::truthy) {
                    continue;
                }
                let Some(Py::List(disciplines)) = row.get("disciplines") else {
                    continue;
                };
                for discipline in disciplines.iter().filter_map(Py::as_str) {
                    let current = crate::change_workflow::current_entry(rec, discipline)?;
                    if !held.iter().any(|item| item.0 == current)
                        && !activities.contains(&current)
                        && stands(rec, &current)?
                    {
                        activities.push(current);
                    }
                }
            }
        }
    }
    for id in activities {
        if let Some(entry) = rec.entry(&id)? {
            held.push((id, entry.def_name.unwrap_or_default(), entry.body));
        }
    }
    let mut out = Vec::new();
    for (_, kind, body) in &held {
        for field in fields_with_input(rec, kind, "capabilities")? {
            let Some(Py::List(capabilities)) = body.get(&field) else {
                continue;
            };
            for capability in capabilities.iter().filter_map(Py::as_str) {
                if !out.iter().any(|held| held == capability) {
                    out.push(capability.to_owned());
                }
            }
        }
    }
    Ok(out)
}

enum Judged {
    Binds,
    Declines,
    Unasked,
}

/// `runtime_judge`: whether a declared default could take this work now. A judgement that cannot
/// be made (no catalogue answered) is not a refusal: the default stands.
#[allow(clippy::too_many_arguments, reason = "what `runtime_judge` is given")]
fn judge(
    rec: &mut Rec<'_, '_>,
    world: &World<'_>,
    conversation: &str,
    persona: Option<&str>,
    governed: &[String],
    runtime: &str,
    asked_model: Option<&str>,
    routed: Option<&Py>,
    requires: &[String],
) -> R<Judged> {
    let Some(offers) = world.offers else {
        return Ok(Judged::Unasked);
    };
    if offers.iter().all(|offer| offer.backends_error.is_some()) {
        return Ok(Judged::Binds);
    }
    // The judge is given the tier the work needs (`tier=`); requirements that need none bind
    // nothing.
    let need = match routed {
        Some(routed) if routed.get("requirements").is_some() => {
            match routed.get("required_tier").and_then(Py::as_str) {
                Some(tier) => Some(admission::model_need(Some(&dict([
                    ("required_tier", Py::str(tier)),
                    (
                        "tier_sources",
                        routed.get("tier_sources").cloned().unwrap_or(Py::None),
                    ),
                ])))?),
                None => None,
            }
        }
        Some(routed) => Some(admission::model_need(Some(routed))?),
        None => None,
    };
    let mut reqs = material_requirements(rec, conversation, persona, governed)?;
    for r in requires {
        if !reqs.contains(r) {
            reqs.push(r.clone());
        }
    }
    let request = selection::Request {
        preferred_runtime: Some(runtime.to_owned()),
        requires: reqs,
        model: asked_model.map(str::to_owned),
        need,
        tier: routed
            .and_then(|routed| routed.get("required_tier"))
            .and_then(Py::as_str)
            .map(str::to_owned),
        standing: model::standing(&mut rec.tx)?,
        holds: quota::read(&mut rec.tx, world.now)?,
        auth_holds: auth::read(&mut rec.tx, world.now)?,
        ..selection::Request::default()
    };
    Ok(match selection::preference_binds(offers, &request) {
        Ok(true) => Judged::Binds,
        _ => Judged::Declines,
    })
}

/// `constraint_of`: what the request records about its runtime, model and effort.
fn constraints(binding: &Binding, spec: &Spec, author: &str, turn: &str) -> Option<Py> {
    if binding.runtime.is_none()
        && spec.model.is_none()
        && spec.effort.is_none()
        && spec.node.is_none()
    {
        return None;
    }
    let mut sources = Vec::new();
    if binding.runtime.is_some() {
        sources.push(("runtime".to_owned(), Py::str(binding.source)));
    }
    if spec.model.is_some() {
        sources.push(("model".to_owned(), Py::str("named")));
    }
    if spec.effort.is_some() {
        sources.push(("effort".to_owned(), Py::str("named")));
    }
    if spec.node.is_some() {
        sources.push(("node".to_owned(), Py::str("named")));
    }
    let bases: Vec<(String, Py)> = sources
        .iter()
        .filter(|(_, source)| source.as_str() == Some("named"))
        .map(|(field, _)| (field.clone(), Py::str(turn)))
        .collect();
    let text = |value: &Option<String>| value.clone().map_or(Py::None, Py::Str);
    let mut out = dict([
        ("runtime", text(&binding.runtime)),
        ("model", text(&spec.model)),
        ("effort", text(&spec.effort)),
        (
            "requires",
            Py::List(spec.requires.iter().map(Py::str).collect()),
        ),
        ("supplied_by", Py::str(author)),
        ("basis", Py::str(turn)),
        ("source", Py::str(binding.source)),
        ("field_sources", Py::Dict(sources)),
        ("constraint_bases", Py::Dict(bases)),
    ]);
    if let Some(declaration) = &binding.declaration {
        out.set("declaration", Py::str(declaration));
    }
    if let Some(continues) = &binding.continues {
        out.set("continues", Py::str(continues));
    }
    if let Some(node) = &spec.node {
        out.set("node", Py::str(node));
    }
    Some(out)
}

// -- the writes ----------------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
fn act(
    rec: &mut Rec<'_, '_>,
    world: &mut World<'_>,
    asked: &Asked,
    turn: &str,
    what: &str,
    because: Option<String>,
    caused_by: Option<&str>,
    about: Vec<Py>,
    detail: Py,
) -> R<String> {
    let id = (world.new_id)("opr");
    rec.tx.append_act(&ActRecord {
        id: id.clone(),
        at: world.now,
        actor: asked.author.clone(),
        act: what.into(),
        conversation: Some(asked.conversation.clone()),
        turn: Some(turn.into()),
        because,
        caused_by: caused_by.map(str::to_owned),
        about: Some(Py::List(about)),
        detail: Some(detail),
        ..ActRecord::default()
    })?;
    Ok(id)
}

#[allow(clippy::too_many_arguments, reason = "the link's own columns")]
pub(crate) fn link(
    rec: &mut Rec<'_, '_>,
    world: &mut World<'_>,
    from: &str,
    to: &str,
    relation: &str,
    reason: &str,
    author: &str,
    written_by: Option<&str>,
) -> R<()> {
    let Some(version) = rec.relation_version(relation)? else {
        return fwd("a relation the record doesn't define");
    };
    rec.tx.append_entry(&EntryRecord {
        id: (world.new_id)("ent"),
        family: "entry".into(),
        def_name: Some(relation.into()),
        def_version: Some(version),
        body: dict([("reason", Py::str(reason))]),
        attributed_to: author.into(),
        written_by: written_by.map(str::to_owned),
        recorded_at: world.now,
        origin: None,
        link_from: Some(from.into()),
        link_to: Some(to.into()),
        link_relation: Some(relation.into()),
        link_relation_version: Some(version),
    })?;
    Ok(())
}

/// `cv.conversation_name`: the current version's name.
pub(crate) fn home_name(rec: &mut Rec<'_, '_>, conversation: &str) -> R<String> {
    Ok(rec
        .presented_body(conversation)?
        .and_then(|body| body.get("name").and_then(Py::as_str).map(str::to_owned))
        .unwrap_or_default())
}

/// `cv.turn_number`: a Turn's place among `conversation`'s, in `(recorded_at, seq)` order.
pub(crate) fn number_in(rec: &mut Rec<'_, '_>, conversation: &str, turn: &str) -> R<Option<i64>> {
    // the same members in the same order as `NUMBER` ranks, read once for many readings
    if let Some(places) = rec.shared_places_of(conversation)? {
        return Ok(places.number(turn));
    }
    let mut number = None;
    rec.tx.query(
        NUMBER,
        &[Param::Text(conversation), Param::Text(turn)],
        &mut |row| {
            number = row.value(0)?.integer();
            Ok(Flow::Stop)
        },
    )?;
    Ok(number)
}

fn replay(rec: &mut Rec<'_, '_>, asked: &Asked, digest: &str) -> R<Option<Result<Py, Py>>> {
    let Some(op) = asked.op.as_deref() else {
        return Ok(None);
    };
    let mut prior = None;
    let mut odd = false;
    rec.tx.query(
        PRIOR_KEY,
        &[Param::Text(&asked.author), Param::Text(op)],
        &mut |row| {
            match prior_key_row(row)? {
                Some(row) => prior = Some((row.id, row.detail)),
                None => odd = true,
            }
            Ok(Flow::Stop)
        },
    )?;
    if odd {
        return fwd("an operation key's record this can't read");
    }
    let Some((first, detail)) = prior else {
        return Ok(None);
    };
    if detail.get("digest").and_then(Py::as_str) != Some(digest) {
        return Ok(Some(Err(dict([
            (
                "error",
                Py::str(
                    "this operation key was already used for a different request; nothing was written. A new occurrence uses a new key",
                ),
            ),
            ("op", Py::str(op)),
            ("first", Py::str(first)),
            ("refused", Py::Bool(true)),
        ]))));
    }
    let Some(mut result @ Py::Dict(_)) = detail.get("result").cloned() else {
        return fwd("an operation key without its result");
    };
    result.set("replayed", Py::Bool(true));
    Ok(Some(Ok(result)))
}

/// What one spec's work continues and requires, judged before anything is written.
struct Planned {
    plan: Plan,
    follow_up: Option<Py>,
    consent: Option<Py>,
    execution_mode: Option<Py>,
    repository: Option<Py>,
    requirements: Option<Py>,
    warnings: Vec<String>,
}

impl Planned {
    /// The plan as the post's answer says it, with the permissions said.
    fn answered(&self) -> Py {
        let mut out = self.plan.py();
        if let Some(repo) = &self.repository {
            out.set("repository", repo.clone());
        }
        if let Some(follow_up) = &self.follow_up {
            out.set("follow_up", follow_up.clone());
        }
        if let Some(consent) = &self.consent {
            out.set("consent", consent.clone());
        }
        if let Some(execution_mode) = &self.execution_mode {
            out.set("execution_mode", execution_mode.clone());
        }
        out
    }
}

/// The directory a spec's `repository` declares, as `post` records it: this platform's
/// `os.path.isabs` and `os.path.normpath` of the named path, stripped as `str.strip` strips.
/// A Mark IV `base` is recorded as said. `Err` is the refusal's words.
fn repository(raw: &Py) -> Result<Py, &'static str> {
    const NAMES_ITS_DIRECTORY: &str =
        "a repository request names its directory: {\"repository\": {\"path\": \"<directory>\"}}";
    let (path, base) = match raw {
        Py::Dict(_) => (
            raw.get("path").and_then(Py::as_str),
            raw.get("base").and_then(Py::as_str),
        ),
        Py::Str(path) => (Some(path.as_str()), None),
        _ => return Err(NAMES_ITS_DIRECTORY),
    };
    fn said(text: Option<&str>) -> Option<&str> {
        text.map(strip).filter(|text| !text.is_empty())
    }
    if let Some(path) = said(path) {
        if !pypath::isabs(path) {
            return Err(
                "a repository is an absolute directory: {\"repository\": {\"path\": \"<directory>\"}}",
            );
        }
        Ok(dict([("path", Py::str(pypath::declared_normpath(path)))]))
    } else if let Some(base) = said(base) {
        Ok(dict([("base", Py::str(base))]))
    } else {
        Err(NAMES_ITS_DIRECTORY)
    }
}

/// What `post` refuses of one spec's `governed` before anything is written: references the
/// record doesn't hold. Anything but standing-or-not directive material is Python's to word.
fn governed_refusal(rec: &mut Rec<'_, '_>, named: &[String]) -> R<Option<Py>> {
    let named: Vec<&String> = named.iter().filter(|id| !id.is_empty()).collect();
    let mut unheld = Vec::new();
    for id in &named {
        if rec.entry(id)?.is_none() {
            unheld.push(Py::str(id.as_str()));
        }
    }
    if !unheld.is_empty() {
        let words = format!(
            "{} name nothing this record holds, so they could not govern the work",
            py_repr(&Py::List(unheld.clone()))?
        );
        return Ok(Some(dict([
            ("error", Py::str(words)),
            ("governed", Py::List(unheld)),
        ])));
    }
    for id in named {
        let kind = rec.entry(id)?.and_then(|e| e.def_name).unwrap_or_default();
        let directs = definition(rec, &kind)?
            .is_some_and(|(_, body)| body.get("knowing").and_then(Py::as_str) == Some("how"));
        if !directs || rec.presented(id)?.is_none_or(|now| now.deleted) {
            return fwd("governed material Python judges");
        }
    }
    Ok(None)
}

#[allow(clippy::large_enum_variant)]
enum PlannedResult {
    Ok(Planned),
    Refused(Py),
    NeedsOffers,
}

/// `continuation`, the permissions said and `spec_requirements` of one spec, in Python's order;
/// `Err` is its refusal body.
fn planned(
    rec: &mut Rec<'_, '_>,
    world: &World<'_>,
    asked: &Asked,
    spec: &Spec,
    by_owner: bool,
) -> R<PlannedResult> {
    let refused = |p: Py| Ok(PlannedResult::Refused(p));
    let replying_to = asked.replies_to.as_deref();
    if let Some(reach_raw) = &spec.reach {
        match reach_raw {
            Py::Str(r) if r == "work" || r == "conversation" => {}
            _ => {
                let quoted = py_repr(reach_raw)?;
                return refused(dict([(
                    "error",
                    Py::str(format!("reach is 'work' or 'conversation', not {quoted}")),
                )]));
            }
        }
    }
    if let Some(tier_raw) = &spec.advisory_tier {
        const TIERS: [&str; 3] = ["economy", "coding", "frontier"];
        match tier_raw {
            Py::Str(tier) if TIERS.contains(&tier.as_str()) => {}
            _ => {
                let quoted = py_repr(tier_raw)?;
                return refused(dict([(
                    "error",
                    Py::str(format!(
                        "advisory_tier is one of ['economy', 'coding', 'frontier'], not {quoted}"
                    )),
                )]));
            }
        }
    }
    if let Some(auth_raw) = &spec.authority_sensitive
        && !matches!(auth_raw, Py::Bool(_))
    {
        return refused(dict([(
            "error",
            Py::str("authority_sensitive is true or false"),
        )]));
    }
    if let Some(named) = &spec.governed
        && let Some(refusal) = governed_refusal(rec, named)?
    {
        return refused(refusal);
    }
    let plan = match reply::plan(
        rec,
        &spec.participant,
        Said {
            coordinate: spec.coordinate,
            authority: spec.authority.as_deref(),
            permissions: spec.consent.is_some() || spec.follow_up.is_some(),
        },
        &asked.author,
        replying_to,
    )? {
        Ok(plan) => plan,
        Err(refusal) => return refused(refusal),
    };
    let planned_repo = match &spec.repository {
        Some(raw) => match repository(raw) {
            Ok(repository) => Some(repository),
            Err(words) => return refused(dict([("error", Py::str(words))])),
        },
        None => None,
    };
    let follow_up = match spec.follow_up.as_ref().map(follow_up_value) {
        Some(Err(words)) => return refused(dict([("error", Py::str(words))])),
        Some(Ok(value)) => Some(value),
        None => None,
    };
    let consent = match &spec.consent {
        Some(raw) => match mentis_ops::consent::stated(raw) {
            Ok(Some(consent)) => Some(consent),
            _ => return fwd("a consent Python words or judges"),
        },
        None => None,
    };
    // (A continuation that says what the work may do reaches the runs still carrying it: a run
    // that watches its compiled rules reads the consent after any commit, and a question waiting
    // for the owner decides again when `consent_changed` moves, below.)
    let planned_mode = if spec.execution_mode.is_some() || spec.execution_mode_ack.is_some() {
        if let Some(mode_raw) = &spec.execution_mode {
            const MODES: [&str; 3] = ["sandboxed", "unrestricted-host", "container"];
            let mode = match mode_raw {
                Py::Str(m) if MODES.contains(&m.as_str()) => m.as_str(),
                _ => {
                    let quoted = py_repr(mode_raw)?;
                    return refused(dict([
                        (
                            "error",
                            Py::str(format!(
                                "execution_mode is one of sandboxed, unrestricted-host, container, not {quoted}"
                            )),
                        ),
                        ("kind", Py::str("ExecutionModeUnsupported")),
                        ("why", Py::str("unknown execution mode")),
                    ]));
                }
            };
            if !by_owner && mode != "sandboxed" {
                return refused(dict([
                    (
                        "error",
                        Py::str(format!(
                            "only the owner may choose execution mode {mode}; a request an agent records may state only sandboxed"
                        )),
                    ),
                    ("kind", Py::str("ExecutionModeNotPermitted")),
                    ("why", Py::str("an agent cannot widen its own execution")),
                ]));
            }
            if mode == "unrestricted-host" {
                let ack = spec.execution_mode_ack.as_ref().and_then(Py::as_str);
                if ack != Some("unrestricted-host/v1") {
                    return refused(dict([
                        (
                            "error",
                            Py::str(
                                "unrestricted host execution needs the owner's acknowledgement of the current notice (unrestricted-host/v1)",
                            ),
                        ),
                        ("kind", Py::str("ExecutionModeNotAcknowledged")),
                        (
                            "why",
                            Py::str("execution_mode_ack must be 'unrestricted-host/v1'"),
                        ),
                    ]));
                }
            }
            if mode == "container" {
                return refused(dict([
                    (
                        "error",
                        Py::str("execution mode container is not available"),
                    ),
                    ("kind", Py::str("ExecutionModeUnsupported")),
                    ("why", Py::str("MARS cannot assign a container yet")),
                ]));
            }
            if let Some(named_rt) = &spec.runtime {
                let Some(offers) = world.offers else {
                    return Ok(PlannedResult::NeedsOffers);
                };
                let backend = offers.iter().flat_map(|offer| &offer.backends).find(|b| {
                    b.get("id").and_then(serde_json::Value::as_str) == Some(named_rt.as_str())
                });
                let contract = backend.and_then(|b| b.get("contract"));
                let execution_modes = contract.and_then(|c| c.get("execution_modes"));
                let fact = execution_modes
                    .and_then(|em| em.get("modes"))
                    .and_then(|m| m.get(mode));
                let state = fact
                    .and_then(|f| f.get("state"))
                    .and_then(serde_json::Value::as_str);
                if !matches!(state, Some("supported" | "temporarily-unavailable")) {
                    let why = fact
                        .and_then(|f| f.get("why"))
                        .and_then(serde_json::Value::as_str)
                        .or(state)
                        .unwrap_or_else(|| {
                            if contract.is_some() {
                                "MARS did not report this runtime's execution modes"
                            } else {
                                "the runtime's capability contract could not be read"
                            }
                        });
                    let verified_note = if state == Some("unverified") {
                        " (not verified)"
                    } else {
                        ""
                    };
                    let mut err_dict = dict([
                        (
                            "error",
                            Py::str(format!(
                                "runtime {named_rt} does not support execution mode {mode}{verified_note}: {why}"
                            )),
                        ),
                        ("kind", Py::str("ExecutionModeUnsupported")),
                        ("why", Py::str(why)),
                    ]);
                    const STATES: [&str; 4] = [
                        "supported",
                        "unsupported",
                        "temporarily-unavailable",
                        "unverified",
                    ];
                    if let Some(st) = state.filter(|st| STATES.contains(st)) {
                        err_dict.set("state", Py::str(st));
                    }
                    return refused(err_dict);
                }
            }
            Some(dict([
                ("mode", Py::str(mode)),
                (
                    "ack",
                    if mode == "unrestricted-host" {
                        spec.execution_mode_ack.as_ref().map_or(Py::None, Py::clone)
                    } else {
                        Py::None
                    },
                ),
                ("selected_by", Py::str(&asked.author)),
            ]))
        } else {
            None
        }
    } else {
        None
    };
    let mut continues: Vec<String> = plan.continues.iter().cloned().collect();
    if let Some(to) = replying_to {
        continues.extend(reply::continued_request(rec, to, &spec.participant)?);
    }
    let references: Vec<String> = replying_to.map(str::to_owned).into_iter().collect();
    let asked_req = crate::requirements::Asked {
        solution: spec.solution.as_ref(),
        reasoning: spec.reasoning.as_ref(),
        relation: spec.relation.as_ref(),
        relation_ref: spec.relation_ref.as_ref(),
        exploratory: spec.exploratory.as_ref(),
        done_when: spec.done_when.as_ref(),
        scope: spec.scope.as_ref(),
    };
    let work = crate::work_routing::Work {
        difficulty: spec.difficulty.as_deref(),
        requires: &spec.requires,
        parent: None,
        participant: Some(&spec.participant),
        activity: spec.activity.as_deref(),
        references: &references,
        continues: &continues,
        conversation: Some(&asked.conversation),
    };
    let required = match crate::work_routing::work_requirements(rec, &asked_req, &work)? {
        Ok(required) => required,
        Err(why) => return refused(dict([("error", Py::str(why))])),
    };
    Ok(PlannedResult::Ok(Planned {
        plan,
        follow_up,
        consent,
        execution_mode: planned_mode,
        repository: planned_repo,
        requirements: required.requirements,
        warnings: required.warnings,
    }))
}

fn owe(
    rec: &mut Rec<'_, '_>,
    world: &mut World<'_>,
    asked: &Asked,
    spec: &Spec,
    planned: &Planned,
    turn: &str,
    by_owner: bool,
) -> R<Result<String, ()>> {
    // What this job has written since it last read is read again.
    rec.forget();
    let worn = addressed_persona(rec, spec, by_owner)?;
    let persona = worn
        .iter()
        .find(|(key, _)| *key == "persona")
        .and_then(|(_, value)| value.as_str())
        .map(str::to_owned);
    let continued = match (&planned.plan.continues, asked.replies_to.as_deref()) {
        (Some(continues), _) => Some(continues.clone()),
        (None, Some(to)) => reply::continued_request(rec, to, &spec.participant)?,
        (None, None) => None,
    };
    // What the author named governs; saying nothing on a continuation carries the Workflow the
    // continued request was selected with.
    let carried = match (&spec.governed, &continued) {
        (None, Some(continued)) => reply::carried_governed(rec, continued)?,
        _ => Vec::new(),
    };
    // AND THE STEP IT WAS FOR (delivery correction R4): saying neither what governs nor which
    // activity carries the continued request's activity, when its Workflow is carried with it.
    let carried_activity = match (&spec.governed, &spec.activity, &continued) {
        (None, None, Some(continued)) => crate::delegate::activity_named(rec, continued)?
            .filter(|label| {
                label
                    .split_once('#')
                    .is_some_and(|(workflow, _)| carried.iter().any(|c| c == workflow.trim()))
            }),
        _ => None,
    };
    let governed: Vec<String> = match &spec.governed {
        Some(named) => named.iter().filter(|id| !id.is_empty()).cloned().collect(),
        None => carried.clone(),
    };
    let advisory_tier = spec.advisory_tier.as_ref().and_then(Py::as_str);
    let authority_sensitive = matches!(spec.authority_sensitive.as_ref(), Some(Py::Bool(true)));
    let routed = crate::work_routing::routing_inputs(
        rec,
        &crate::work_routing::Routing {
            difficulty: spec.difficulty.as_deref(),
            authority_sensitive,
            advisory_tier,
            advisory_by: Some(&asked.author),
            activity: spec.activity.as_deref().or(carried_activity.as_deref()),
            persona: persona.as_deref(),
            repository: planned.repository.as_ref(),
            requirements: planned.requirements.as_ref(),
            ..Default::default()
        },
    )?;
    let kept = match (&spec.runtime, &continued) {
        (None, Some(continued)) => admission::recorded_runtime(rec, continued)?,
        _ => None,
    };
    let binding = match (&spec.runtime, kept) {
        (Some(runtime), _) => Binding {
            runtime: Some(runtime.clone()),
            source: "named",
            declaration: None,
            continues: None,
        },
        (None, Some(runtime)) => Binding {
            runtime: Some(runtime),
            source: "continued",
            declaration: None,
            continues: continued.clone(),
        },
        (None, None) => match admission::runtime_default(rec, &spec.participant)? {
            Some(declared) => match declared.runtime {
                Some(runtime) => {
                    match judge(
                        rec,
                        world,
                        &asked.conversation,
                        persona.as_deref(),
                        &governed,
                        &runtime,
                        spec.model.as_deref(),
                        routed.as_ref(),
                        &spec.requires,
                    )? {
                        Judged::Binds => Binding {
                            runtime: Some(runtime),
                            source: "participant-default",
                            declaration: Some(declared.declaration),
                            continues: None,
                        },
                        Judged::Declines => Binding {
                            runtime: None,
                            source: "auto",
                            declaration: Some(declared.declaration),
                            continues: None,
                        },
                        Judged::Unasked => return Ok(Err(())),
                    }
                }
                None => Binding {
                    runtime: None,
                    source: "declared-auto",
                    declaration: Some(declared.declaration),
                    continues: None,
                },
            },
            None => Binding {
                runtime: None,
                source: "auto",
                declaration: None,
                continues: None,
            },
        },
    };
    let replied_to = match asked.replies_to.as_deref() {
        Some(to) => Some(to.to_owned()),
        None => links_from(rec, turn, REPLIES_TO)?
            .into_iter()
            .next()
            .map(|(_, to)| to),
    };
    let replied = match replied_to.as_deref() {
        Some(to) => reply::in_reply_to(rec, to)?,
        None => None,
    };
    let mut detail: Vec<(String, Py)> = worn
        .into_iter()
        .map(|(key, value)| (key.to_owned(), value))
        .collect();
    if let Some(repo) = &planned.repository {
        detail.push(("repository".into(), repo.clone()));
    }
    // "ask" said on a continuation is kept: it narrows what the continued work allowed.
    if let Some(follow_up) = &planned.follow_up
        && (follow_up.as_str() != Some("ask") || planned.plan.continues.is_some())
    {
        detail.push(("follow_up".into(), follow_up.clone()));
    }
    if let Some(consent) = &planned.consent {
        detail.push(("consent".into(), consent.clone()));
    }
    if let Some(execution_mode) = &planned.execution_mode {
        detail.push(("execution_mode".into(), execution_mode.clone()));
    }
    if let Some(constraints) = constraints(&binding, spec, &asked.author, turn) {
        detail.push(("constraints".into(), constraints));
    }
    if let Some(routed) = routed {
        detail.push(("routing".into(), routed));
    }
    if matches!(spec.reach.as_ref(), Some(Py::Str(r)) if r == "work") {
        detail.push(("reach".into(), Py::str("work")));
    }
    if spec.governed.is_some() || !carried.is_empty() {
        detail.push((
            "governed".into(),
            Py::List(governed.iter().map(Py::str).collect()),
        ));
    }
    if let Some(continued) = continued.as_ref().filter(|_| !carried.is_empty()) {
        detail.push(("governed_from".into(), Py::str("continued")));
        detail.push(("governed_continues".into(), Py::str(continued)));
    }
    // THE REQUEST IT CONTINUES, where its cause does not already say so (delivery correction
    // R4): the lineage follows it, so what the work above the continued request carried, and its
    // references, stay told to every run of this one.
    if let Some(continued) = continued
        .as_ref()
        .filter(|c| planned.plan.continues.as_deref() != Some(c.as_str()))
    {
        detail.push(("continues_request".into(), Py::str(continued)));
    }
    if let Some(activity) = &carried_activity {
        detail.push(("activity".into(), Py::str(activity)));
        detail.push(("activity_from".into(), Py::str("continued")));
    }
    if let Some(replied) = replied {
        detail.push(("in_reply_to".into(), replied));
    }
    detail.push(("expects".into(), Py::str("result")));
    if !spec.requires.is_empty() {
        detail.push((
            "requires".into(),
            Py::List(spec.requires.iter().map(Py::str).collect()),
        ));
    }
    let plan = &planned.plan;
    let expectation = act(
        rec,
        world,
        asked,
        turn,
        "expectation-recorded",
        asked.because.clone(),
        plan.continues.as_deref(),
        vec![Py::str(&spec.participant)],
        Py::Dict(detail),
    )?;
    if let Some(operations) = &plan.operations {
        act(
            rec,
            world,
            asked,
            turn,
            "authority-granted",
            Some(plan.because.clone()),
            Some(&expectation),
            plan.continues.iter().map(Py::str).collect(),
            dict([
                (
                    "operations",
                    Py::List(operations.iter().map(Py::str).collect()),
                ),
                ("source", Py::opt_str(plan.source)),
                ("origin", Py::opt_str(plan.continues.as_deref())),
            ]),
        )?;
    }
    // What it corrects, linked when it is made (`dispatch.corrective_regards`): a revision names
    // what it revises, and a reply to a post of work in another Conversation regards that work.
    let references: Vec<String> = asked
        .replies_to
        .iter()
        .filter(|r| !r.is_empty())
        .cloned()
        .collect();
    let regarding = crate::work_routing::corrective_regards(
        rec,
        planned.requirements.as_ref(),
        &references,
        None,
        Some(&asked.conversation),
    )?;
    if !regarding.is_empty() {
        let (now, new_id) = (world.now, &mut *world.new_id);
        crate::regarding::link_regarding_at(
            rec,
            now,
            new_id,
            &expectation,
            &regarding,
            &asked.author,
            &None,
        )?;
    }
    Ok(Ok(expectation))
}

/// `owe` for `posting.address` when `action` is `ask-participant`: an existing Turn addressed to
/// one Participant with no reply continuation.
pub(crate) fn owe_addressed(
    rec: &mut Rec<'_, '_>,
    world: &mut World<'_>,
    conversation: &str,
    turn: &str,
    author: &str,
    participant: &str,
    because: Option<String>,
) -> R<Result<String, ()>> {
    let asked = Asked {
        conversation: conversation.to_owned(),
        author: author.to_owned(),
        parts: Vec::new(),
        addressed_to: Vec::new(),
        replies_to: None,
        topics: Vec::new(),
        because,
        text: None,
        specs: Vec::new(),
        action: Action::AskParticipant,
        chose: None,
        op: None,
        request: Py::None,
        exact: None,
    };
    let spec = Spec {
        participant: participant.to_owned(),
        work: None,
        runtime: None,
        node: None,
        model: None,
        effort: None,
        persona: None,
        coordinate: false,
        authority: None,
        follow_up: None,
        consent: None,
        governed: None,
        solution: None,
        reasoning: None,
        difficulty: None,
        relation: None,
        relation_ref: None,
        exploratory: None,
        done_when: None,
        scope: None,
        requires: Vec::new(),
        activity: None,
        advisory_tier: None,
        authority_sensitive: None,
        execution_mode: None,
        execution_mode_ack: None,
        repository: None,
        reach: None,
        deadline_s: None,
    };
    let by_owner = owner(rec)?.as_deref() == Some(author);
    let plan = match reply::plan(
        rec,
        participant,
        Said {
            coordinate: false,
            authority: None,
            permissions: false,
        },
        author,
        None,
    )? {
        Ok(plan) => plan,
        Err(_) => return fwd("address continuation refusal"),
    };
    let planned = Planned {
        plan,
        follow_up: None,
        consent: None,
        execution_mode: None,
        repository: None,
        requirements: None,
        warnings: Vec::new(),
    };
    owe(rec, world, &asked, &spec, &planned, turn, by_owner)
}

/// What an `ask-mentis` post said, judged before anything is written.
struct IntakePlan {
    permissions: Vec<(&'static str, Py)>,
    governed: Option<Vec<String>>,
}

/// What both doors answer when `posting.post` raises past its anchored refusals (`web.Handler`'s
/// and Fluid's `handle_post`'s last answer to a POST): 400 `{error: str(exc), kind: <class>}`.
/// The post's transaction rolled back: nothing stands.
fn post_raised(raised: crate::message_context::Raised) -> Decision {
    Decision::Refused {
        status: 400,
        body: dict([
            ("error", Py::str(raised.error)),
            ("kind", Py::str(raised.kind)),
        ]),
    }
}

fn refusal(mut body: Py) -> Decision {
    if body
        .get("kind")
        .and_then(Py::as_str)
        .is_some_and(|k| k.starts_with("ExecutionMode"))
    {
        Decision::Refused { status: 400, body }
    } else {
        body.set("refused", Py::Bool(true));
        Decision::Refused { status: 422, body }
    }
}

/// `post`'s checks of an `ask-mentis` submission, in its order.
fn intake_plan(rec: &mut Rec<'_, '_>, asked: &Asked, said: &Intake) -> R<Result<IntakePlan, Py>> {
    let worded = |words: &str| Ok(Err(dict([("error", Py::str(words))])));
    let permissions = match &said.permissions {
        None => Vec::new(),
        Some(raw) => {
            if owner(rec)?.as_deref() != Some(asked.author.as_str()) {
                return worded("only the owner may submit ask_mentis permissions");
            }
            match intake::permissions(raw)? {
                Ok(permissions) => permissions,
                Err(words) => return worded(&words),
            }
        }
    };
    if let Some(named) = &said.governed
        && let Some(refusal) = governed_refusal(rec, named)?
    {
        return Ok(Err(refusal));
    }
    Ok(Ok(IntakePlan {
        permissions,
        governed: said.governed.clone(),
    }))
}

/// The acts a choice records: the decision's `expectation-met` for a withdrawal, or the
/// `decision-answered` that closes one question of a form. Returns that act, if either.
fn chose(
    rec: &mut Rec<'_, '_>,
    world: &mut World<'_>,
    asked: &Asked,
    choice: &Choice,
    turn: &str,
    words: &str,
) -> R<Option<String>> {
    let (what, because, detail) = if let Some(reason) = &choice.withdraws {
        (
            "expectation-met",
            reason.clone(),
            dict([("withdrawn", Py::Bool(true)), ("reply", Py::str(turn))]),
        )
    } else if choice.answers {
        let mut detail = dict([("reply", Py::str(turn))]);
        for key in ["option", "label", "words"] {
            if let Some(value) = choice.chose.get(key) {
                detail.set(key, value.clone());
            }
        }
        if let Some(extra) = answered_words(&choice.chose, words) {
            detail.set("words", Py::str(extra));
        }
        (
            "decision-answered",
            "answered by the person it was asked of".to_owned(),
            detail,
        )
    } else {
        return Ok(None);
    };
    let recorded = (world.new_id)("opr");
    rec.tx.append_act(&ActRecord {
        id: recorded.clone(),
        at: world.now,
        actor: asked.author.clone(),
        act: what.into(),
        conversation: choice.conversation.clone(),
        turn: choice.asked_on.clone(),
        because: Some(because),
        caused_by: Some(choice.expectation.clone()),
        about: Some(Py::List(vec![Py::str(turn)])),
        detail: Some(detail),
        ..ActRecord::default()
    })?;
    Ok(Some(recorded))
}

/// What the owner wrote beyond the chosen option's own label: the reply's whole text (`words`)
/// starts with that label (it is sent back as the reply's first words), so only what is left
/// over once it is stripped off is the owner's own words. `None` once an option alone, nothing
/// written beyond it, leaves nothing over.
fn answered_words(chose: &Py, words: &str) -> Option<String> {
    let label = chose.get("label").and_then(Py::as_str)?;
    let extra = words.strip_prefix(label).unwrap_or("").trim();
    (!extra.is_empty()).then(|| extra.to_owned())
}

/// What an unaddressed request came to: what the answer gains, and what is then started.
#[derive(Default)]
struct Carried {
    said: Vec<(&'static str, Py)>,
    /// The request, to be dispatched to the carrier just assigned.
    dispatch: Option<(String, CallerSaid)>,
    /// The open work it was handed to, resumed with it.
    resumed: Option<(String, String)>,
}

/// The words a request recorded here asks its agent in: the post's `text` (its parts' words when
/// it sent none) and what the same person already has being carried in the Conversation.
fn asked_words(
    rec: &mut Rec<'_, '_>,
    asked: &Asked,
    text: Option<&str>,
    expectation: &str,
    turn: &str,
    continues: Option<&str>,
) -> String {
    let mut words = match text.filter(|text| !text.trim().is_empty()) {
        Some(text) => text.to_owned(),
        None => asked
            .parts
            .iter()
            .filter_map(|part| part.get("text").and_then(Py::as_str))
            .collect(),
    };
    words.push_str(&crate::resumption::carried_note(
        rec,
        &asked.conversation,
        &asked.author,
        expectation,
        turn,
        continues,
    ));
    words
}

/// `attach_at_posting`: hand the request to the open work it follows up, as its carrier would
/// with `attach_follow_up`, and resume that carrier with it -- or, while it runs or has yet to,
/// leave it to be shown to that run.
fn hand_to_open_work(
    rec: &mut Rec<'_, '_>,
    world: &mut World<'_>,
    asked: &Asked,
    turn: &str,
    request: &str,
    work: &str,
    carrier: &str,
) -> R<Carried> {
    let conversation = Some(asked.conversation.clone());
    let attached = (world.new_id)("opr");
    rec.tx.append_act(&ActRecord {
        id: attached.clone(),
        at: world.now,
        actor: "mentis".into(),
        act: "follow-up-attached".into(),
        conversation: conversation.clone(),
        turn: Some(turn.into()),
        because: Some(
            "the owner's reply to the post of open work they asked for, handed to that work's \
             carrier when posted"
                .into(),
        ),
        caused_by: Some(work.into()),
        about: Some(Py::List(vec![Py::str(request), Py::str(turn)])),
        detail: Some(dict([
            ("request", Py::str(request)),
            ("turn", Py::str(turn)),
            ("work", Py::str(work)),
            ("carrier", Py::str(carrier)),
        ])),
        ..ActRecord::default()
    })?;
    let met = (world.new_id)("opr");
    rec.tx.append_act(&ActRecord {
        id: met.clone(),
        at: world.now,
        actor: "mentis".into(),
        act: "expectation-met".into(),
        conversation,
        turn: Some(turn.into()),
        because: Some("handed to the work it follows up, whose carrier carries it".into()),
        caused_by: Some(request.into()),
        about: Some(Py::List(vec![Py::str(work)])),
        detail: Some(dict([
            ("carried_under", Py::str(work)),
            ("attached", Py::str(&attached)),
            ("result_kind", Py::str("follow-up")),
        ])),
        ..ActRecord::default()
    })?;
    rec.forget();
    let event = dict([
        ("kind", Py::str("follow-up")),
        ("request", Py::str(request)),
        ("attached", Py::str(&attached)),
    ]);
    let resumed = resumption::claim(rec, work, event, world.now, &mut *world.new_id)?;
    let said = vec![
        ("expectation", Py::str(request)),
        ("expectations", Py::List(vec![Py::str(request)])),
        ("assigned", Py::Bool(false)),
        ("attached_to", Py::str(work)),
        ("attached", Py::str(&attached)),
        ("met", Py::str(&met)),
        ("carrier", Py::str(carrier)),
        ("alias", Py::str(crate::contribute::alias(rec, carrier)?)),
        ("resumed", Py::opt_str(resumed.as_deref())),
    ];
    Ok(Carried {
        said,
        dispatch: None,
        resumed: resumed.map(|act| (work.to_owned(), act)),
    })
}

/// `ask_mentis`: what is owed first, unassigned; then handed to the open work it follows up, or
/// to whoever carries requests addressed to nobody.
fn ask_mentis(
    rec: &mut Rec<'_, '_>,
    world: &mut World<'_>,
    asked: &Asked,
    plan: &IntakePlan,
    turn: &str,
) -> R<Carried> {
    let cid = asked.conversation.as_str();
    rec.forget();
    let replied_to = match asked.replies_to.as_deref() {
        Some(to) => Some(to.to_owned()),
        None => links_from(rec, turn, REPLIES_TO)?
            .into_iter()
            .next()
            .map(|(_, to)| to),
    };
    let replied = match replied_to.as_deref() {
        Some(to) => reply::in_reply_to(rec, to)?,
        None => None,
    };
    let mut detail: Vec<(String, Py)> = plan
        .permissions
        .iter()
        .map(|(key, value)| ((*key).to_owned(), value.clone()))
        .collect();
    if let Some(named) = &plan.governed {
        detail.push((
            "governed".into(),
            Py::List(
                named
                    .iter()
                    .filter(|id| !id.is_empty())
                    .map(Py::str)
                    .collect(),
            ),
        ));
    }
    if let Some(replied) = &replied {
        detail.push(("in_reply_to".into(), replied.clone()));
    }
    detail.push(("expects".into(), Py::str("result")));
    detail.push(("requires".into(), intake::requires()));
    // A reply to work already carried is handed to it, when the record leaves nothing to judge
    // and the author said nothing of this request that the work doesn't carry on.
    // A decision answer resumes through its own path, never also as a follow-up.
    let own_word = asked.chose.is_some()
        || plan.governed.is_some()
        || plan
            .permissions
            .iter()
            .any(|(key, _)| matches!(*key, "reach" | "coordinate"));
    let target = match replied.as_ref().and_then(|r| r.get("requests")) {
        Some(Py::List(requests)) if !own_word => {
            intake::follow_up_target(rec, requests, cid, &asked.author)?
        }
        _ => None,
    };
    // The owner's Permission Mode on a follow-up governs the work from then on, and live runs of
    // it are rechecked against it (`consent._after_set`): the commit moves the consent stamp.
    if target.is_some() && plan.permissions.iter().any(|(key, _)| *key == "consent") {
        crate::mars::permissions::consent_changed();
    }
    let expectation = act(
        rec,
        world,
        asked,
        turn,
        "expectation-recorded",
        asked.because.clone(),
        None,
        Vec::new(),
        Py::Dict(detail),
    )?;
    if let Some((work, carrier)) = target {
        return hand_to_open_work(rec, world, asked, turn, &expectation, &work, &carrier);
    }
    let mut out = vec![
        ("expectation", Py::str(&expectation)),
        ("expectations", Py::List(vec![Py::str(&expectation)])),
    ];
    let (designation, carrier, persona) = match intake::designated(rec)? {
        Designated::Nobody {
            reason,
            detail,
            candidates,
        } => {
            let recorded = act(
                rec,
                world,
                asked,
                turn,
                "assignment-unresolved",
                Some(detail.clone()),
                Some(&expectation),
                Vec::new(),
                intake::unresolved_detail(reason, &candidates),
            )?;
            out.extend([
                ("assigned", Py::Bool(false)),
                ("why_not", Py::str(&detail)),
                ("reason", Py::str(reason)),
                ("act", Py::str(&recorded)),
                ("unresolved", Py::Bool(true)),
            ]);
            return Ok(Carried {
                said: out,
                ..Carried::default()
            });
        }
        Designated::Carries {
            designation,
            participant,
            persona,
        } => (designation, participant, persona),
    };
    if !intake::takes_part(rec, &carrier, cid)? {
        link(
            rec,
            world,
            &carrier,
            cid,
            "participates-in",
            "takes part",
            &asked.author,
            None,
        )?;
    }
    let assignment = act(
        rec,
        world,
        asked,
        turn,
        "expectation-assigned",
        Some(format!(
            "designated to carry requests addressed to nobody ({designation})"
        )),
        Some(&expectation),
        vec![Py::str(&carrier)],
        dict([
            ("designation", Py::str(&designation)),
            ("persona", Py::str(&persona)),
        ]),
    )?;
    let declined = plan
        .permissions
        .iter()
        .any(|(key, value)| *key == "coordinate" && *value == Py::Bool(false));
    let operations: Vec<Py> = if declined {
        Vec::new()
    } else {
        reply::AUTHORITY_SORTED
            .iter()
            .map(|op| Py::str(*op))
            .collect()
    };
    act(
        rec,
        world,
        asked,
        turn,
        "authority-granted",
        Some(
            if declined {
                "the owner declined coordination for this request"
            } else {
                "carries a request addressed to nobody, which is organising work"
            }
            .into(),
        ),
        Some(&expectation),
        vec![Py::str(&designation)],
        dict([
            ("operations", Py::List(operations)),
            ("source", Py::str("unaddressed-request")),
            ("origin", Py::str(&designation)),
        ]),
    )?;
    out.extend([
        ("assigned", Py::Bool(true)),
        ("carrier", Py::str(&carrier)),
        ("alias", Py::str(crate::contribute::alias(rec, &carrier)?)),
        ("persona", Py::str(&persona)),
        ("designation", Py::str(&designation)),
        ("assignment", Py::str(&assignment)),
    ]);
    let said = CallerSaid {
        because: Some("assigned as the carrier designated for unaddressed requests".into()),
        work: Some(asked_words(
            rec,
            asked,
            asked.text.as_deref(),
            &expectation,
            turn,
            None,
        )),
        question: None,
        deadline_s: None,
    };
    Ok(Carried {
        said: out,
        dispatch: Some((expectation, said)),
        resumed: None,
    })
}

pub(crate) fn decide(rec: &mut Rec<'_, '_>, asked: &Asked, world: &mut World<'_>) -> R<Decision> {
    decide_post(rec, asked, world, false)
}

/// A request already admitted by the managed request door.  The caller must build and bind the
/// frozen context in the same transaction; this only avoids applying the ordinary-post refusal a
/// second time while retaining every posting, authority and dispatch check.
pub(crate) fn decide_managed(
    rec: &mut Rec<'_, '_>,
    asked: &Asked,
    world: &mut World<'_>,
) -> R<Decision> {
    decide_post(rec, asked, world, true)
}

/// [`decide`] for a Fluid comment: an anchored record-only reply, which `post_refusal` lets
/// into a Magnet's Conversation (it asks for no work, carries no managed keys, and its anchor
/// part is checked by the one anchor rule the post then runs).
pub(crate) fn decide_comment(
    rec: &mut Rec<'_, '_>,
    asked: &Asked,
    world: &mut World<'_>,
) -> R<Decision> {
    decide_post(rec, asked, world, true)
}

fn decide_post(
    rec: &mut Rec<'_, '_>,
    asked: &Asked,
    world: &mut World<'_>,
    comment: bool,
) -> R<Decision> {
    let cid = asked.conversation.as_str();
    if !found(rec, CONVERSATION_ENTRY, &[Param::Text(cid)])? {
        return Ok(Decision::Refused {
            status: 400,
            body: dict([
                (
                    "error",
                    Py::str(format!("{cid} is not a conversation in this record")),
                ),
                ("kind", Py::str("BadRequest")),
                ("conversation", Py::str(cid)),
            ]),
        });
    }
    if found(rec, LATER_VERSION, &[Param::Text(cid)])? {
        return fwd("a later version of a Conversation");
    }
    if magnet_of(rec, cid)?.is_some()
        && !comment
        && let Some(refused) = managed_door_refusal(rec, asked)?
    {
        return Ok(refused);
    }
    let digest = opkeys::digest(&asked.request);
    match replay(rec, asked, &digest)? {
        Some(Ok(operation)) => {
            return Ok(Decision::Posted(Box::new(Posted {
                operation,
                dispatch: Vec::new(),
                resumed: Vec::new(),
                home_name: home_name(rec, cid)?,
                received: asked.received(),
            })));
        }
        Some(Err(body)) => return Ok(Decision::Refused { status: 422, body }),
        None => {}
    }
    if !found(rec, PARTICIPANT, &[Param::Text(&asked.author)])? {
        return fwd("an author who is not a current Participant");
    }
    for spec in &asked.specs {
        if !found(rec, PARTICIPANT, &[Param::Text(&spec.participant)])? {
            return fwd("an addressee who is not a current Participant");
        }
    }
    for topic in &asked.topics {
        let home = links_from(rec, topic, TOPIC_OF)?.into_iter().next();
        if home.map(|(_, to)| to).as_deref() != Some(cid) {
            return fwd("a Topic that isn't of this Conversation");
        }
    }
    let Some((version, kind)) = definition(rec, CONTRIBUTION)? else {
        return fwd("no contribution Kind");
    };
    match kind.get("fields") {
        None | Some(Py::None) => {}
        Some(Py::List(fields)) => {
            for want in ["parts", "addressed_to"] {
                if !fields.iter().any(|field| field.as_str() == Some(want)) {
                    return fwd("a Kind whose fields don't hold a Turn");
                }
            }
        }
        Some(_) => return fwd("a Kind's fields this can't read"),
    }
    let unaddressed = match &asked.action {
        Action::AskMentis(said) => match intake_plan(rec, asked, said)? {
            Ok(plan) => Some(plan),
            Err(body) => return Ok(refusal(body)),
        },
        _ => None,
    };
    // What the post chooses, checked before anything is written.
    let words = asked
        .parts
        .iter()
        .filter(|part| part.get("type").and_then(Py::as_str) == Some("text"))
        .map(|part| part.get("text").and_then(Py::as_str).unwrap_or(""))
        .collect::<Vec<_>>()
        .join(" ")
        .trim()
        .to_owned();
    let by_owner = owner(rec)?.as_deref() == Some(asked.author.as_str());
    // What each spec continues and requires, judged before anything is written: one refusal
    // refuses the whole post.
    let mut plans = Vec::new();
    for spec in &asked.specs {
        match planned(rec, world, asked, spec, by_owner)? {
            PlannedResult::Ok(planned) => plans.push(planned),
            PlannedResult::Refused(body) => return Ok(refusal(body)),
            PlannedResult::NeedsOffers => return Ok(Decision::NeedsOffers),
        }
    }
    let choice = match &asked.chose {
        Some(chose) => {
            let said = choosing::Said {
                chose,
                replies_to: asked.replies_to.as_deref(),
                author: &asked.author,
                words: &words,
                asks_work: match &asked.action {
                    Action::RecordOnly(ignored) => ignored.contains(&"dispatch"),
                    _ => true,
                },
            };
            match choosing::choice(rec, &said)? {
                Ok(choice) => Some(choice),
                Err(body) => return Ok(refusal(body)),
            }
        }
        None => None,
    };
    // A choice about findings is by the person asked, among those offered.
    let findings = match &choice {
        Some(choice) if choice.reconsiders => {
            match decided::choices(rec, &choice.expectation, &asked.author, &choice.chose)? {
                Ok(findings) => Some(findings),
                Err(body) => return Ok(refusal(body)),
            }
        }
        _ => None,
    };
    // Nothing new is built on a deleted Turn (`posting.post`): replying to it, or naming it as a
    // reference, would use it as new provenance.
    let mut used = vec![asked.replies_to.as_deref()];
    used.extend(
        asked
            .parts
            .iter()
            .filter(|part| part.get("type").and_then(Py::as_str) == Some("turn"))
            .map(|part| part.get("ref").and_then(Py::as_str)),
    );
    if let Some(body) = crate::versions::inert_refusal(rec, &used)? {
        return Ok(refusal(body));
    }
    // An object reference names one object in a post that stands, at a version where it is
    // (`objectref.refusal`), asked before anything is written.
    if asked.parts.iter().any(crate::objectref::is_object)
        && let Some(body) = crate::objectref::refusal(rec, &asked.parts, asked.exact.as_ref())?
    {
        return Ok(refusal(body));
    }
    if let Some(body) =
        crate::anchors::check_parts(rec, cid, &asked.parts, asked.replies_to.as_deref())?
    {
        return Ok(refusal(body));
    }
    // A staged part whose bytes never arrived is refused before anything is written.
    let staged = match crate::artifacts::staged_parts(rec, &asked.parts)? {
        Ok(staged) => staged,
        Err(why) => {
            return Ok(Decision::Refused {
                status: 400,
                body: dict([("error", Py::Str(why)), ("kind", Py::str("ValueError"))]),
            });
        }
    };
    let mut writable = vec![cid];
    writable.extend(asked.replies_to.as_deref());
    rec.tx.ensure_writable(&writable)?;
    // STAGED BYTES BECOME SUBMISSIONS HERE: the Admissions, then the Turn naming them.
    let mut parts = asked.parts.clone();
    let submitted = crate::artifacts::submit_staged(
        rec,
        &mut parts,
        &staged,
        &asked.author,
        Some(UNATTRIBUTED),
        world.now,
        &mut *world.new_id,
    )?;
    let turn = (world.new_id)("ent");
    rec.tx.append_entry(&EntryRecord {
        id: turn.clone(),
        family: "entry".into(),
        def_name: Some(CONTRIBUTION.into()),
        def_version: Some(version),
        body: dict([
            ("parts", Py::List(parts)),
            ("addressed_to", Py::List(asked.addressed_to.clone())),
        ]),
        attributed_to: asked.author.clone(),
        written_by: Some(UNATTRIBUTED.into()),
        recorded_at: world.now,
        origin: None,
        link_from: None,
        link_to: None,
        link_relation: None,
        link_relation_version: None,
    })?;
    link(
        rec,
        world,
        &turn,
        cid,
        IN_CONVERSATION,
        "said here",
        &asked.author,
        Some(UNATTRIBUTED),
    )?;
    if let Some(to) = asked.replies_to.as_deref() {
        link(
            rec,
            world,
            &turn,
            to,
            REPLIES_TO,
            "answers",
            &asked.author,
            Some(UNATTRIBUTED),
        )?;
    }
    crate::artifacts::record_submissions(
        rec,
        &submitted,
        &asked.author,
        cid,
        &turn,
        Some(UNATTRIBUTED),
        world.now,
        &mut *world.new_id,
    )?;
    let mut filed: Vec<&str> = Vec::new();
    for topic in &asked.topics {
        // `assign_topic` files once: a Topic named twice is one filing.
        if !filed.contains(&topic.as_str()) {
            link(
                rec,
                world,
                &turn,
                topic,
                ABOUT_TOPIC,
                "about this topic",
                "human",
                None,
            )?;
            filed.push(topic);
        }
    }
    act(
        rec,
        world,
        asked,
        &turn,
        "turn-said",
        asked.because.clone(),
        None,
        Vec::new(),
        {
            let mut detail = dict([("action", Py::str(asked.action()))]);
            if let Some(choice) = &choice {
                detail.set("chose", choice.chose.clone());
            }
            detail
        },
    )?;
    let chosen = match &choice {
        Some(choice) => Some(chose(rec, world, asked, choice, &turn, &words)?),
        None => None,
    };
    let mut owed = Vec::new();
    let mut handed = Vec::new();
    // The owner's answer to an empty-run question retries or parks the work; their choice about
    // findings is recorded once, and what they chose to pursue is carried and started.
    if let Some(choice) = choice.as_ref().filter(|c| c.withdraws.is_none()) {
        match decided::retry(rec, world, &choice.chose, &asked.author, &turn)? {
            Ok(retried) => handed.extend(retried),
            Err(raised) => return Ok(post_raised(raised)),
        }
    }
    let mut reconsidered = None;
    if let (Some(findings), Some(choice)) = (&findings, &choice) {
        let mut resolved = match decided::resolve(rec, world, findings, &asked.author, &turn)? {
            Ok(resolved) => resolved,
            Err(body) => return Ok(refusal(body)),
        };
        if !resolved.repeat {
            let pursued = decided::pursue(
                rec,
                world,
                &resolved.pursued,
                &asked.author,
                &choice.expectation,
            )?;
            resolved.answer.set("started", Py::List(pursued.started));
            handed.extend(pursued.dispatch);
        }
        reconsidered = Some(resolved.answer);
    }
    let mut authority = Vec::new();
    let mut warnings: Vec<&str> = Vec::new();
    for (spec, planned) in asked.specs.iter().zip(&plans) {
        let Ok(expectation) = owe(rec, world, asked, spec, planned, &turn, by_owner)? else {
            return Ok(Decision::NeedsOffers);
        };
        for warning in &planned.warnings {
            if !warnings.contains(&warning.as_str()) {
                warnings.push(warning);
            }
        }
        authority.push((expectation.clone(), planned.answered()));
        // The same facts an Ask Mentis intake is given: what the author already has being
        // carried here, so a follow-up about it is handed over, not carried twice.
        let said = CallerSaid {
            because: Some("the author addressed this work to them here".into()),
            work: spec.work.clone().or_else(|| {
                Some(asked_words(
                    rec,
                    asked,
                    asked.text.as_deref(),
                    &expectation,
                    &turn,
                    planned.plan.continues.as_deref(),
                ))
            }),
            question: None,
            deadline_s: spec.deadline_s.clone(),
        };
        handed.push((expectation.clone(), said));
        owed.push(expectation);
    }
    rec.forget();
    let number = number_in(rec, cid, &turn)?.unwrap_or(0);
    let mut operation = dict([
        ("turn", Py::str(&turn)),
        ("number", Py::int(number)),
        ("action", Py::str(asked.action())),
        ("dispatched", Py::int(asked.specs.len())),
        ("expectations", Py::List(owed.iter().map(Py::str).collect())),
    ]);
    if let Action::RecordOnly(ignored) = &asked.action {
        // Recording stops here, explicitly: a note is never an instruction.
        operation.set("nothing_is_owed", Py::Bool(true));
        if !ignored.is_empty() {
            operation.set(
                "refused",
                Py::List(ignored.iter().map(|key| Py::str(*key)).collect()),
            );
            operation.set("why", Py::str("record only records; it never dispatches"));
        }
    } else {
        operation.set("authority", Py::Dict(authority));
    }
    if !warnings.is_empty() {
        operation.set(
            "requirement_warnings",
            Py::List(warnings.into_iter().map(Py::str).collect()),
        );
    }
    // A continuation that says what the work may do reaches the runs still carrying it
    // (`consent._after_set`): the commit moves the stamp the waiting questions watch.
    if asked.specs.iter().any(|spec| spec.consent.is_some()) {
        crate::mars::permissions::consent_changed();
    }
    let mut resumed = Vec::new();
    if let Some(plan) = &unaddressed {
        let carried = ask_mentis(rec, world, asked, plan, &turn)?;
        for (key, value) in carried.said {
            operation.set(key, value);
        }
        handed.extend(carried.dispatch);
        resumed.extend(carried.resumed);
    }
    if let Some(reconsidered) = reconsidered {
        operation.set("reconsidered", reconsidered);
    }
    if let (Some(choice), Some(recorded)) = (&choice, chosen) {
        let key = if choice.withdraws.is_some() {
            "withdrawn"
        } else {
            "answered"
        };
        if let Some(recorded) = &recorded {
            operation.set(
                key,
                dict([
                    ("expectation", Py::str(&choice.expectation)),
                    ("act", Py::str(recorded)),
                ]),
            );
            // The last question of a form closing resumes the work that asked it, once, after
            // anything this reply itself continues was owed.
            if choice.answers || choice.form {
                rec.forget();
                if let Some((work, claimed)) = resumption::resume_closed_form(
                    rec,
                    &choice.expectation,
                    world.now,
                    &mut *world.new_id,
                )? {
                    // `resume_dispatch` reads the words of the requests it tells inside the
                    // post's transaction: one that may not be carried raises `versions.Refused`,
                    // which `post` catches as any anchored refusal (the post rolls back) and
                    // answers with its dict, at the status it names.
                    let refused = match resumption::resume_refused(rec, &work, &claimed)? {
                        Some(Ok(refused)) => Some(refused),
                        // What else it raises leaves `post` too: nothing of the post stands.
                        Some(Err(raised)) => return Ok(post_raised(raised)),
                        None => None,
                    };
                    if let Some(refused) = refused {
                        let mut body = refused.refusal;
                        // `out.get("status", 422)`.
                        let status = match body.get("status") {
                            Some(Py::Int(n)) => n.parse::<u16>().ok(),
                            _ => None,
                        }
                        .unwrap_or(422);
                        body.set("refused", Py::Bool(true));
                        return Ok(Decision::Refused { status, body });
                    }
                    operation.set("resumed", Py::List(vec![Py::str(&claimed)]));
                    resumed.push((work, claimed));
                }
            }
        }
    }
    // A claim of met an open question was holding is reconciled again, now that it is answered:
    // the form's question chosen or withdrawn, or one asked on the post replied to.
    rec.forget();
    let cleared = choice
        .as_ref()
        .filter(|c| c.answers || c.withdraws.is_some())
        .map(|c| c.expectation.clone());
    reply::reconcile_answered(
        rec,
        cleared,
        asked.replies_to.as_deref(),
        world.now,
        &mut *world.new_id,
    )?;
    if let Some(op) = asked.op.as_deref() {
        // `anchors.record_outcome`: on no Turn, about the record ids the answer names.
        let about = match &operation {
            Py::Dict(items) => items
                .iter()
                .filter(|(_, value)| value.as_str().is_some_and(|id| id.starts_with("ent-")))
                .map(|(_, value)| value.clone())
                .take(8)
                .collect(),
            _ => Vec::new(),
        };
        rec.tx.append_act(&ActRecord {
            id: (world.new_id)("opr"),
            at: world.now,
            actor: asked.author.clone(),
            act: KEYED.into(),
            conversation: Some(cid.to_owned()),
            about: Some(Py::List(about)),
            detail: Some(dict([
                ("op", Py::str(op)),
                ("digest", Py::str(&digest)),
                ("result", operation.clone()),
            ])),
            ..ActRecord::default()
        })?;
    }
    let home_name = home_name(rec, cid)?;
    Ok(Decision::Posted(Box::new(Posted {
        operation,
        dispatch: handed,
        resumed,
        home_name,
        received: asked.received(),
    })))
}

/// What the post door answers for a recorded post (`fluid.commands._posted`): the post's place,
/// the operation's own answer whole beside it, and the change cursor read after the commit.
pub fn answer(conversation: &str, posted: &Posted, cursor: Option<Py>) -> Py {
    let operation = &posted.operation;
    let field = |name: &str| operation.get(name).cloned().unwrap_or(Py::None);
    let mut out = vec![
        ("post".to_owned(), field("turn")),
        ("home".into(), Py::str(conversation)),
        ("home_name".into(), Py::str(&posted.home_name)),
        ("number".into(), field("number")),
        ("action".into(), field("action")),
        ("expectations".into(), field("expectations")),
        ("dispatched".into(), field("dispatched")),
        (
            "replayed".into(),
            Py::Bool(operation.get("replayed").is_some_and(Py::truthy)),
        ),
    ];
    if let Some(cursor) = cursor {
        out.push(("cursor".into(), cursor));
    }
    out.push(("operation".into(), operation.clone()));
    out.push(("received".into(), posted.received.clone()));
    Py::Dict(out)
}

/// One post, decided and written in one writer job. Anything but [`Decision::Posted`] leaves
/// nothing written: the job rolls back, whatever it had appended.
pub fn job(tx: &mut Txn<'_>, asked: &Asked, world: &mut World<'_>) -> Result<Decision, WriteError> {
    let mut rec = Rec::new(tx, world.root);
    match decide(&mut rec, asked, world) {
        Ok(decision) => Ok(decision),
        Err(Stop::Forward(why)) => Ok(Decision::Forward(why)),
        Err(Stop::Write(error)) => Err(error),
    }
}

/// [`job`] on the writer. `new_id` and `now` are the caller's, so parity tests can pin them.
pub fn run(
    writer: &Writer,
    asked: Asked,
    root: PathBuf,
    now: f64,
    mut new_id: Box<dyn FnMut(&str) -> String + Send>,
    offers: Option<Vec<NodeOffer>>,
) -> Result<Decision, WriteError> {
    let rolled_back: Arc<Mutex<Option<Decision>>> = Arc::default();
    let said = rolled_back.clone();
    let ran = writer.run(move |tx| {
        let mut world = World {
            root: &root,
            now,
            new_id: &mut *new_id,
            offers: offers.as_deref(),
        };
        match job(tx, &asked, &mut world)? {
            posted @ Decision::Posted(_) => Ok(posted),
            // An error rolls the job back; what it decided is carried out beside it.
            other => {
                *said
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(other);
                Err(WriteError::Refused {
                    detail: "agent post: nothing to write".into(),
                })
            }
        }
    });
    match rolled_back
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .take()
    {
        Some(decision) => Ok(decision),
        None => ran,
    }
}

#[cfg(test)]
mod deadline_tests {
    use super::*;

    /// `dispatch[].deadline_s` is part of a spec Python takes (`"deadline_s" in spec`), carried
    /// as said; the dispatcher alone decides whether it is a limit.
    #[test]
    fn a_spec_carries_deadline_s_as_said() {
        let parsed = |body: Json| spec(&body).map(|spec| spec.deadline_s);
        assert_eq!(
            parsed(serde_json::json!({"participant": "ent-a", "deadline_s": 120})),
            Some(Some(Py::int(120)))
        );
        assert_eq!(
            parsed(serde_json::json!({"participant": "ent-a", "deadline_s": null})),
            Some(Some(Py::None))
        );
        assert_eq!(
            parsed(serde_json::json!({"participant": "ent-a", "deadline_s": "soon"})),
            Some(Some(Py::str("soon")))
        );
        assert_eq!(
            parsed(serde_json::json!({"participant": "ent-a"})),
            Some(None)
        );
        assert!(
            parsed(serde_json::json!({"participant": "ent-a", "deadline": 120})).is_none(),
            "a key Python's dispatch never reads is still not this module's case"
        );
    }

    #[test]
    fn a_spec_carries_its_own_work_words() {
        let parsed = |body: Json| spec(&body).map(|spec| spec.work);
        assert_eq!(
            parsed(serde_json::json!({"participant": "ent-a", "work": "the precise job"})),
            Some(Some("the precise job".into()))
        );
        assert_eq!(
            parsed(serde_json::json!({"participant": "ent-a"})),
            Some(None)
        );
        assert!(parsed(serde_json::json!({"participant": "ent-a", "work": 3})).is_none());
    }

    /// Case A: Quiet sends the chosen option's label back as the reply's whole text, so an
    /// option alone leaves nothing over. Case B: words the owner wrote beyond that label are the
    /// ones carried, without the label in front of them (demoE E2b).
    #[test]
    fn answered_words_only_counts_what_the_owner_wrote_beyond_the_label() {
        let deny = dict([("expectation", Py::str("opr-1")), ("option", Py::int(1)), ("label", Py::str("Deny"))]);
        assert_eq!(answered_words(&deny, "Deny"), None, "an option alone has no words");
        assert_eq!(
            answered_words(&deny, "Deny because it touches prod"),
            Some("because it touches prod".into()),
        );
        // A free-text answer (no option chosen) names no label: its whole reply is unaffected.
        let worded = dict([("expectation", Py::str("opr-1")), ("words", Py::Bool(true))]);
        assert_eq!(answered_words(&worded, "What does it cost?"), None);
    }
}
