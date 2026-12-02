//! `POST /api/worker/session` on the M2 writer (M3, `MENTIS_RUST_WRITES=session_grant`): a
//! hand-started session's grant, issued and renewed as `web._routes` does, in one writer job.
//!
//! **What it answers.** A session that asks as its runtime and host's default Participant
//! (`session_identity.resolve` with no `participant`), creating it on first use exactly as Python
//! does, is not the owner, and is bindable (`bindable_problem` says nothing), under a runtime Mentis
//! names or a label it accepts. A renewal (`continues`) of an execution this record shows that
//! Participant starting on that runtime and never ending.
//!
//! **Read from the record inside the job, never from the mirror**: who the Participant is (every
//! Participant, renamed ones presented), the owner, every one of `bindable_problem`'s reasons and
//! the renewal's history, at the writer's position. Every read is by an indexed column
//! ([`STATEMENTS`], planned by `tests/door_query_plans.rs`).
//!
//! **Python holds the grant before the session is told it.** The job writes the session's act,
//! then asks Python to hold the grant (`World::adopt`, `Authority.adopt_session`) before the job
//! commits: an op still answered in Python honours a grant issued here. Python refuses one it
//! would not have minted as asked (an execution a live grant holds, another corpus, a host this
//! front defaulted that isn't Python's); then the job forwards, nothing written. A grant Python
//! took whose job did not commit is given back by the door (`/drop`).
//!
//! **Forwarded, decided before anything is written** (the job rolls back): a Participant asked by
//! name, a default whose former alias must be refused or that `bindable_problem` might refuse for
//! any reason (each one Python's to word, the next default `-2` Python's to take), a
//! reserved or unspellable alias, a renewal the record doesn't show, a runtime only MARS might
//! name, and any text whose whitespace or case Python and Rust might read apart.

use mentis_ops::rules::permitted as rules;
use mentis_record::pyjson::{self, Py};
use mentis_record::write::{ActRecord, EntryRecord, Txn, WriteError};
use mentis_record::{Flow, Param};
use serde_json::{Map, Value};

use crate::artifacts::{Act, R, Rec, fwd, json_col, text_col};
use crate::leases::{Answer, Forward};

/// `worker.SESSION_SCOPE`.
pub const SESSION_SCOPE: &str = "manual-session";
/// `session_identity.ABOUT` and `WRITTEN_BY`.
const ABOUT: &str = "an independently launched CLI agent";
const WRITTEN_BY: &str = "mentis/manual-session";
const STARTED: &str = "manual-session-started";
const RENEWED: &str = "manual-session-renewed";
const ENDED: &str = "manual-session-ended";
/// `runtime_names.RUNTIMES`' kinds: what `set(RUNTIMES)` holds.
const RUNTIMES: [&str; 3] = ["claude", "codex", "antigravity"];
/// `participant_names.reserved_names()`: every name a registered runtime goes by, then the model
/// families.
const RESERVED: [&str; 8] = [
    "claude",
    "claude code",
    "codex",
    "codex cli",
    "antigravity",
    "agy",
    "gemini",
    "gpt",
];

// -- the statements ------------------------------------------------------------------------------

/// `entries_of_kind("participant")`, in append order (its node entries are kept by the caller).
const PARTICIPANTS: &str = "SELECT id, family, link_from, body FROM entry \
     WHERE def_name = 'participant' ORDER BY seq";
/// `links(relation=supersedes, frm_any=ids)`: the later versions among these.
const LATER: &str = "SELECT link_from FROM entry WHERE link_relation = 'supersedes' \
     AND link_from IN (SELECT value FROM json_each(?1))";
/// `links(relation=supersedes, to_any=ids)`: those with a later version or a deletion.
pub(crate) const RENAMED: &str = "SELECT link_to FROM entry WHERE link_relation = 'supersedes' \
     AND link_to IN (SELECT value FROM json_each(?1))";
/// A dispatched run as this Participant (`bindable_problem`'s `execution-started`), read by its
/// actor (`+act` keeps the planner off the act index, whose run grows with the Brain).
const RAN_AS: &str =
    "SELECT 1 FROM operational WHERE actor = ?1 AND +act = 'execution-started' LIMIT 1";
/// An act of this Participant in an execution none of its sessions started.
const FOREIGN: &str = "SELECT 1 FROM operational AS a WHERE a.actor = ?1 \
     AND a.execution IS NOT NULL AND a.execution <> '' AND NOT EXISTS (SELECT 1 FROM operational \
     AS s WHERE s.execution = a.execution AND s.actor = ?1 \
     AND s.act IN ('manual-session-started', 'manual-session-renewed')) LIMIT 1";
/// A `runtime-default` declaration naming this Participant, standing or not.
const DEFAULTED: &str = "SELECT 1 FROM entry WHERE def_name = 'runtime-default' \
     AND family = 'entry' AND json_extract(body, '$.participant') = ?1 LIMIT 1";
/// A designation from this Participant (`designated-as`, `carries-intake`), standing or not.
const DESIGNATED: &str = "SELECT 1 FROM entry WHERE link_from = ?1 \
     AND link_relation IN ('designated-as', 'carries-intake') LIMIT 1";
/// Where the reference index stands, and where the record does: the index answers "which acts
/// name this in their `about`" only when it has caught up with every act.
const REF_MARK: &str = "SELECT op_seq FROM ref_index_mark WHERE one = 1";
const OP_TOP: &str = "SELECT max(seq) FROM operational";
/// The expectations and assignments naming this in their `about` (`act_refs`' `act:<act>`).
const REFS_TO: &str = "SELECT src, kind FROM ref_index WHERE target = ?1 \
     AND kind IN ('act:expectation-recorded', 'act:expectation-assigned') ORDER BY src";
/// `operational(act="expectation-recorded", about=pid)`, before the exact check: where the
/// reference index is behind.
const EXPECTED_OF: &str = "SELECT id, actor, about FROM operational \
     WHERE act = 'expectation-recorded' AND instr(about, ?1) > 0 ORDER BY seq";
/// `operational(act="expectation-assigned", about=pid)`, before the exact check.
const ASSIGNED_TO: &str = "SELECT caused_by, about FROM operational \
     WHERE act = 'expectation-assigned' AND instr(about, ?1) > 0 ORDER BY seq";
/// `history(execution=continues)`: what a renewal is judged by.
const OF_EXECUTION: &str =
    "SELECT act, actor, runtime FROM operational WHERE execution = ?1 ORDER BY seq";

/// Every statement this module runs itself (the rest are `artifacts::STATEMENTS`, `turns::OWNER`
/// and `mentis-rules`' presented-version reads).
pub const STATEMENTS: [&str; 13] = [
    PARTICIPANTS,
    REF_MARK,
    OP_TOP,
    REFS_TO,
    LATER,
    RENAMED,
    RAN_AS,
    FOREIGN,
    DEFAULTED,
    DESIGNATED,
    EXPECTED_OF,
    ASSIGNED_TO,
    OF_EXECUTION,
];

// -- the request -----------------------------------------------------------------------------------

/// What a session asked for, read before the job. Anything this can't read as Python would
/// forwards ([`asked`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Asked {
    /// Stripped, and a runtime Mentis names or a label it accepts.
    pub runtime: String,
    /// The host the session claimed, stripped; `None` when it claimed none.
    pub host: Option<String>,
    /// The execution a renewal continues.
    pub continues: Option<String>,
    /// The corpus it named, if any (Python resolves it: [`Adoption::corpus`]).
    pub corpus: Option<String>,
}

/// What Python's `str.strip()` strips, read only of ASCII text (everything else forwards).
fn py_strip(text: &str) -> &str {
    text.trim_matches(|c: char| {
        matches!(
            c,
            ' ' | '\t' | '\n' | '\r' | '\x0b' | '\x0c' | '\x1c'..='\x1f'
        )
    })
}

/// `str(payload.get(name) or "").strip() or None`, for text Python and Rust read alike.
fn field(payload: &Map<String, Value>, name: &str) -> Result<Option<String>, &'static str> {
    match payload.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Bool(false)) => Ok(None),
        Some(Value::String(s)) if s.is_ascii() => {
            let s = py_strip(s);
            Ok((!s.is_empty()).then(|| s.to_owned()))
        }
        Some(Value::String(_)) => Err("text outside ASCII"),
        Some(_) => Err("a value `str()` would spell"),
    }
}

/// The request, or why it forwards. A body Python reads otherwise (`json.loads` takes more than
/// `serde_json`), a named Participant, and a runtime only MARS might name all forward.
pub fn asked(body: &[u8]) -> Result<Asked, &'static str> {
    let Ok(Value::Object(payload)) = serde_json::from_slice::<Value>(body) else {
        return Err("json");
    };
    if field(&payload, "participant")?.is_some() {
        return Err("a Participant asked by name");
    }
    let runtime = field(&payload, "runtime")?.ok_or("no runtime")?;
    if !RUNTIMES.contains(&runtime.as_str()) && label_problem(&runtime) {
        return Err("a runtime only Python can judge");
    }
    let corpus = match payload.get("corpus") {
        None | Some(Value::Null) => None,
        Some(Value::String(c)) if c.is_empty() => None,
        Some(Value::String(c)) => Some(c.clone()),
        Some(_) => return Err("corpus"),
    };
    Ok(Asked {
        runtime,
        host: field(&payload, "host")?,
        continues: field(&payload, "continues")?,
        corpus,
    })
}

/// `session_label_problem(label) is not None`, for ASCII text.
fn label_problem(label: &str) -> bool {
    label.is_empty() || label.starts_with('@') || alias_problem(label) || reserved(label)
}

/// `participant_names.alias_problem(alias) is not None`: after a leading `@`, an ASCII letter,
/// then letters, digits, `-` and `_`.
pub(crate) fn alias_problem(alias: &str) -> bool {
    let bare = alias.strip_prefix('@').unwrap_or(alias);
    let mut chars = bare.chars();
    !(chars.next().is_some_and(|c| c.is_ascii_alphabetic())
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-'))
}

/// `participant_names.fold`, for ASCII text.
fn fold(name: &str) -> String {
    let kept: String = name
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| match c.to_ascii_lowercase() {
            '1' | 'i' => 'l',
            '0' => 'o',
            c => c,
        })
        .collect();
    kept.replace("rn", "m").replace("cl", "d")
}

/// `participant_names.reserved_as(alias) is not None`.
pub(crate) fn reserved(alias: &str) -> bool {
    reserved_as(alias).is_some()
}

/// `participant_names.reserved_as(alias)`: the reserved name this alias matches.
pub(crate) fn reserved_as(alias: &str) -> Option<&'static str> {
    let f = fold(alias);
    if f.is_empty() {
        return None;
    }
    RESERVED.iter().find(|n| fold(n) == f).copied()
}

/// `session_identity._HOST_OK.sub("-", text)`: every run of anything but ASCII letters, digits,
/// `_` and `-` is one `-`.
fn host_ok(text: &str) -> String {
    let mut out = String::new();
    let mut run = false;
    for c in text.chars() {
        if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
            out.push(c);
            run = false;
        } else if !run {
            out.push('-');
            run = true;
        }
    }
    out
}

/// `session_identity.host_label(host)`, `gethostname` being this machine's when none is claimed.
pub fn host_label(host: &str) -> String {
    let label = host_ok(host.trim());
    let label = label.trim_matches(|c| c == '-' || c == '_');
    let label = if label.is_empty() { "host" } else { label };
    label.chars().take(40).collect()
}

/// `session_identity.runtime_label(runtime)`, for ASCII text.
fn runtime_label(runtime: &str) -> String {
    let text = host_ok(py_strip(runtime));
    let text = text.trim_matches(|c| c == '-' || c == '_');
    let mut chars = text.chars();
    match chars.next() {
        None => "Session".to_owned(),
        Some(first) => first.to_ascii_uppercase().to_string() + chars.as_str(),
    }
}

/// `session_identity.default_alias(runtime, host)`, of a host already labelled.
fn default_alias(runtime: &str, host: &str) -> String {
    format!("@{}-CLI-{}", runtime_label(runtime), host)
}

// -- the job ---------------------------------------------------------------------------------------

/// What Python is asked to hold (`Authority.adopt_session`), with what it checks first.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Adoption {
    pub token: String,
    pub execution: String,
    pub participant: String,
    pub runtime: String,
    pub host: String,
    /// Whether the session claimed no host, so this front named it: Python checks it names
    /// itself so.
    pub host_defaulted: bool,
    /// The corpus the session named, for Python to resolve against its own.
    pub corpus: Option<String>,
}

/// What the job needs from outside the record.
pub struct World<'a> {
    pub now: f64,
    /// `_new_id(prefix)`.
    pub new_id: &'a mut dyn FnMut(&str) -> String,
    /// `secrets.token_urlsafe(32)`.
    pub token: &'a mut dyn FnMut() -> String,
    /// `str(uuid.uuid4())`.
    pub uuid4: &'a mut dyn FnMut() -> String,
    /// `socket.gethostname()`, or `None` where it can't be read.
    pub hostname: &'a dyn Fn() -> Option<String>,
    /// Python holds the grant, or says why not (then the job forwards).
    pub adopt: &'a mut dyn FnMut(&Adoption) -> Result<(), &'static str>,
}

/// One Participant as `all_participants` gives it: its id and its current alias.
pub(crate) struct Named {
    pub(crate) id: String,
    pub(crate) alias: String,
}

fn ids_json(ids: &[String]) -> String {
    Value::Array(ids.iter().cloned().map(Value::String).collect()).to_string()
}

/// `cv.all_participants()`: every Participant node in append order, a later version left out and
/// a renamed one presented. A body that holds no text alias forwards.
pub(crate) fn participants(rec: &mut Rec<'_, '_>) -> R<Vec<Named>> {
    let mut rows: Vec<(String, Py)> = Vec::new();
    let mut odd = false;
    rec.tx.query(PARTICIPANTS, &[], &mut |row| {
        let (Some(id), family, from) = (text_col(row, 0)?, text_col(row, 1)?, text_col(row, 2)?)
        else {
            odd = true;
            return Ok(Flow::Stop);
        };
        if family.as_deref() != Some("entry") || from.is_some() {
            return Ok(Flow::Continue);
        }
        match json_col(row, 3)? {
            Some(body) => rows.push((id, body)),
            None => odd = true,
        }
        Ok(if odd { Flow::Stop } else { Flow::Continue })
    })?;
    if odd {
        return fwd("a Participant this can't read");
    }
    let ids: Vec<String> = rows.iter().map(|(id, _)| id.clone()).collect();
    let set = ids_json(&ids);
    let mut later = std::collections::HashSet::new();
    let mut renamed = std::collections::HashSet::new();
    if !ids.is_empty() {
        rec.tx.query(LATER, &[Param::Text(&set)], &mut |row| {
            if let Some(f) = text_col(row, 0)? {
                later.insert(f);
            }
            Ok(Flow::Continue)
        })?;
        rec.tx.query(RENAMED, &[Param::Text(&set)], &mut |row| {
            if let Some(t) = text_col(row, 0)? {
                renamed.insert(t);
            }
            Ok(Flow::Continue)
        })?;
    }
    let mut out = Vec::new();
    for (id, body) in rows {
        if later.contains(&id) {
            continue;
        }
        let body = if renamed.contains(&id) {
            match rec.presented_body(&id)? {
                Some(b) => b,
                None => return fwd("a renamed Participant this can't present"),
            }
        } else {
            body
        };
        match body.get("alias") {
            Some(Py::Str(alias)) => out.push(Named {
                id,
                alias: alias.clone(),
            }),
            _ => return fwd("a Participant with no text alias"),
        }
    }
    Ok(out)
}

fn any(rec: &mut Rec<'_, '_>, sql: &'static str, key: &str) -> R<bool> {
    let mut found = false;
    rec.tx.query(sql, &[Param::Text(key)], &mut |_| {
        found = true;
        Ok(Flow::Stop)
    })?;
    Ok(found)
}

/// `about` as stored, when it is a list of text; anything else forwards.
fn about_of(about: Py) -> R<Vec<String>> {
    match about {
        Py::None => Ok(Vec::new()),
        Py::List(items) => items
            .into_iter()
            .map(|i| match i {
                Py::Str(s) => Ok(s),
                _ => fwd("an act whose `about` isn't text"),
            })
            .collect(),
        _ => fwd("an act whose `about` isn't a list"),
    }
}

/// Whether the reference index holds every act (its mark at the record's last act).
fn index_current(rec: &mut Rec<'_, '_>) -> R<bool> {
    let (mut mark, mut top) = (None, None);
    rec.tx.query(REF_MARK, &[], &mut |row| {
        mark = row.value(0)?.integer();
        Ok(Flow::Stop)
    })?;
    rec.tx.query(OP_TOP, &[], &mut |row| {
        top = row.value(0)?.integer();
        Ok(Flow::Stop)
    })?;
    Ok(matches!((mark, top), (Some(m), Some(t)) if m >= t) || (mark.is_some() && top.is_none()))
}

/// `session_identity._carries_for_another(cv, pid)`: an expectation somebody else recorded that
/// `pid` carries now, by `_carriers`' rule (the latest assignment's `about[0]`, else its own).
fn carries_for_another(rec: &mut Rec<'_, '_>, pid: &str) -> R<bool> {
    let quoted = Value::String(pid.to_owned()).to_string();
    let mut rows: Vec<(String, Option<String>, Py)> = Vec::new();
    let mut parents: Vec<(Option<String>, Py)> = Vec::new();
    let mut odd = false;
    if index_current(rec)? {
        // By the reference index: what names `pid`, read by `pid`.
        let mut refs: Vec<(String, String)> = Vec::new();
        rec.tx.query(REFS_TO, &[Param::Text(pid)], &mut |row| {
            if let (Some(src), Some(kind)) = (text_col(row, 0)?, text_col(row, 1)?) {
                refs.push((src, kind));
            }
            Ok(Flow::Continue)
        })?;
        for (src, kind) in refs {
            let Some(a) = rec.act(Some(&src))? else {
                return fwd("a reference to an act that isn't there");
            };
            if kind == "act:expectation-recorded" && a.is(crate::turns::EXPECTATION) {
                rows.push((a.id.clone(), a.actor.clone(), a.about.clone()));
            } else if kind == "act:expectation-assigned" && a.is("expectation-assigned") {
                parents.push((a.caused_by.clone(), a.about.clone()));
            }
        }
    } else {
        rec.tx
            .query(EXPECTED_OF, &[Param::Text(&quoted)], &mut |row| {
                let (Some(id), Some(about)) = (text_col(row, 0)?, json_col(row, 2)?) else {
                    odd = true;
                    return Ok(Flow::Stop);
                };
                rows.push((id, text_col(row, 1)?, about));
                Ok(Flow::Continue)
            })?;
        rec.tx
            .query(ASSIGNED_TO, &[Param::Text(&quoted)], &mut |row| {
                let Some(about) = json_col(row, 1)? else {
                    odd = true;
                    return Ok(Flow::Stop);
                };
                parents.push((text_col(row, 0)?, about));
                Ok(Flow::Continue)
            })?;
    }
    if odd {
        return fwd("an act this can't read");
    }
    let mut candidates: Vec<Act> = Vec::new();
    for (id, _, about) in rows {
        if about_of(about)?.iter().any(|a| a == pid)
            && let Some(e) = rec.expectation(Some(&id))?
        {
            candidates.push(e);
        }
    }
    for (parent, about) in parents {
        if !about_of(about)?.iter().any(|a| a == pid) {
            continue;
        }
        let Some(parent) = parent.filter(|p| !p.is_empty()) else {
            continue;
        };
        if candidates.iter().any(|c| c.id == parent) {
            continue;
        }
        if let Some(e) = rec.expectation(Some(&parent))? {
            candidates.push(e);
        }
    }
    for e in candidates {
        if e.actor.as_deref().is_none_or(|a| a == pid) {
            continue;
        }
        let mut assigned: Vec<Act> = rec
            .children(&e.id)?
            .into_iter()
            .filter(|a| a.is("expectation-assigned") && a.about.truthy())
            .collect();
        // `sorted(..., key=at)`: stable, so equal times keep write order.
        assigned.sort_by(|x, y| x.at.partial_cmp(&y.at).unwrap_or(std::cmp::Ordering::Equal));
        if assigned.iter().any(|a| a.at.is_nan()) {
            return fwd("an assignment whose `at` isn't a number");
        }
        let carrier = match assigned.last() {
            Some(a) => a.about_first()?.cloned(),
            None => e.about_first()?.cloned(),
        };
        if carrier.as_ref().and_then(Py::as_str) == Some(pid) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Whether `bindable_problem(cv, pid)` is certainly None. Every reason it gives is the record's:
/// the entry this route wrote, nothing but its own sessions acting as it, no default runtime, no
/// Persona or intake designation, no work of somebody else's that it carries. A reason that
/// would refuse, or one only Python reads whole, forwards.
fn bindable(rec: &mut Rec<'_, '_>, pid: &str) -> R<()> {
    let Some(entry) = rec.entry(pid)? else {
        return fwd("a default that is not an entry");
    };
    let about = match entry.body.get("about") {
        Some(Py::Str(a)) => a.as_str(),
        _ => "",
    };
    if !about.starts_with(ABOUT) || entry.written_by.as_deref() != Some(WRITTEN_BY) {
        return fwd("a default not created for CLI sessions");
    }
    if any(rec, RAN_AS, pid)? || any(rec, FOREIGN, pid)? {
        return fwd("a default that has acted outside its sessions");
    }
    if any(rec, DEFAULTED, pid)? {
        return fwd("a default with a runtime declared");
    }
    if any(rec, DESIGNATED, pid)? {
        return fwd("a default with a designation");
    }
    if carries_for_another(rec, pid)? {
        return fwd("a default carrying somebody else's work");
    }
    Ok(())
}

/// `session_identity.resolve(cv, runtime=..., host=..., participant=None)`, where it resolves to
/// an existing default without walking past it.
fn resolve(
    rec: &mut Rec<'_, '_>,
    alias: &str,
    runtime: &str,
    host: &str,
    world: &mut World<'_>,
) -> R<String> {
    let everyone = participants(rec)?;
    let exact = everyone
        .iter()
        .find(|p| p.alias == alias)
        .map(|p| p.id.clone());
    let pid = match exact {
        Some(pid) => pid,
        None => {
            // `str(alias).lower() == alias.lower()`: Python's `lower` of text outside ASCII is
            // its own.
            if everyone.iter().any(|p| !p.alias.is_ascii()) {
                return fwd("a Participant alias outside ASCII");
            }
            let lower = alias.to_ascii_lowercase();
            match everyone
                .iter()
                .find(|p| p.alias.to_ascii_lowercase() == lower)
            {
                Some(p) => p.id.clone(),
                None => {
                    // `resolve_participant` refuses a former alias before it creates. Python owns
                    // the exact refusal words; importantly, Rust must not create a second identity.
                    if crate::add_participant::former(rec, &everyone, alias)?.is_some() {
                        return fwd("a former default Participant alias");
                    }
                    let Some((version, _)) = crate::turns::definition(rec, "participant")? else {
                        return fwd("a Brain without the Participant Kind");
                    };
                    let pid = (world.new_id)("ent");
                    let written_by = Some(WRITTEN_BY.to_owned());
                    let about = format!(
                        "{ABOUT}: {} CLI · {host}. Created on first use; each session is its own execution.",
                        runtime_label(runtime)
                    );
                    rec.tx.append_entry(&EntryRecord {
                        id: pid.clone(),
                        family: "entry".into(),
                        def_name: Some("participant".into()),
                        def_version: Some(version),
                        body: pyjson::dict([("alias", Py::str(alias)), ("about", Py::str(about))]),
                        attributed_to: "human".into(),
                        written_by: written_by.clone(),
                        recorded_at: world.now,
                        origin: Some("human".into()),
                        link_from: None,
                        link_to: None,
                        link_relation: None,
                        link_relation_version: None,
                    })?;
                    crate::turns::link_at(
                        rec,
                        world.now,
                        world.new_id,
                        &pid,
                        &pid,
                        "establishes",
                        "created directly",
                        "human",
                        &written_by,
                    )?;
                    pid
                }
            }
        }
    };
    if crate::turns::owner(rec)?.as_deref() == Some(pid.as_str()) {
        return fwd("the owner's Participant as a default");
    }
    bindable(rec, &pid)?;
    // `refuse_reserved(pid)`: its current alias, spelled as a name may be and not a runtime's.
    let now = crate::contribute::alias(rec, &pid)?;
    if !now.is_ascii() || alias_problem(&now) || reserved(&now) {
        return fwd("an alias the owner must rename");
    }
    Ok(pid)
}

/// The renewal's check: an execution this record shows `pid` starting on `runtime`, never ended.
/// (Whether a live grant holds it is Python's table's, asked by `adopt`.)
fn renewable(rec: &mut Rec<'_, '_>, execution: &str, pid: &str, runtime: &str) -> R<()> {
    let (mut started, mut ended) = (false, false);
    rec.tx
        .query(OF_EXECUTION, &[Param::Text(execution)], &mut |row| {
            let act = text_col(row, 0)?;
            if act.as_deref() == Some(STARTED)
                && text_col(row, 1)?.as_deref() == Some(pid)
                && text_col(row, 2)?.as_deref() == Some(runtime)
            {
                started = true;
            }
            if act.as_deref() == Some(ENDED) {
                ended = true;
            }
            Ok(Flow::Continue)
        })?;
    if !started || ended {
        return fwd("a renewal Python refuses");
    }
    Ok(())
}

fn run(rec: &mut Rec<'_, '_>, asked: &Asked, world: &mut World<'_>) -> R<Answer> {
    let host_defaulted = asked.host.is_none();
    let claimed = match &asked.host {
        Some(h) => h.clone(),
        None => match (world.hostname)() {
            Some(h) if !h.trim().is_empty() => h,
            Some(_) => "host".to_owned(),
            None => return fwd("a hostname this can't read"),
        },
    };
    let host = host_label(&claimed);
    let alias = default_alias(&asked.runtime, &host);
    let pid = resolve(rec, &alias, &asked.runtime, &host, world)?;
    if let Some(c) = &asked.continues {
        renewable(rec, c, &pid, &asked.runtime)?;
    }
    let token = (world.token)();
    let execution = asked.continues.clone().unwrap_or_else(|| (world.uuid4)());
    let act = if asked.continues.is_some() {
        RENEWED
    } else {
        STARTED
    };
    let id = (world.new_id)("opr");
    rec.tx.append_act(&ActRecord {
        id,
        at: world.now,
        actor: pid.clone(),
        act: act.into(),
        conversation: None,
        turn: None,
        execution: Some(execution.clone()),
        runtime: Some(asked.runtime.clone()),
        because: None,
        caused_by: None,
        about: Some(Py::List(Vec::new())),
        detail: Some(pyjson::dict([
            ("scope", Py::str(SESSION_SCOPE)),
            ("host_claimed", Py::str(&host)),
        ])),
    })?;
    let alias_now = crate::contribute::alias(rec, &pid)?;
    let adoption = Adoption {
        token: token.clone(),
        execution: execution.clone(),
        participant: pid.clone(),
        runtime: asked.runtime.clone(),
        host: host.clone(),
        host_defaulted,
        corpus: asked.corpus.clone(),
    };
    if let Err(why) = (world.adopt)(&adoption) {
        return fwd(why);
    }
    let permits = rules::permitted(Some(SESSION_SCOPE), None)
        .into_iter()
        .map(Py::str)
        .collect();
    Ok(Answer {
        status: 200,
        body: pyjson::dict([
            ("grant", Py::str(token)),
            ("execution", Py::str(execution)),
            ("participant", Py::str(pid)),
            ("alias", Py::str(alias_now)),
            ("host", Py::str(host)),
            ("runtime", Py::str(&asked.runtime)),
            ("scope", Py::str(SESSION_SCOPE)),
            ("permits", Py::List(permits)),
        ]),
    })
}

fn decide(
    tx: &mut Txn<'_>,
    asked: &Asked,
    world: &mut World<'_>,
) -> Result<Result<Answer, Forward>, WriteError> {
    let mut rec = Rec::new(tx, std::path::Path::new(""));
    match run(&mut rec, asked, world) {
        Ok(answer) => Ok(Ok(answer)),
        Err(crate::artifacts::Stop::Forward(why)) => Ok(Err(Forward(why))),
        Err(crate::artifacts::Stop::Write(e)) => Err(e),
    }
}

/// One session grant as the door answers it: the writer job. **A forward is the job's error**
/// (`leases::rolled_back`), so nothing of it is committed.
pub fn job(tx: &mut Txn<'_>, asked: &Asked, world: &mut World<'_>) -> Result<Answer, WriteError> {
    crate::leases::rolled_back(decide(tx, asked, world))
}

pub use crate::leases::forwarded;

/// The session a grant being ended was issued to (`authority.end_session`'s grant).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ending {
    pub execution: String,
    pub participant: String,
    pub runtime: String,
}

/// `POST /api/worker/session/end` for a grant this front holds, in one writer job: the session's
/// `manual-session-ended`, then the release of every lease it holds outside a run
/// (`leases.end_session`), and `{"ok": true, "ended": execution}`. Python records the two in two
/// transactions; here they commit together. The grant itself is the door's to retire
/// (`NativeGrants::ending_session`), and it stops admitting calls before this runs, as Python
/// drops it before it records the end.
pub fn end_job(
    tx: &mut Txn<'_>,
    ending: &Ending,
    now: f64,
    new_id: &mut dyn FnMut(&str) -> String,
) -> Result<Answer, WriteError> {
    tx.append_act(&ActRecord {
        id: new_id("opr"),
        at: now,
        actor: ending.participant.clone(),
        act: ENDED.into(),
        conversation: None,
        turn: None,
        execution: Some(ending.execution.clone()),
        runtime: Some(ending.runtime.clone()),
        because: None,
        caused_by: None,
        about: None,
        detail: None,
    })?;
    let mut lease_id = || new_id("opr");
    crate::leases::end_session(tx, &ending.execution, now, &mut lease_id)?;
    Ok(Answer {
        status: 200,
        body: pyjson::dict([
            ("ok", Py::Bool(true)),
            ("ended", Py::str(&ending.execution)),
        ]),
    })
}

// -- what the door's world is made of --------------------------------------------------------------

/// `secrets.token_urlsafe(32)`: 32 bytes from the OS, URL-safe base64 with no padding.
pub fn token() -> std::io::Result<String> {
    let mut bytes = [0u8; 32];
    os::random(&mut bytes)?;
    Ok(urlsafe_base64(&bytes))
}

/// `str(uuid.uuid4())`: 16 bytes from the OS, version 4, RFC 4122 variant.
pub fn uuid4() -> std::io::Result<String> {
    let mut b = [0u8; 16];
    os::random(&mut b)?;
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let h: String = b.iter().map(|x| format!("{x:02x}")).collect();
    Ok(format!(
        "{}-{}-{}-{}-{}",
        &h[0..8],
        &h[8..12],
        &h[12..16],
        &h[16..20],
        &h[20..32]
    ))
}

/// `socket.gethostname()`.
pub fn hostname() -> Option<String> {
    os::hostname()
}

fn urlsafe_base64(bytes: &[u8]) -> String {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let n = chunk
            .iter()
            .enumerate()
            .fold(0u32, |n, (i, b)| n | (u32::from(*b) << (16 - 8 * i)));
        let chars = chunk.len() + 1;
        for i in 0..chars {
            out.push(A[((n >> (18 - 6 * i)) & 63) as usize] as char);
        }
    }
    out
}

#[cfg(unix)]
pub(crate) mod os {
    use std::io::Read;

    pub fn random(bytes: &mut [u8]) -> std::io::Result<()> {
        std::fs::File::open("/dev/urandom")?.read_exact(bytes)
    }

    pub fn hostname() -> Option<String> {
        let mut buf = [0u8; 256];
        // SAFETY: the buffer and its length are this array's own.
        let r = unsafe { libc::gethostname(buf.as_mut_ptr().cast(), buf.len()) };
        if r != 0 {
            return None;
        }
        let end = buf.iter().position(|b| *b == 0)?;
        String::from_utf8(buf[..end].to_vec()).ok()
    }
}

#[cfg(windows)]
pub(crate) mod os {
    use windows_sys::Win32::Security::Cryptography::{
        BCRYPT_USE_SYSTEM_PREFERRED_RNG, BCryptGenRandom,
    };
    use windows_sys::Win32::System::SystemInformation::{
        ComputerNamePhysicalDnsHostname, GetComputerNameExW,
    };

    pub fn random(bytes: &mut [u8]) -> std::io::Result<()> {
        // SAFETY: the buffer and its length are this slice's own.
        let status = unsafe {
            BCryptGenRandom(
                std::ptr::null_mut(),
                bytes.as_mut_ptr(),
                bytes.len() as u32,
                BCRYPT_USE_SYSTEM_PREFERRED_RNG,
            )
        };
        if status == 0 {
            Ok(())
        } else {
            Err(std::io::Error::other(format!(
                "BCryptGenRandom: {status:#x}"
            )))
        }
    }

    /// As CPython's `socket.gethostname` on Windows: `GetComputerNameExW` of the physical DNS
    /// host name. Python checks the front named it as it does (`host_defaulted`).
    pub fn hostname() -> Option<String> {
        let mut buf = [0u16; 256];
        let mut size = buf.len() as u32;
        // SAFETY: the buffer and its length in characters are this array's own.
        let ok = unsafe {
            GetComputerNameExW(ComputerNamePhysicalDnsHostname, buf.as_mut_ptr(), &mut size)
        };
        if ok == 0 {
            return None;
        }
        String::from_utf16(&buf[..size as usize]).ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_as_session_identity_spells_them() {
        assert_eq!(host_label("  my.box (2) "), "my-box-2");
        assert_eq!(host_label("--__"), "host");
        assert_eq!(host_label(&"a".repeat(50)), "a".repeat(40));
        assert_eq!(
            default_alias("LoadAgent3", "devbox"),
            "@LoadAgent3-CLI-devbox"
        );
        assert_eq!(default_alias("claude", "R7"), "@Claude-CLI-R7");
        assert_eq!(runtime_label("  "), "Session");
        assert!(reserved("Codex-CLI") && reserved("@Coclex") && reserved("AGY"));
        assert!(!reserved("@Claude-CLI-R7"));
        assert!(alias_problem("@9lives") && alias_problem("@a b") && !alias_problem("@a-b_9"));
        assert!(label_problem("claude") && label_problem("@x") && !label_problem("LoadAgent0"));
    }

    #[test]
    fn tokens_are_token_urlsafe_32() {
        let t = token().unwrap();
        assert_eq!(t.len(), 43);
        assert!(
            t.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        );
        assert_eq!(urlsafe_base64(b"\xfb\xff"), "-_8");
        assert_eq!(urlsafe_base64(b"Man"), "TWFu");
        let u = uuid4().unwrap();
        assert_eq!(u.len(), 36);
        assert_eq!(&u[14..15], "4");
    }

    #[test]
    fn only_what_python_reads_alike_is_asked() {
        let a = asked(br#"{"runtime": " LoadAgent1 ", "corpus": "/b", "host": "h"}"#).unwrap();
        assert_eq!(a.runtime, "LoadAgent1");
        assert_eq!(a.host.as_deref(), Some("h"));
        assert!(asked(br#"{"runtime": "claude", "participant": "x"}"#).is_err());
        assert!(asked(br#"{"runtime": "Claude"}"#).is_err());
        assert!(asked("{\"runtime\": \"kimi\u{e9}\"}".as_bytes()).is_err());
        assert!(asked(br#"{"runtime": 3}"#).is_err());
        assert_eq!(
            asked(br#"{"runtime": "codex", "host": ""}"#).unwrap().host,
            None
        );
    }
}
