//! Owner writes for Personas, Conversation instructions, and Participant management on the M2
//! writer (`web._routes`):
//!
//! - `POST /api/personas` (propose or establish a Persona)
//! - `POST /api/conversations/<id>/instructions` (propose or establish a Conversation instruction,
//!   placed with `scoped-to`)
//! - `POST /api/participants/<id>/rename` (owner-only versioned alias rename)
//! - `POST /api/participants/<id>/runtime-default` (declare a default runtime or runtime-auto)
//! - `POST /api/participants/<id>/designated-persona` (owner-only Persona designation or end)
//!
//! Reuses the existing native helpers: [`crate::add_participant`] (`attributed_field`,
//! `new_name_refusal_for`, `alias_key`, `repr`), [`crate::versions`] (`entry_row`, `line_of`,
//! `standing_of`, `standing_py`, `UNATTRIBUTED`), [`crate::turns`] (`owner`, `definition`,
//! `link_at`, `links_from`, `act_at`), [`crate::session_work`] (`version_of`, `version_words`),
//! and [`crate::session_grant`] (`participants`).
//!
//! Every write commits in one writer transaction, enforcing the same authority, owner, validation,
//! and erasure/writability rules as Python. Anything this cannot answer byte for byte as Python
//! would writes nothing and returns [`Decision::Forward`].

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};

use mentis_ops::rules;
use mentis_record::pyjson::{self, Py, dict};
use mentis_record::write::{EntryRecord, Txn, WriteError, Writer};
use mentis_record::{Flow, Id, Param, Value};

use crate::add_participant::{alias_key, attributed_field, new_name_refusal_for, repr};
use crate::artifacts::{R, Rec, Stop, fwd, text_col};
use crate::leases::is_py_space;
use crate::session_grant::participants;
use crate::turns::{SUPERSEDES, act_at, definition, link_at, links_from, owner};
use crate::versions::{self, UNATTRIBUTED};

const PERSONA: &str = "persona";
const CONVERSATION_INSTRUCTION: &str = "conversation-instruction";
const PARTICIPANT: &str = "participant";
const RUNTIME_DEFAULT: &str = "runtime-default";
const DELETION: &str = "deletion";
const ESTABLISHES: &str = "establishes";
const SCOPED_TO: &str = "scoped-to";
const DESIGNATED_AS: &str = "designated-as";
const PARTICIPANT_RENAMED: &str = "participant-renamed";

/// `entries_of_kind("runtime-default")`, indexed by `def_name`.
const RUNTIME_DEFAULTS: &str = "SELECT id, body, recorded_at FROM entry \
     WHERE +family = 'entry' AND def_name = 'runtime-default' AND link_relation IS NULL \
     ORDER BY +seq";

/// `links(relation="designated-as", frm=pid)` with `recorded_at`, indexed by `link_from`.
const DESIGNATED_AS_FROM: &str = "SELECT id, link_from, link_to, recorded_at FROM entry \
     WHERE link_from = ?1 AND link_relation = 'designated-as' ORDER BY seq";

/// `links(relation="carries-intake")`, indexed by `def_name` (a link's definition is its Relation).
const INTAKE_LINKS: &str = "SELECT id, link_from, link_to, recorded_at FROM entry \
     WHERE def_name = 'carries-intake' AND link_relation = 'carries-intake' ORDER BY seq";

/// Every SQL statement this module runs itself (registered with `tests/door_query_plans.rs`).
pub const STATEMENTS: [&str; 3] = [RUNTIME_DEFAULTS, DESIGNATED_AS_FROM, INTAKE_LINKS];

/// Which route was requested.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Which {
    PersonaCreate,
    ConversationInstruction(String),
    ParticipantRename(String),
    ParticipantRuntimeDefault(String),
    ParticipantDesignatedPersona(String),
}

/// A parsed request ready for the writer job.
#[derive(Clone, Debug)]
pub struct Asked {
    pub which: Which,
    body: Py,
}

impl Asked {
    /// Whether this request needs MARS's catalogue of known runtime names.
    pub fn needs_known_runtimes(&self) -> bool {
        matches!(self.which, Which::ParticipantRuntimeDefault(_))
            && self.body.get("runtime").is_some_and(Py::truthy)
    }
}

/// Parse a path and JSON body for one of this module's routes. Returns `None` when the path does
/// not match or the body is not a JSON object.
pub fn asked(path: &str, body: &Py) -> Option<Asked> {
    let Py::Dict(_) = body else {
        return None;
    };
    let which = if path == "/api/personas" {
        Which::PersonaCreate
    } else if let Some(rest) = path.strip_prefix("/api/conversations/") {
        let (cid, tail) = rest.split_once('/')?;
        if tail == "instructions" && !cid.is_empty() && !cid.contains('/') {
            Which::ConversationInstruction(cid.to_owned())
        } else {
            return None;
        }
    } else if let Some(rest) = path.strip_prefix("/api/participants/") {
        let (pid, tail) = rest.split_once('/')?;
        if pid.is_empty() || pid.contains('/') {
            return None;
        }
        match tail {
            "rename" => Which::ParticipantRename(pid.to_owned()),
            "runtime-default" => Which::ParticipantRuntimeDefault(pid.to_owned()),
            "designated-persona" => Which::ParticipantDesignatedPersona(pid.to_owned()),
            _ => return None,
        }
    } else {
        return None;
    };
    Some(Asked {
        which,
        body: body.clone(),
    })
}

/// How the route answered.
#[derive(Clone, Debug, PartialEq)]
pub enum Decision {
    /// 200 with this JSON body (either a success result or an in-band refusal dict).
    Answered(Py),
    /// Not this door's: nothing was written.
    Forward(&'static str),
}

/// Python's `repr(value)` for JSON-typed values; `None` when Python's escaping differs (non-ASCII).
fn py_repr(value: &Py) -> Option<String> {
    match value {
        Py::None => Some("None".to_owned()),
        Py::Bool(true) => Some("True".to_owned()),
        Py::Bool(false) => Some("False".to_owned()),
        Py::Int(digits) => Some(digits.clone()),
        Py::Float(number) if number.is_finite() => Some(Py::Float(*number).dumps()),
        Py::Float(_) => None,
        Py::Str(text) if text.is_ascii() => Some(repr(text)),
        Py::Str(_) => None,
        Py::List(items) => {
            let mut rendered = Vec::with_capacity(items.len());
            for item in items {
                rendered.push(py_repr(item)?);
            }
            Some(format!("[{}]", rendered.join(", ")))
        }
        Py::Dict(pairs) => {
            let mut rendered = Vec::with_capacity(pairs.len());
            for (k, v) in pairs {
                if !k.is_ascii() {
                    return None;
                }
                rendered.push(format!("{}: {}", repr(k), py_repr(v)?));
            }
            Some(format!("{{{}}}", rendered.join(", ")))
        }
    }
}

/// Python's `f"{s!r}"` for a `&str`, forwarding on non-ASCII.
fn py_str_repr(text: &str) -> R<String> {
    if text.is_ascii() {
        Ok(repr(text))
    } else {
        fwd("a non-ASCII string whose repr Python words")
    }
}

/// `(body.get(key) or "").strip()`.
fn stripped_or_empty(body: &Py, key: &str) -> R<String> {
    match body.get(key) {
        None => Ok(String::new()),
        Some(Py::Str(s)) => Ok(s.trim_matches(is_py_space).to_owned()),
        Some(other) if !other.truthy() => Ok(String::new()),
        Some(_) => fwd("a non-string field Python raises on"),
    }
}

/// `(str(body.get(key) or "").strip() or None)`.
fn optional_str(body: &Py, key: &str) -> R<Option<String>> {
    match body.get(key) {
        None => Ok(None),
        Some(Py::Str(s)) => {
            let trimmed = s.trim_matches(is_py_space);
            Ok((!trimmed.is_empty()).then(|| trimmed.to_owned()))
        }
        Some(other) if !other.truthy() => Ok(None),
        Some(_) => fwd("a non-string field Python spells with str()"),
    }
}

/// `_said_flag(body, key)`: `(Some(bool) | None, None)` or `Err(refusal)`.
fn said_flag(body: &Py, key: &str) -> R<Result<Option<bool>, Py>> {
    let Some(said) = body.get(key) else {
        return Ok(Ok(None));
    };
    if let Py::Bool(flag) = said {
        return Ok(Ok(Some(*flag)));
    }
    let Some(shown) = py_repr(said) else {
        return fwd("a flag value whose repr Python words");
    };
    Ok(Err(dict([
        (
            "error",
            Py::str(format!(
                "`{key}` is true or false; {shown} is neither, so nothing was written. Leave it \
                 out to record a proposal"
            )),
        ),
        ("field", Py::str(key)),
        ("given", said.clone()),
    ])))
}

/// Verify that the Brain's substrate role relation uses the expected standard name.
fn require_role_relation(rec: &mut Rec<'_, '_>, expected: &str) -> R<()> {
    let Some((_, def_body)) = definition(rec, expected)? else {
        return fwd("a Brain without the expected substrate role relation");
    };
    if def_body.get("substrate_role").and_then(Py::as_str) != Some(expected) {
        return fwd("a Brain whose substrate role relation has another name");
    }
    Ok(())
}

/// `corpus.write(kind=..., body=..., attributed_to=..., origin=..., written_by=...)`.
#[allow(clippy::too_many_arguments, reason = "mirrors Corpus.write")]
fn append_kind(
    rec: &mut Rec<'_, '_>,
    now: f64,
    new_id: &mut dyn FnMut(&str) -> String,
    kind: &str,
    body: Py,
    attributed_to: &str,
    origin: Option<&str>,
    written_by: &Option<String>,
) -> R<String> {
    let Some((version, def_body)) = definition(rec, kind)? else {
        return fwd("a Brain without that Kind definition");
    };
    if let Some(Py::List(allowed)) = def_body.get("fields")
        && let Py::Dict(items) = &body
    {
        for (key, _) in items {
            if !allowed.iter().any(|f| f.as_str() == Some(key.as_str())) {
                return fwd("a body field the Kind definition does not allow");
            }
        }
    }
    let id = new_id("ent");
    rec.tx.append_entry(&EntryRecord {
        id: id.clone(),
        family: "entry".into(),
        def_name: Some(kind.into()),
        def_version: Some(version),
        body,
        attributed_to: attributed_to.into(),
        written_by: written_by.clone(),
        recorded_at: now,
        origin: origin.map(str::to_owned),
        link_from: None,
        link_to: None,
        link_relation: None,
        link_relation_version: None,
    })?;
    Ok(id)
}

/// `corpus.establish(target, attributed_to=..., reason=..., written_by=...)`.
fn establish_entry(
    rec: &mut Rec<'_, '_>,
    now: f64,
    new_id: &mut dyn FnMut(&str) -> String,
    target: &str,
    attributed_to: &str,
    written_by: &Option<String>,
    reason: &str,
) -> R<String> {
    require_role_relation(rec, ESTABLISHES)?;
    let reason = if reason.is_empty() {
        "established"
    } else {
        reason
    };
    link_at(
        rec,
        now,
        new_id,
        target,
        target,
        ESTABLISHES,
        reason,
        attributed_to,
        written_by,
    )
}

/// `corpus.create_and_establish(kind=..., body=..., attributed_to=..., written_by=...)`.
fn create_and_establish(
    rec: &mut Rec<'_, '_>,
    now: f64,
    new_id: &mut dyn FnMut(&str) -> String,
    kind: &str,
    body: Py,
    attributed_to: &str,
    written_by: &Option<String>,
) -> R<String> {
    let id = append_kind(
        rec,
        now,
        new_id,
        kind,
        body,
        attributed_to,
        Some("human"),
        written_by,
    )?;
    establish_entry(
        rec,
        now,
        new_id,
        &id,
        attributed_to,
        written_by,
        "created directly",
    )?;
    Ok(id)
}

/// `cv._is_kind(entry_id, kind)`: a later version of a renamed Participant is not a Participant of
/// its own.
fn is_kind(rec: &mut Rec<'_, '_>, id: &str, kind: &str) -> R<bool> {
    let Some(row) = versions::entry_row(rec, id)? else {
        return Ok(false);
    };
    if row.family.as_deref() != Some("entry") || row.def_name.as_deref() != Some(kind) {
        return Ok(false);
    }
    if kind == PARTICIPANT {
        require_role_relation(rec, SUPERSEDES)?;
        if !links_from(rec, id, SUPERSEDES)?.is_empty() {
            return Ok(false);
        }
    }
    Ok(true)
}

/// `standing_many` for a list of ids inside the writer's transaction.
fn standings_map(
    rec: &mut Rec<'_, '_>,
    ids: &[Id],
) -> R<HashMap<Id, rules::Standing>> {
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    let mut scope = rec.scope();
    rules::standing_many(&mut scope, ids, None).map_err(|e| {
        Stop::Write(WriteError::Refused {
            detail: e.to_string(),
        })
    })
}

/// `cv._links_now(relation, frm=from)`: links of `relation` from `from` that nothing has ended
/// (`superseded_by` empty), in append order.
fn links_now(rec: &mut Rec<'_, '_>, from: &str, relation: &str) -> R<Vec<String>> {
    let raw = links_from(rec, from, relation)?;
    if raw.is_empty() {
        return Ok(Vec::new());
    }
    let ids: Vec<Id> = raw.iter().map(|(id, _)| Id(id.clone())).collect();
    let standing = standings_map(rec, &ids)?;
    Ok(raw
        .into_iter()
        .filter(|(id, _)| {
            standing
                .get(&Id(id.clone()))
                .is_none_or(|s| s.superseded_by.is_empty())
        })
        .map(|(id, _)| id)
        .collect())
}

// -- POST /api/personas ---------------------------------------------------------------------------

fn create_persona(
    rec: &mut Rec<'_, '_>,
    body: &Py,
    now: f64,
    new_id: &mut dyn FnMut(&str) -> String,
) -> R<Result<Decision, Decision>> {
    let name = stripped_or_empty(body, "name")?;
    let behaviour = stripped_or_empty(body, "behaviour")?;
    if name.is_empty() || behaviour.is_empty() {
        return Ok(Err(Decision::Answered(dict([(
            "error",
            Py::str("a Persona needs a name and a behaviour"),
        )]))));
    }
    let by = match attributed_field(rec, body.get("attributed_to"), "attributed_to")? {
        Ok(by) => by,
        Err(refusal) => return Ok(Err(Decision::Answered(refusal))),
    };
    let said_establish = match said_flag(body, "establish")? {
        Ok(flag) => flag,
        Err(refusal) => return Ok(Err(Decision::Answered(refusal))),
    };
    let said_propose = match said_flag(body, "propose")? {
        Ok(flag) => flag,
        Err(refusal) => return Ok(Err(Decision::Answered(refusal))),
    };
    if let (Some(est), Some(prop)) = (said_establish, said_propose)
        && est == prop
    {
        let both = if est { "both" } else { "neither" };
        return Ok(Err(Decision::Answered(dict([
            (
                "error",
                Py::str(format!(
                    "`establish` and `propose` contradict each other: this request asks for \
                     {both}. Send `establish: true` to establish the Persona, or leave \
                     `establish` out to record it as a proposal"
                )),
            ),
            (
                "establish",
                body.get("establish").cloned().unwrap_or(Py::None),
            ),
            ("propose", body.get("propose").cloned().unwrap_or(Py::None)),
        ]))));
    }
    let about = body
        .get("about")
        .cloned()
        .unwrap_or_else(|| Py::str(""));
    let written_by = Some(UNATTRIBUTED.to_owned());
    let entry_body = dict([
        ("name", Py::str(&name)),
        ("behaviour", Py::str(&behaviour)),
        ("about", about),
    ]);
    let pid = if said_establish != Some(true) {
        append_kind(
            rec,
            now,
            new_id,
            PERSONA,
            entry_body,
            &by,
            None,
            &written_by,
        )?
    } else {
        create_and_establish(rec, now, new_id, PERSONA, entry_body, &by, &written_by)?
    };
    let standing = versions::standing_py(rec, &pid)?;
    Ok(Ok(Decision::Answered(dict([
        ("persona", Py::str(pid)),
        ("name", Py::str(name)),
        ("standing", standing),
    ]))))
}

// -- POST /api/conversations/<id>/instructions ----------------------------------------------------

fn conversation_instruction(
    rec: &mut Rec<'_, '_>,
    cid: &str,
    body: &Py,
    now: f64,
    new_id: &mut dyn FnMut(&str) -> String,
) -> R<Result<Decision, Decision>> {
    if let Some(of) = crate::session_work::version_of(rec, cid)? {
        return Ok(Err(Decision::Answered(dict([
            (
                "error",
                Py::str(crate::session_work::version_words(cid, &of)),
            ),
            ("conversation", Py::str(cid)),
            ("version_of", Py::str(of)),
        ]))));
    }
    let text = stripped_or_empty(body, "text")?;
    if text.is_empty() {
        return Ok(Err(Decision::Answered(dict([(
            "error",
            Py::str("an instruction needs something to say"),
        )]))));
    }
    if rec.entry(cid)?.is_none() {
        return Ok(Err(Decision::Answered(dict([
            ("error", Py::str("no such conversation")),
            ("conversation", Py::str(cid)),
        ]))));
    }
    let said_establish = match said_flag(body, "establish")? {
        Ok(flag) => flag,
        Err(mut refusal) => {
            refusal.set("conversation", Py::str(cid));
            return Ok(Err(Decision::Answered(refusal)));
        }
    };
    let propose = said_establish != Some(true);
    let by = match attributed_field(rec, body.get("attributed_to"), "attributed_to")? {
        Ok(by) => by,
        Err(refusal) => return Ok(Err(Decision::Answered(refusal))),
    };
    if !propose
        && let Some(owner_id) = owner(rec)?
        && by != owner_id
    {
        let shown = py_str_repr(&by)?;
        return Ok(Err(Decision::Answered(dict([
            (
                "error",
                Py::str(format!(
                    "only the owner may establish: it confers standing, and this act names \
                     {shown}, who is not the owner. Propose it instead (leave out `establish`)"
                )),
            ),
            ("conversation", Py::str(cid)),
            ("attributed_to", Py::str(by)),
            ("owner", Py::str(owner_id)),
        ]))));
    }
    let about = body
        .get("about")
        .cloned()
        .unwrap_or_else(|| Py::str(""));
    let written_by = Some(UNATTRIBUTED.to_owned());
    let entry_body = dict([("text", Py::str(&text)), ("about", about)]);
    let eid = if propose {
        let eid = append_kind(
            rec,
            now,
            new_id,
            CONVERSATION_INSTRUCTION,
            entry_body,
            &by,
            None,
            &written_by,
        )?;
        link_at(
            rec,
            now,
            new_id,
            &eid,
            cid,
            SCOPED_TO,
            "proposed for this conversation",
            &by,
            &written_by,
        )?;
        eid
    } else {
        let eid = create_and_establish(
            rec,
            now,
            new_id,
            CONVERSATION_INSTRUCTION,
            entry_body,
            &by,
            &written_by,
        )?;
        link_at(
            rec,
            now,
            new_id,
            &eid,
            cid,
            SCOPED_TO,
            "applies in this conversation",
            &by,
            &written_by,
        )?;
        eid
    };
    let standing = versions::standing_py(rec, &eid)?;
    Ok(Ok(Decision::Answered(dict([
        ("entry", Py::str(eid)),
        ("governs", Py::Bool(!propose)),
        ("standing", standing),
    ]))))
}

// -- POST /api/participants/<id>/rename -----------------------------------------------------------

fn rename_participant(
    rec: &mut Rec<'_, '_>,
    pid: &str,
    body: &Py,
    now: f64,
    new_id: &mut dyn FnMut(&str) -> String,
) -> R<Result<Decision, Decision>> {
    let by = match attributed_field(rec, body.get("attributed_to"), "attributed_to")? {
        Ok(by) => by,
        Err(refusal) => return Ok(Err(Decision::Answered(refusal))),
    };
    let Some(owner_id) = owner(rec)? else {
        return Ok(Err(Decision::Answered(dict([
            (
                "error",
                Py::str(
                    "only the owner may rename a Participant, and this Brain has no owner yet; \
                     establish one first",
                ),
            ),
            ("participant", Py::str(pid)),
            ("attributed_to", Py::str(by)),
            ("owner", Py::None),
        ]))));
    };
    if by != owner_id {
        let shown = py_str_repr(&by)?;
        return Ok(Err(Decision::Answered(dict([
            (
                "error",
                Py::str(format!(
                    "only the owner may rename a Participant: this act names {shown}, who is not \
                     the owner"
                )),
            ),
            ("participant", Py::str(pid)),
            ("attributed_to", Py::str(by)),
            ("owner", Py::str(owner_id)),
        ]))));
    }
    let because = optional_str(body, "because")?;
    let mut alias = match body.get("alias") {
        Some(Py::Str(s)) => s.trim_matches(is_py_space).to_owned(),
        _ => String::new(),
    };
    if alias.trim_start_matches('@').is_empty() {
        return Ok(Err(Decision::Answered(dict([
            ("error", Py::str("a participant needs a name")),
            ("participant", Py::str(pid)),
        ]))));
    }
    require_role_relation(rec, SUPERSEDES)?;
    if !is_kind(rec, pid, PARTICIPANT)? {
        return Ok(Err(Decision::Answered(dict([
            (
                "error",
                Py::str(format!("{pid} is not a Participant in this record")),
            ),
            ("participant", Py::str(pid)),
        ]))));
    }
    let Some(line) = versions::line_of(rec, pid)? else {
        return fwd("a Participant with no lineage");
    };
    let Some(head_entry) = line.versions.last() else {
        return fwd("a Participant with no current version");
    };
    let head_id = head_entry.id.clone();
    let Some(head_row) = versions::entry_row(rec, &head_id)? else {
        return fwd("a Participant head row the record didn't give back");
    };
    let was = head_row.body.get("alias").cloned().unwrap_or(Py::None);
    if let Py::Str(was_str) = &was
        && was_str.starts_with('@')
        && !alias.starts_with('@')
    {
        alias = format!("@{alias}");
    }
    if was == Py::Str(alias.clone()) {
        return Ok(Err(Decision::Answered(dict([
            ("error", Py::str("that is already its name; nothing changed")),
            ("participant", Py::str(pid)),
            ("alias", Py::str(alias)),
        ]))));
    }
    if !alias.is_ascii() {
        return fwd("a non-ASCII Participant alias Python diagnoses");
    }
    let all = participants(rec)?;
    let key = alias_key(&alias);
    let mut taken = Vec::new();
    for p in &all {
        if p.id == pid {
            continue;
        }
        if !p.alias.is_ascii() {
            return fwd("an existing Participant alias whose case Python folds");
        }
        if alias_key(&p.alias) == key {
            taken.push(Py::str(&p.id));
        }
    }
    if !taken.is_empty() {
        return Ok(Err(Decision::Answered(dict([
            (
                "error",
                Py::str(format!("{alias} is already the name of another Participant")),
            ),
            ("participant", Py::str(pid)),
            ("alias", Py::str(alias)),
            ("taken_by", Py::List(taken)),
        ]))));
    }
    if let Some(mut refusal) = new_name_refusal_for(rec, &all, &alias, Some(pid))? {
        refusal.set("participant", Py::str(pid));
        return Ok(Err(Decision::Answered(refusal)));
    }
    let mut new_body = match &head_row.body {
        Py::Dict(_) => head_row.body.clone(),
        Py::None => Py::Dict(Vec::new()),
        _ => return fwd("a Participant body that is not a dict"),
    };
    new_body.set("alias", Py::str(&alias));
    let written_by = Some(UNATTRIBUTED.to_owned());
    let new = append_kind(
        rec,
        now,
        new_id,
        PARTICIPANT,
        new_body,
        &by,
        None,
        &written_by,
    )?;
    let established = if versions::standing_of(rec, &head_id)?.stands {
        Some(establish_entry(
            rec,
            now,
            new_id,
            &new,
            &by,
            &written_by,
            "the current alias of a Participant; a name is a label for somebody and approves \
             nothing",
        )?)
    } else {
        None
    };
    let link_reason = because.as_deref().unwrap_or("renamed");
    let link = link_at(
        rec,
        now,
        new_id,
        &new,
        &head_id,
        SUPERSEDES,
        link_reason,
        &by,
        &written_by,
    )?;
    let act = act_at(
        rec,
        now,
        new_id,
        &by,
        PARTICIPANT_RENAMED,
        None,
        None,
        None,
        because.as_deref().map_or(Py::None, Py::str),
        None,
        vec![Py::str(pid), Py::str(&head_id), Py::str(&new)],
        dict([
            ("participant", Py::str(pid)),
            ("alias", Py::str(&alias)),
            ("was", was.clone()),
            ("version", Py::str(&new)),
            ("replaces", Py::str(&head_id)),
            ("link", Py::str(&link)),
            (
                "established",
                established.as_deref().map_or(Py::None, Py::str),
            ),
        ]),
    )?;
    Ok(Ok(Decision::Answered(dict([
        ("ok", Py::Bool(true)),
        ("participant", Py::str(pid)),
        ("alias", Py::str(alias)),
        ("was", was),
        ("version", Py::str(new)),
        ("replaces", Py::str(head_id)),
        ("link", Py::str(link)),
        ("act", Py::str(act)),
    ]))))
}

// -- POST /api/participants/<id>/runtime-default --------------------------------------------------

struct RuntimeDecl {
    id: String,
    runtime: Py,
    at: f64,
}

/// Every standing `runtime-default` declaration for `pid`, in append order.
fn standing_runtime_defaults(rec: &mut Rec<'_, '_>, pid: &str) -> R<Vec<RuntimeDecl>> {
    let mut rows = Vec::new();
    let mut odd = false;
    rec.tx.query(RUNTIME_DEFAULTS, &[], &mut |row| {
        let Some(id) = text_col(row, 0)? else {
            odd = true;
            return Ok(Flow::Stop);
        };
        let Some(body) = text_col(row, 1)?.and_then(|raw| pyjson::loads(&raw)) else {
            odd = true;
            return Ok(Flow::Stop);
        };
        if body.get("participant").and_then(Py::as_str) != Some(pid) {
            return Ok(Flow::Continue);
        }
        let at = match row.value(2)? {
            Value::Real(x) => x,
            Value::Integer(n) => n as f64,
            Value::Null => 0.0,
            _ => {
                odd = true;
                return Ok(Flow::Stop);
            }
        };
        let runtime = body.get("runtime").cloned().unwrap_or(Py::None);
        rows.push(RuntimeDecl { id, runtime, at });
        Ok(Flow::Continue)
    })?;
    if odd {
        return fwd("a runtime-default row Python has to read");
    }
    let ids: Vec<Id> = rows.iter().map(|r| Id(r.id.clone())).collect();
    let standing = standings_map(rec, &ids)?;
    Ok(rows
        .into_iter()
        .filter(|r| standing.get(&Id(r.id.clone())).is_some_and(|s| s.stands))
        .collect())
}

fn runtime_default(
    rec: &mut Rec<'_, '_>,
    pid: &str,
    body: &Py,
    known: &[String],
    now: f64,
    new_id: &mut dyn FnMut(&str) -> String,
) -> R<Result<Decision, Decision>> {
    let by = match attributed_field(rec, body.get("attributed_to"), "attributed_to")? {
        Ok(by) => by,
        Err(refusal) => return Ok(Err(Decision::Answered(refusal))),
    };
    if !is_kind(rec, pid, PARTICIPANT)? {
        return Ok(Err(Decision::Answered(dict([(
            "error",
            Py::str(format!("{pid} is not a Participant")),
        )]))));
    }
    let runtime = optional_str(body, "runtime")?;
    if let Some(rt) = &runtime
        && !known.iter().any(|k| k == rt)
    {
        let rt_repr = py_str_repr(rt)?;
        let known_py = Py::List(known.iter().map(Py::str).collect());
        let Some(known_repr) = py_repr(&known_py) else {
            return fwd("a known-runtimes list whose repr Python words");
        };
        return Ok(Err(Decision::Answered(dict([
            (
                "error",
                Py::str(format!(
                    "{rt_repr} is not a runtime this Mentis knows; known: {known_repr}"
                )),
            ),
            ("known", known_py),
        ]))));
    }
    let because = match &runtime {
        Some(rt) => format!("declared {rt} as the default runtime"),
        None => "declared runtime-auto".to_owned(),
    };
    let written_by = Some(UNATTRIBUTED.to_owned());
    let before = standing_runtime_defaults(rec, pid)?;
    if !before.is_empty() {
        require_role_relation(rec, SUPERSEDES)?;
    }
    let eid = append_kind(
        rec,
        now,
        new_id,
        RUNTIME_DEFAULT,
        dict([
            ("participant", Py::str(pid)),
            ("runtime", runtime.as_deref().map_or(Py::None, Py::str)),
        ]),
        &by,
        None,
        &written_by,
    )?;
    establish_entry(rec, now, new_id, &eid, &by, &written_by, &because)?;
    for old in &before {
        link_at(
            rec,
            now,
            new_id,
            &eid,
            &old.id,
            SUPERSEDES,
            "replaced by a later declaration",
            &by,
            &written_by,
        )?;
    }
    // `_runtime_default(cv, pid)`: latest standing by `recorded_at`, first of equals (Python max).
    let after = standing_runtime_defaults(rec, pid)?;
    let mut best: Option<&RuntimeDecl> = None;
    for decl in &after {
        if best.is_none_or(|held| decl.at > held.at) {
            best = Some(decl);
        }
    }
    let mut out = dict([
        ("participant", Py::str(pid)),
        ("declaration", Py::str(eid)),
    ]);
    match best {
        None => {
            out.set("default_runtime", Py::None);
            out.set("runtime_mode", Py::str("undeclared"));
        }
        Some(d) => {
            let mode = if d.runtime.truthy() { "default" } else { "auto" };
            out.set("default_runtime", d.runtime.clone());
            out.set("runtime_mode", Py::str(mode));
            out.set("runtime_declaration", Py::str(&d.id));
        }
    }
    Ok(Ok(Decision::Answered(out)))
}

// -- POST /api/participants/<id>/designated-persona -----------------------------------------------

struct DesigLink {
    id: String,
    from: String,
    to: String,
    at: f64,
}

fn read_desig_links(
    rec: &mut Rec<'_, '_>,
    sql: &'static str,
    params: &[Param<'_>],
) -> R<Vec<DesigLink>> {
    let mut out = Vec::new();
    let mut odd = false;
    rec.tx.query(sql, params, &mut |row| {
        let (Some(id), Some(from), Some(to)) =
            (text_col(row, 0)?, text_col(row, 1)?, text_col(row, 2)?)
        else {
            odd = true;
            return Ok(Flow::Stop);
        };
        let at = match row.value(3)? {
            Value::Real(x) => x,
            Value::Integer(n) => n as f64,
            Value::Null => 0.0,
            _ => {
                odd = true;
                return Ok(Flow::Stop);
            }
        };
        out.push(DesigLink { id, from, to, at });
        Ok(Flow::Continue)
    })?;
    if odd {
        return fwd("a designation link Python has to read");
    }
    Ok(out)
}

/// `_designated_persona(cv, pid)` read inside the writer's transaction.
fn designated_persona_view(rec: &mut Rec<'_, '_>, pid: &str) -> R<Py> {
    const SEVERAL: &str = "several designations stand at once; which one applies is a decision \
         only a person can make";
    const UNHONOURED: &str = "the designated Persona is not established, or has been superseded, \
         so the designation cannot be honoured as it was made";
    const NONE_DESIGNATED: &str = "no Persona is designated for this Participant";

    let mut direct = read_desig_links(rec, DESIGNATED_AS_FROM, &[Param::Text(pid)])?;
    let direct_ids: Vec<Id> = direct.iter().map(|l| Id(l.id.clone())).collect();
    let direct_standing = standings_map(rec, &direct_ids)?;
    direct.retain(|l| {
        direct_standing
            .get(&Id(l.id.clone()))
            .is_some_and(|s| s.stands)
    });
    direct.sort_by(|a, b| a.at.total_cmp(&b.at));

    let (resolved, persona, source, why) = if direct.len() > 1 {
        (false, None, Some("designation"), Some(SEVERAL))
    } else if let [only] = direct.as_slice() {
        if versions::standing_of(rec, &only.to)?.stands {
            (true, Some(only.to.clone()), Some("designation"), None)
        } else {
            (false, None, Some("designation"), Some(UNHONOURED))
        }
    } else {
        let mut intake = read_desig_links(rec, INTAKE_LINKS, &[])?;
        let intake_ids: Vec<Id> = intake.iter().map(|l| Id(l.id.clone())).collect();
        let intake_standing = standings_map(rec, &intake_ids)?;
        intake.retain(|l| {
            intake_standing
                .get(&Id(l.id.clone()))
                .is_some_and(|s| s.stands)
        });
        match intake.as_slice() {
            [only] if only.from == pid && versions::standing_of(rec, &only.to)?.stands => {
                (true, Some(only.to.clone()), Some("intake"), None)
            }
            _ => (false, None, None, Some(NONE_DESIGNATED)),
        }
    };

    let name = match &persona {
        Some(persona_id) => match versions::entry_row(rec, persona_id)? {
            Some(row) => row.body.get("name").cloned().unwrap_or(Py::None),
            None => Py::None,
        },
        None => Py::None,
    };

    Ok(dict([
        ("resolved", Py::Bool(resolved)),
        ("persona", persona.map_or(Py::None, Py::Str)),
        ("name", name),
        ("source", source.map_or(Py::None, Py::str)),
        ("why", why.map_or(Py::None, Py::str)),
    ]))
}

fn designated_persona(
    rec: &mut Rec<'_, '_>,
    pid: &str,
    body: &Py,
    now: f64,
    new_id: &mut dyn FnMut(&str) -> String,
) -> R<Result<Decision, Decision>> {
    let by = match attributed_field(rec, body.get("attributed_to"), "attributed_to")? {
        Ok(by) => by,
        Err(refusal) => return Ok(Err(Decision::Answered(refusal))),
    };
    let Some(owner_id) = owner(rec)? else {
        return Ok(Err(Decision::Answered(dict([
            (
                "error",
                Py::str(
                    "only the owner may designate a Participant's Persona, and this Brain has no \
                     owner yet; establish one first",
                ),
            ),
            ("participant", Py::str(pid)),
            ("attributed_to", Py::str(by)),
            ("owner", Py::None),
        ]))));
    };
    if by != owner_id {
        let shown = py_str_repr(&by)?;
        return Ok(Err(Decision::Answered(dict([
            (
                "error",
                Py::str(format!(
                    "only the owner may designate a Participant's Persona: this act names \
                     {shown}, who is not the owner"
                )),
            ),
            ("participant", Py::str(pid)),
            ("attributed_to", Py::str(by)),
            ("owner", Py::str(owner_id)),
        ]))));
    }
    if !is_kind(rec, pid, PARTICIPANT)? {
        return Ok(Err(Decision::Answered(dict([(
            "error",
            Py::str(format!("{pid} is not a Participant")),
        )]))));
    }
    let persona = match body.get("persona") {
        None | Some(Py::None) => None,
        Some(Py::Str(s)) => {
            let trimmed = s.trim_matches(is_py_space);
            (!trimmed.is_empty()).then(|| trimmed.to_owned())
        }
        Some(_) => {
            return Ok(Err(Decision::Answered(dict([(
                "error",
                Py::str("persona is a Persona id, or null to end the designation"),
            )]))));
        }
    };
    let because = optional_str(body, "because")?;
    let written_by = Some(UNATTRIBUTED.to_owned());

    match persona {
        None => {
            let reason = because
                .as_deref()
                .unwrap_or("ended this Participant's designated Persona");
            let before = links_now(rec, pid, DESIGNATED_AS)?;
            if !before.is_empty() {
                require_role_relation(rec, SUPERSEDES)?;
            }
            let mut ended = Vec::with_capacity(before.len());
            for link_id in before {
                let record = append_kind(
                    rec,
                    now,
                    new_id,
                    DELETION,
                    dict([("reason", Py::str(reason))]),
                    &by,
                    None,
                    &written_by,
                )?;
                let sup = link_at(
                    rec,
                    now,
                    new_id,
                    &record,
                    &link_id,
                    SUPERSEDES,
                    reason,
                    &by,
                    &written_by,
                )?;
                ended.push(dict([
                    ("ends", Py::str(link_id)),
                    ("deletion", Py::str(record)),
                    ("link", Py::str(sup)),
                ]));
            }
            let view = designated_persona_view(rec, pid)?;
            Ok(Ok(Decision::Answered(dict([
                ("participant", Py::str(pid)),
                ("designation", Py::None),
                ("ended", Py::List(ended)),
                ("designated_persona", view),
            ]))))
        }
        Some(persona_id) => {
            if !is_kind(rec, &persona_id, PERSONA)? {
                return Ok(Err(Decision::Answered(dict([
                    ("error", Py::str(format!("{persona_id} is not a Persona"))),
                    ("participant", Py::str(pid)),
                    ("persona", Py::str(persona_id)),
                ]))));
            }
            if !versions::standing_of(rec, &persona_id)?.stands {
                return Ok(Err(Decision::Answered(dict([
                    (
                        "error",
                        Py::str(format!(
                            "the Persona {persona_id} does not stand: it is not established, or \
                             has been superseded"
                        )),
                    ),
                    ("participant", Py::str(pid)),
                    ("persona", Py::str(persona_id)),
                ]))));
            }
            let reason = because
                .as_deref()
                .unwrap_or("designated as this Participant's Persona");
            let before = links_now(rec, pid, DESIGNATED_AS)?;
            if !before.is_empty() {
                require_role_relation(rec, SUPERSEDES)?;
            }
            let link = link_at(
                rec,
                now,
                new_id,
                pid,
                &persona_id,
                DESIGNATED_AS,
                reason,
                &by,
                &written_by,
            )?;
            establish_entry(rec, now, new_id, &link, &by, &written_by, reason)?;
            for old in before {
                link_at(
                    rec,
                    now,
                    new_id,
                    &link,
                    &old,
                    SUPERSEDES,
                    "replaced by a later designation",
                    &by,
                    &written_by,
                )?;
            }
            let view = designated_persona_view(rec, pid)?;
            Ok(Ok(Decision::Answered(dict([
                ("participant", Py::str(pid)),
                ("designation", Py::str(link)),
                ("designated_persona", view),
            ]))))
        }
    }
}

// -- writer job entry -----------------------------------------------------------------------------

fn job(
    tx: &mut Txn<'_>,
    root: &std::path::Path,
    asked: &Asked,
    known_runtimes: &[String],
    now: f64,
    new_id: &mut dyn FnMut(&str) -> String,
) -> R<Result<Decision, Decision>> {
    let rec = &mut Rec::new(tx, root);
    match &asked.which {
        Which::PersonaCreate => create_persona(rec, &asked.body, now, new_id),
        Which::ConversationInstruction(cid) => {
            conversation_instruction(rec, cid, &asked.body, now, new_id)
        }
        Which::ParticipantRename(pid) => rename_participant(rec, pid, &asked.body, now, new_id),
        Which::ParticipantRuntimeDefault(pid) => {
            runtime_default(rec, pid, &asked.body, known_runtimes, now, new_id)
        }
        Which::ParticipantDesignatedPersona(pid) => {
            designated_persona(rec, pid, &asked.body, now, new_id)
        }
    }
}

/// Run one writer job; refusals and forwards roll back and return cleanly.
pub fn run(
    writer: &Writer,
    asked: Asked,
    known_runtimes: Vec<String>,
    root: PathBuf,
    now: f64,
    mut new_id: Box<dyn FnMut(&str) -> String + Send>,
) -> Result<Decision, WriteError> {
    let rolled_back: Arc<Mutex<Option<Decision>>> = Arc::default();
    let said = rolled_back.clone();
    let ran = writer.run(move |tx| {
        let undone = match job(tx, &root, &asked, &known_runtimes, now, &mut *new_id) {
            Ok(Ok(done)) => return Ok(done),
            Ok(Err(refused)) => refused,
            Err(Stop::Forward(why)) => Decision::Forward(why),
            Err(Stop::Write(error)) => return Err(error),
        };
        *said.lock().unwrap_or_else(PoisonError::into_inner) = Some(undone);
        Err(WriteError::Refused {
            detail: "persona writes: nothing to write".into(),
        })
    });
    match rolled_back
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .take()
    {
        Some(decision) => Ok(decision),
        None => ran,
    }
}
