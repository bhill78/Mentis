//! `mentis.conversation.anchors` on the M2 writer: anchor, react and deep dive. One implementation,
//! called by the agent ops (`conversation_interactions`) and by the owner's Fluid commands
//! (`fluid_commands`), as Python's two doors call the one module.
//!
//! A refusal is Python's whole refusal dict. The agent door says only its `error`; the owner's door
//! answers all of it. Operation keys belong to each door: Fluid keys with `anchors.prior_outcome`,
//! the agent door with its own call key.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use mentis_record::pyjson::{Py, dict};
use mentis_record::write::{EntryRecord, Txn, WriteError, Writer, opkeys};
use mentis_record::{Flow, Param};
use unicode_segmentation::UnicodeSegmentation;

use crate::agent_post::{PRIOR_KEY, World};
use crate::artifacts::{InTxn, R, Rec, Stop, fwd, json_col, repr};
use crate::leases::{Answer, is_py_space};
use crate::turns::{
    CONTRIBUTION, CONVERSATION, IN_CONVERSATION, SUPERSEDES, act_at, definition, link_at,
    links_from,
};
use crate::versions::{self, Row, UNATTRIBUTED};

const ANCHOR: &str = "anchor";
const REACTION: &str = "reaction";
const PARTICIPANT: &str = "participant";
const ANCHORS_IN: &str = "anchors-in";
const REACTS_TO: &str = "reacts-to";
const OPENED_FROM: &str = "opened-from";
const LINKED_INTO: &str = "linked-into";
const TOKEN_MAX: usize = 32;
/// The Unicode version `unicode-segmentation` and Python's `regex` module both implement.
const UNICODE_VERSION: &str = "17.0.0";

/// A reactor's changes on one Turn (`own_changes`, which reads them across every Turn: a change
/// names an earlier reaction on the same anchor, so it is recorded on that anchor's Turn).
const REACTION_CHANGES: &str = "SELECT about FROM operational WHERE turn = ?1 \
    AND +act = 'reaction-changed' AND +actor = ?2 ORDER BY seq";

pub const STATEMENTS: [&str; 1] = [REACTION_CHANGES];

/// Who acts, and in which run.
pub(crate) struct Doer<'a> {
    pub(crate) by: &'a str,
    pub(crate) written_by: Option<String>,
    /// `(execution, runtime)` of an agent's run; the owner's door has none.
    pub(crate) run: Option<(&'a Option<String>, &'a Option<String>)>,
    pub(crate) caused_by: Option<&'a str>,
}

pub(crate) struct Clock<'a> {
    pub(crate) now: f64,
    pub(crate) new_id: &'a mut dyn FnMut(&str) -> String,
}

/// How an interaction ended: its answer, the module's refusal, or the caller's own bar on where it
/// may act. The last two leave the caller to roll the writes back.
pub(crate) enum Held {
    Done(Py),
    Refused(Py),
    Barred(Answer),
}

/// `may_act_in(conversation)`, asked before anything is written.
pub(crate) type MayAct<'f> =
    dyn FnMut(&mut Rec<'_, '_>, Option<&str>) -> R<Result<(), Answer>> + 'f;

/// A value early out of a step: refused, or barred.
enum Out {
    Refused(Py),
    Barred(Answer),
}

type Step<T> = R<Result<T, Out>>;

macro_rules! step {
    ($step:expr) => {
        match $step? {
            Ok(value) => value,
            Err(Out::Refused(refusal)) => return Ok(Held::Refused(refusal)),
            Err(Out::Barred(answer)) => return Ok(Held::Barred(answer)),
        }
    };
}

fn refuse<T, const N: usize>(items: [(&'static str, Py); N]) -> Step<T> {
    Ok(Err(Out::Refused(dict(items))))
}

fn said<T>(error: impl Into<String>) -> Step<T> {
    refuse([("error", Py::str(error.into()))])
}

fn refused(error: &str) -> Held {
    Held::Refused(dict([("error", Py::str(error))]))
}

/// `_one(corpus, eid, kind, what)`.
fn one(rec: &mut Rec<'_, '_>, eid: &Py, kind: &str, what: &str) -> Step<(String, Row)> {
    let id = eid.as_str().filter(|id| !id.is_empty());
    let row = match id {
        Some(id) => versions::entry_row(rec, id)?,
        None => None,
    };
    let Some((id, row)) = id.zip(row.filter(Row::is_node)) else {
        return refuse([
            ("error", Py::str(format!("the record holds no such {what}"))),
            ("ref", eid.clone()),
        ]);
    };
    if row.def_name.as_deref() != Some(kind) {
        let n = if kind.starts_with(['a', 'e', 'i', 'o', 'u']) {
            "n"
        } else {
            ""
        };
        return refuse([
            ("error", Py::str(format!("{id} is not a{n} {kind}"))),
            ("ref", Py::str(id)),
            ("kind", Py::opt_str(row.def_name.as_deref())),
        ]);
    }
    Ok(Ok((id.to_owned(), row)))
}

fn inert(rec: &mut Rec<'_, '_>, ids: &[&str]) -> Step<()> {
    let asked: Vec<Option<&str>> = ids.iter().copied().map(Some).collect();
    match versions::inert_refusal(rec, &asked)? {
        Some(refusal) => Ok(Err(Out::Refused(refusal))),
        None => Ok(Ok(())),
    }
}

/// `anchor_turn(corpus, aid)`.
pub(crate) fn anchor_turn(rec: &mut Rec<'_, '_>, aid: &str) -> R<Option<String>> {
    Ok(links_from(rec, aid, ANCHORS_IN)?
        .into_iter()
        .next()
        .map(|(_, to)| to))
}

/// `conversation_of(corpus, turn)`.
pub(crate) fn conversation_of(rec: &mut Rec<'_, '_>, turn: &str) -> R<Option<String>> {
    Ok(links_from(rec, turn, IN_CONVERSATION)?
        .into_iter()
        .next()
        .map(|(_, to)| to))
}

fn anchored(rec: &mut Rec<'_, '_>, aid: &str) -> Step<(String, Option<String>)> {
    let Some(root) = anchor_turn(rec, aid)? else {
        return refuse([
            ("error", Py::str("that anchor is in no Turn")),
            ("anchor", Py::str(aid)),
        ]);
    };
    let conversation = conversation_of(rec, &root)?;
    Ok(Ok((root, conversation)))
}

fn barred(rec: &mut Rec<'_, '_>, may: &mut MayAct<'_>, conversation: Option<&str>) -> Step<()> {
    Ok(may(rec, conversation)?.map_err(Out::Barred))
}

fn entry(
    rec: &mut Rec<'_, '_>,
    clock: &mut Clock<'_>,
    doer: &Doer<'_>,
    kind: &str,
    body: Py,
    origin: Option<&str>,
) -> R<String> {
    let Some((version, _)) = definition(rec, kind)? else {
        return fwd("a Kind the record doesn't define");
    };
    let id = (clock.new_id)("ent");
    rec.tx.append_entry(&EntryRecord {
        id: id.clone(),
        family: "entry".into(),
        def_name: Some(kind.into()),
        def_version: Some(version),
        body,
        attributed_to: doer.by.into(),
        written_by: doer.written_by.clone(),
        recorded_at: clock.now,
        origin: origin.map(str::to_owned),
        link_from: None,
        link_to: None,
        link_relation: None,
        link_relation_version: None,
    })?;
    Ok(id)
}

fn link(
    rec: &mut Rec<'_, '_>,
    clock: &mut Clock<'_>,
    doer: &Doer<'_>,
    from: &str,
    to: &str,
    relation: &str,
    reason: &str,
) -> R<String> {
    link_at(
        rec,
        clock.now,
        &mut *clock.new_id,
        from,
        to,
        relation,
        reason,
        doer.by,
        &doer.written_by,
    )
}

#[allow(clippy::too_many_arguments, reason = "the act's own columns")]
fn act(
    rec: &mut Rec<'_, '_>,
    clock: &mut Clock<'_>,
    doer: &Doer<'_>,
    run: Option<(&Option<String>, &Option<String>)>,
    what: &str,
    conversation: Option<&str>,
    turn: Option<&str>,
    because: Py,
    about: Vec<Py>,
    detail: Py,
) -> R<String> {
    act_at(
        rec,
        clock.now,
        &mut *clock.new_id,
        doer.by,
        what,
        conversation,
        turn,
        run,
        because,
        doer.caused_by,
        about,
        detail,
    )
}

// -- anchors -------------------------------------------------------------------------------------

/// `graphemes.utf16_to_codepoint`.
fn utf16_to_codepoint(text: &str, offset: i128) -> Result<usize, String> {
    if offset < 0 {
        return Err("a UTF-16 offset is not negative".into());
    }
    let mut units: i128 = 0;
    for (i, ch) in text.chars().enumerate() {
        if units == offset {
            return Ok(i);
        }
        units += ch.len_utf16() as i128;
        if units > offset {
            return Err(format!(
                "UTF-16 offset {offset} falls inside a surrogate pair (code point {i})"
            ));
        }
    }
    if units == offset {
        return Ok(text.chars().count());
    }
    Err(format!(
        "UTF-16 offset {offset} is past the end of the text"
    ))
}

/// Whether the code-point offset `edge` is an extended grapheme cluster boundary
/// (`graphemes.boundaries`).
fn is_boundary(text: &str, edge: usize) -> bool {
    let mut at = 0;
    for cluster in text.graphemes(true) {
        if at >= edge {
            break;
        }
        at += cluster.chars().count();
    }
    at == edge
}

fn integer(value: Option<&Py>) -> Option<i128> {
    match value {
        Some(Py::Int(digits)) => digits.parse().ok(),
        _ => None,
    }
}

/// `selector_for(corpus, request)`: `(selector, the Turn's root, the version named)`.
fn selector_for(rec: &mut Rec<'_, '_>, request: &Py) -> Step<(Py, String, String)> {
    let asked = request.get("version").cloned().unwrap_or(Py::None);
    let (vid, version) = match one(rec, &asked, CONTRIBUTION, "Turn version")? {
        Ok(found) => found,
        Err(out) => return Ok(Err(out)),
    };
    let Some(root) = versions::line_of(rec, &vid)?.map(|line| line.root) else {
        return fwd("a Turn version with no line");
    };
    if let Err(out) = inert(rec, &[&root, &vid])? {
        return Ok(Err(out));
    }
    let typ = request.get("type").cloned().unwrap_or(Py::None);
    if let Some(reserved @ ("region" | "artifact")) = typ.as_str() {
        return refuse([
            (
                "error",
                Py::str(format!(
                    "a {} anchor is reserved and not offered yet; this slice anchors a whole version or a range of text",
                    repr(reserved)?
                )),
            ),
            ("type", Py::str(reserved)),
        ]);
    }
    if typ.as_str() == Some("version") {
        let selector = dict([("type", Py::str("version")), ("version", Py::str(&vid))]);
        return Ok(Ok((selector, root, vid)));
    }
    if typ.as_str() != Some("text-range") {
        return refuse([
            (
                "error",
                Py::str("an anchor's type is 'version' or 'text-range'"),
            ),
            ("type", typ),
        ]);
    }
    let parts: &[Py] = match version.body.get("parts") {
        Some(Py::List(parts)) => parts,
        Some(other) if other.truthy() => return fwd("parts that aren't a list"),
        _ => &[],
    };
    let given = request.get("part").cloned().unwrap_or(Py::None);
    let Some(part) = integer(Some(&given))
        .filter(|p| *p >= 0 && *p < parts.len() as i128)
        .map(|p| p as usize)
    else {
        return refuse([
            ("error", Py::str("that version has no such part")),
            ("part", given),
            ("parts", Py::int(parts.len())),
        ]);
    };
    if !parts[part].is_dict() {
        return fwd("a part that isn't an object");
    }
    let part_type = parts[part].get("type").cloned().unwrap_or(Py::None);
    if part_type.as_str() != Some("text") {
        return refuse([
            (
                "error",
                Py::str("only a text part can be anchored by range in this slice"),
            ),
            ("part", given),
            ("part_type", part_type),
        ]);
    }
    let text = match parts[part].get("text") {
        Some(Py::Str(text)) => text.as_str(),
        Some(other) if other.truthy() => return fwd("a part's text that isn't text"),
        _ => "",
    };
    let unit = request.get("unit").cloned().unwrap_or(Py::None);
    let (Some(start), Some(end)) = (integer(request.get("start")), integer(request.get("end")))
    else {
        return said("start and end are integers");
    };
    let Some(unit_name) = unit
        .as_str()
        .filter(|unit| matches!(*unit, "codepoint" | "utf16"))
    else {
        return refuse([
            (
                "error",
                Py::str("unit is 'codepoint', or 'utf16' as a browser counts"),
            ),
            ("unit", unit),
        ]);
    };
    let (start, end) = if unit_name == "utf16" {
        let start = match utf16_to_codepoint(text, start) {
            Ok(at) => at as i128,
            Err(why) => return said(why),
        };
        match utf16_to_codepoint(text, end) {
            Ok(at) => (start, at as i128),
            Err(why) => return said(why),
        }
    } else {
        (start, end)
    };
    let length = text.chars().count();
    if !(0 <= start && start < end && end <= length as i128) {
        return refuse([
            (
                "error",
                Py::str(
                    "the range is not inside this one text part (a range is non-empty and may not cross parts)",
                ),
            ),
            ("start", Py::Int(start.to_string())),
            ("end", Py::Int(end.to_string())),
            ("length", Py::int(length)),
        ]);
    }
    let (start, end) = (start as usize, end as usize);
    for edge in [start, end] {
        if !is_boundary(text, edge) {
            return refuse([
                (
                    "error",
                    Py::str("the range edge splits a user-perceived character"),
                ),
                ("at", Py::int(edge)),
                ("unicode", Py::str(UNICODE_VERSION)),
            ]);
        }
    }
    let excerpt: String = text.chars().skip(start).take(end - start).collect();
    let expected = request.get("expected_excerpt").cloned().unwrap_or(Py::None);
    if expected.as_str() != Some(excerpt.as_str()) {
        return refuse([
            (
                "error",
                Py::str(
                    "the excerpt you saw does not match the stored text at that range; nothing was anchored",
                ),
            ),
            ("expected", expected),
        ]);
    }
    let selector = dict([
        ("type", Py::str("text-range")),
        ("version", Py::str(&vid)),
        ("part", Py::int(part)),
        ("start", Py::int(start)),
        ("end", Py::int(end)),
        ("unit", Py::str("codepoint")),
    ]);
    Ok(Ok((selector, root, vid)))
}

/// Python's `==` over stored values: a dict's keys in any order.
pub(crate) fn same(a: &Py, b: &Py) -> bool {
    match (a, b) {
        (Py::Dict(items), Py::Dict(others)) => {
            items.len() == others.len()
                && items
                    .iter()
                    .all(|(k, v)| b.get(k).is_some_and(|held| same(v, held)))
        }
        (Py::List(items), Py::List(others)) => {
            items.len() == others.len() && items.iter().zip(others).all(|(x, y)| same(x, y))
        }
        _ => a == b,
    }
}

/// `{"route": "anchor", ...}`'s write half of `create_anchor`: `(anchor, created, turn,
/// conversation)`.
pub(crate) fn find_or_create(
    rec: &mut Rec<'_, '_>,
    clock: &mut Clock<'_>,
    request: &Py,
    doer: &Doer<'_>,
    may: &mut MayAct<'_>,
) -> R<Held> {
    let (selector, root, vid) = step!(selector_for(rec, request));
    let conversation = conversation_of(rec, &root)?;
    step!(barred(rec, may, conversation.as_deref()));
    let mut found = None;
    for (_, from) in rec.links_to(&root, ANCHORS_IN)? {
        let Some(aid) = from else { continue };
        if versions::entry_row(rec, &aid)?
            .is_some_and(|a| a.body.get("selector").is_some_and(|s| same(s, &selector)))
        {
            found = Some(aid);
            break;
        }
    }
    let created = found.is_none();
    let aid = match found {
        Some(aid) => aid,
        None => {
            let aid = entry(
                rec,
                clock,
                doer,
                ANCHOR,
                dict([("selector", selector)]),
                None,
            )?;
            link(rec, clock, doer, &aid, &root, ANCHORS_IN, "anchored")?;
            act(
                rec,
                clock,
                doer,
                doer.run,
                "anchor-created",
                conversation.as_deref(),
                Some(&root),
                Py::None,
                vec![Py::str(&aid), Py::str(&vid)],
                dict([]),
            )?;
            aid
        }
    };
    Ok(Held::Done(dict([
        ("anchor", Py::str(aid)),
        ("created", Py::Bool(created)),
        ("turn", Py::str(root)),
        ("conversation", Py::opt_str(conversation.as_deref())),
    ])))
}

/// `create_anchor`'s `_one(corpus, by, "participant", "participant")`, asked before the key.
pub(crate) fn participant(rec: &mut Rec<'_, '_>, by: &str) -> R<Option<Py>> {
    Ok(match one(rec, &Py::str(by), PARTICIPANT, "participant")? {
        Ok(_) => None,
        Err(Out::Refused(refusal)) => Some(refusal),
        Err(Out::Barred(_)) => None,
    })
}

/// `{**out, **view(cv, out["anchor"])}`: what `create_anchor` answers.
pub(crate) fn with_view(rec: &mut Rec<'_, '_>, mut out: Py) -> R<Py> {
    let Some(aid) = out.get("anchor").and_then(Py::as_str).map(str::to_owned) else {
        return fwd("an anchor's answer with no anchor");
    };
    rec.forget();
    let mut scope = InTxn {
        tx: &mut rec.tx,
        n: 0,
    };
    let Ok(Some(Py::Dict(view))) = mentis_ops::annotations::anchor_view(&mut scope, &aid) else {
        return fwd("an anchor whose view Python has to say");
    };
    for (key, value) in view {
        out.set(&key, value);
    }
    Ok(out)
}

// -- the anchor part on a Turn -------------------------------------------------------------------

/// `check_parts(cv, conversation, parts, replies_to)`, the one rule for a Turn that carries an
/// anchor part: an anchored reply, to the Turn the anchor is in and said in a Conversation that
/// Turn is in, or the opening Turn of the Conversation opened from that anchor. `Some` is Python's
/// refusal.
pub(crate) fn check_parts(
    rec: &mut Rec<'_, '_>,
    conversation: &str,
    parts: &[Py],
    replies_to: Option<&str>,
) -> R<Option<Py>> {
    let found: Vec<&Py> = parts
        .iter()
        .filter(|part| part.get("type").and_then(Py::as_str) == Some("anchor"))
        .collect();
    let [part] = found.as_slice() else {
        return Ok((!found.is_empty())
            .then(|| dict([("error", Py::str("a Turn carries at most one anchor part"))])));
    };
    let asked = part.get("ref").cloned().unwrap_or(Py::None);
    let aid = match one(rec, &asked, ANCHOR, "anchor")? {
        Ok((aid, _)) => aid,
        Err(Out::Refused(refusal)) => return Ok(Some(refusal)),
        Err(Out::Barred(_)) => return fwd("a bar nobody set"),
    };
    let root = anchor_turn(rec, &aid)?;
    match replies_to {
        Some(replies_to) => {
            if root.as_deref() != Some(replies_to) {
                return Ok(Some(dict([
                    (
                        "error",
                        Py::str("an anchored reply replies to the Turn its anchor is in"),
                    ),
                    ("anchor_turn", Py::opt_str(root.as_deref())),
                    ("replies_to", Py::str(replies_to)),
                ])));
            }
            let home = conversation_of(rec, replies_to)?;
            if home.as_deref() != Some(conversation) && !included_in(rec, replies_to, conversation)?
            {
                return Ok(Some(dict([
                    (
                        "error",
                        Py::str(
                            "an anchored reply is said in a Conversation the Turn it answers is in: its own, or one it is included in",
                        ),
                    ),
                    ("anchor_conversation", Py::opt_str(home.as_deref())),
                ])));
            }
        }
        None => {
            let opened = links_from(rec, conversation, OPENED_FROM)?;
            let opening = matches!(opened.as_slice(), [(_, to)] if *to == aid)
                && rec.links_to(conversation, IN_CONVERSATION)?.is_empty();
            if !opening {
                return Ok(Some(dict([
                    (
                        "error",
                        Py::str(
                            "an anchor part without replies_to is only the opening Turn of a Conversation opened from that anchor; a reply names the Turn it answers",
                        ),
                    ),
                    ("anchor", Py::str(aid)),
                ])));
            }
        }
    }
    let mut ids: Vec<&str> = root.as_deref().into_iter().collect();
    ids.push(&aid);
    match inert(rec, &ids)? {
        Ok(()) => Ok(None),
        Err(Out::Refused(refusal)) => Ok(Some(refusal)),
        Err(Out::Barred(_)) => fwd("a bar nobody set"),
    }
}

/// `included_in(corpus, turn, conversation)`: a `linked-into` link there that nothing has ended.
pub(crate) fn included_in(rec: &mut Rec<'_, '_>, turn: &str, conversation: &str) -> R<bool> {
    for (link, to) in links_from(rec, turn, LINKED_INTO)? {
        if to == conversation && versions::standing_of(rec, &link)?.superseded_by.is_empty() {
            return Ok(true);
        }
    }
    Ok(false)
}

// -- reactions -----------------------------------------------------------------------------------

/// A reaction's own line: its reactor's own changes after it, and the withdrawal that ended it.
pub(crate) struct OwnLine {
    pub(crate) head: String,
    pub(crate) changed_to: Option<String>,
    pub(crate) withdrawn: bool,
    pub(crate) withdrawal: Option<String>,
}

/// `own_line(corpus, rid)` for a reaction occurrence on the Turn `root`.
pub(crate) fn own_line(
    rec: &mut Rec<'_, '_>,
    rid: &str,
    root: Option<&str>,
    reactor: &str,
) -> R<OwnLine> {
    let Some(root) = root else {
        return fwd("a reaction whose anchor is in no Turn");
    };
    let mut changed: HashMap<String, String> = HashMap::new();
    let mut odd = false;
    rec.tx.query(
        REACTION_CHANGES,
        &[Param::Text(root), Param::Text(reactor)],
        &mut |row| {
            let Some(Py::List(about)) = json_col(row, 0)? else {
                odd = true;
                return Ok(Flow::Stop);
            };
            if about.len() >= 3 {
                match (about[0].as_str(), about[2].as_str()) {
                    (Some(new), Some(old)) => {
                        changed.insert(old.to_owned(), new.to_owned());
                    }
                    _ => odd = true,
                }
            }
            Ok(Flow::Continue)
        },
    )?;
    if odd {
        return fwd("a reaction change Python has to read");
    }
    let mut line = vec![rid.to_owned()];
    while let Some(next) = line.last().and_then(|last| changed.get(last)) {
        if line.contains(next) {
            break;
        }
        line.push(next.clone());
    }
    let mut withdrawal = None;
    for entry in &line {
        if let Some(deletion) = versions::deletion_of(rec, entry)?
            && deletion.by.as_deref() == Some(reactor)
        {
            withdrawal = Some(deletion.id);
            break;
        }
    }
    Ok(OwnLine {
        head: line.last().cloned().unwrap_or_default(),
        changed_to: line.get(1).cloned(),
        withdrawn: withdrawal.is_some(),
        withdrawal,
    })
}

/// `react`'s write.
pub(crate) fn react(
    rec: &mut Rec<'_, '_>,
    clock: &mut Clock<'_>,
    aid: &str,
    request: &Py,
    doer: &Doer<'_>,
    may: &mut MayAct<'_>,
) -> R<Held> {
    step!(one(rec, &Py::str(aid), ANCHOR, "anchor"));
    let (root, conversation) = step!(anchored(rec, aid));
    step!(barred(rec, may, conversation.as_deref()));
    step!(inert(rec, &[&root, aid]));
    let token = request
        .get("token")
        .and_then(Py::as_str)
        .map(|token| token.trim_matches(is_py_space))
        .filter(|token| !token.is_empty());
    let Some(token) = token else {
        return Ok(refused("a reaction carries the token its actor chose"));
    };
    if token.chars().count() > TOKEN_MAX || token.contains('\n') {
        return Ok(refused(
            "a reaction is a token of at most 32 characters on one line; to say something, reply",
        ));
    }
    let changes = request.get("changes").filter(|c| c.truthy()).cloned();
    let changes = match changes {
        None => None,
        Some(asked) => {
            let (old_id, old) = step!(one(rec, &asked, REACTION, "reaction"));
            let on = |message: &str| {
                refuse::<(), _>([("error", Py::str(message)), ("changes", Py::str(&old_id))])
            };
            if old.body.get("about").and_then(Py::as_str) != Some(aid) {
                step!(on("a change names an earlier reaction on THIS anchor"));
            }
            if !links_from(rec, &old_id, REACTS_TO)?
                .iter()
                .any(|(_, to)| to == aid)
            {
                step!(on(
                    "a change names an earlier reaction made on THIS anchor; that entry is material of the reaction Kind that reacts to nothing (a generic revision or entry), not a reaction occurrence"
                ));
            }
            if old.attributed_to.as_deref() != Some(doer.by) {
                step!(on("only the actor who reacted can change that reaction"));
            }
            let line = own_line(rec, &old_id, Some(&root), doer.by)?;
            if line.changed_to.is_some() || line.withdrawn {
                let mut refusal = dict([
                    (
                        "error",
                        Py::str(
                            "that reaction was already changed or withdrawn; change the current one",
                        ),
                    ),
                    ("changes", Py::str(&old_id)),
                ]);
                if !line.withdrawn {
                    refusal.set("current", Py::str(line.head));
                }
                return Ok(Held::Refused(refusal));
            }
            if let Some(gone) = versions::deletion_of(rec, &old_id)? {
                let who = match gone.by.as_deref() {
                    Some(actor) => crate::contribute::alias(rec, actor)?,
                    None => return fwd("a deletion nobody made"),
                };
                return Ok(Held::Refused(dict([
                    (
                        "error",
                        Py::str(format!(
                            "that reaction was deleted by {who}; a deleted reaction is not changed. React again instead"
                        )),
                    ),
                    ("changes", Py::str(&old_id)),
                    ("deletion", Py::str(gone.id)),
                ])));
            }
            Some(old_id)
        }
    };
    let because = request.get("because").cloned().unwrap_or(Py::None);
    let reason = match &because {
        Py::Str(because) if !because.is_empty() => Some(because.clone()),
        other if other.truthy() => return fwd("a because that isn't text"),
        _ => None,
    };
    let rid = entry(
        rec,
        clock,
        doer,
        REACTION,
        dict([("about", Py::str(aid)), ("token", Py::str(token))]),
        None,
    )?;
    link(rec, clock, doer, &rid, aid, REACTS_TO, "reacted")?;
    if let Some(old) = &changes {
        link(
            rec,
            clock,
            doer,
            &rid,
            old,
            SUPERSEDES,
            reason.as_deref().unwrap_or("changed reaction"),
        )?;
    }
    let mut about = vec![Py::str(&rid), Py::str(aid)];
    about.extend(changes.iter().map(Py::str));
    act(
        rec,
        clock,
        doer,
        doer.run,
        if changes.is_some() {
            "reaction-changed"
        } else {
            "reaction-recorded"
        },
        conversation.as_deref(),
        Some(&root),
        reason.map_or(Py::None, Py::Str),
        about,
        dict([]),
    )?;
    let mut out = dict([
        ("reaction", Py::str(rid)),
        ("anchor", Py::str(aid)),
        ("token", Py::str(token)),
    ]);
    if let Some(old) = changes {
        out.set("changes", Py::str(old));
    }
    Ok(Held::Done(out))
}

// -- deep dives ----------------------------------------------------------------------------------

/// `(request.get(key) or "").strip()`.
fn stripped<'a>(request: &'a Py, key: &str) -> R<&'a str> {
    match request.get(key) {
        Some(Py::Str(text)) => Ok(text.trim_matches(is_py_space)),
        Some(other) if other.truthy() => fwd("a deep dive's words that aren't text"),
        _ => Ok(""),
    }
}

/// `deep_dive`'s write.
pub(crate) fn deep_dive(
    rec: &mut Rec<'_, '_>,
    clock: &mut Clock<'_>,
    aid: &str,
    request: &Py,
    doer: &Doer<'_>,
    may: &mut MayAct<'_>,
) -> R<Held> {
    step!(one(rec, &Py::str(aid), ANCHOR, "anchor"));
    let (root, parent) = step!(anchored(rec, aid));
    step!(barred(rec, may, parent.as_deref()));
    step!(inert(rec, &[&root, aid]));
    let why = stripped(request, "why")?;
    if why.is_empty() {
        return Ok(refused(
            "a deep dive says why separate exploration is being opened",
        ));
    }
    let given = stripped(request, "name")?;
    let name = if !given.is_empty() {
        given.to_owned()
    } else if why.chars().count() <= 60 {
        format!("Deep dive: {why}")
    } else {
        let start: String = why.chars().take(59).collect();
        format!("Deep dive: {start}\u{2026}")
    };
    let child = entry(
        rec,
        clock,
        doer,
        CONVERSATION,
        dict([("name", Py::str(&name)), ("about", Py::str(why))]),
        // `create_and_establish` says a person made it
        Some("human"),
    )?;
    link(
        rec,
        clock,
        doer,
        &child,
        &child,
        "establishes",
        "created directly",
    )?;
    link(
        rec,
        clock,
        doer,
        doer.by,
        &child,
        "participates-in",
        "takes part",
    )?;
    link(rec, clock, doer, &child, aid, OPENED_FROM, why)?;
    let opening = entry(
        rec,
        clock,
        doer,
        CONTRIBUTION,
        dict([
            (
                "parts",
                Py::List(vec![
                    dict([("type", Py::str("anchor")), ("ref", Py::str(aid))]),
                    dict([("type", Py::str("text")), ("text", Py::str(why))]),
                ]),
            ),
            ("addressed_to", Py::List(Vec::new())),
        ]),
        None,
    )?;
    link(
        rec,
        clock,
        doer,
        &opening,
        &child,
        IN_CONVERSATION,
        "said here",
    )?;
    let parent_id = Py::opt_str(parent.as_deref());
    act(
        rec,
        clock,
        doer,
        doer.run,
        "conversation-opened",
        Some(&child),
        Some(&opening),
        Py::str(why),
        vec![parent_id.clone(), Py::str(aid)],
        dict([("opened_from", Py::str(aid)), ("parent", parent_id.clone())]),
    )?;
    // a `turn-said` claims no provider
    let execution = doer.run.map(|(execution, _)| execution);
    act(
        rec,
        clock,
        doer,
        execution.map(|execution| (execution, &None)),
        "turn-said",
        Some(&child),
        Some(&opening),
        Py::str("the reason this deep dive was opened"),
        Vec::new(),
        dict([]),
    )?;
    Ok(Held::Done(dict([
        ("conversation", Py::str(child)),
        ("opening_turn", Py::str(opening)),
        ("anchor", Py::str(aid)),
        ("parent", parent_id),
        ("name", Py::str(name)),
    ])))
}

// -- shared opkey and attribution helpers (`anchors.keyed`, `web._attributed`) -------------------

const KEYED: &str = "operation-keyed";

/// `mentis.web._attributed(body, key, corpus=corpus)` over a parsed `Py` dict.
pub(crate) fn attributed_py(rec: &mut Rec<'_, '_>, body: &Py, key: &str) -> R<Result<String, Py>> {
    let raw = body.get(key);
    if let Some(Py::Str(s)) = raw {
        let trimmed = s.trim_matches(is_py_space);
        if !trimmed.is_empty() {
            if versions::entry_row(rec, trimmed)?.is_none() {
                return Ok(Err(dict([
                    (
                        "error",
                        Py::str(
                            "the record holds nothing by that id, so it cannot say who this act is by. An attribution it cannot resolve is traceable to nobody.",
                        ),
                    ),
                    ("field", Py::str(key)),
                    ("given", Py::str(trimmed)),
                ])));
            }
            return Ok(Ok(trimmed.to_owned()));
        }
    }
    let given = raw.cloned().unwrap_or(Py::None);
    Ok(Err(dict([
        (
            "error",
            Py::str(format!(
                "this writes to the record, so it needs to say who it is by. Name the Participant in `{key}`: there is no honest default for who did something."
            )),
        ),
        ("field", Py::str(key)),
        ("given", given),
    ])))
}

/// `anchors.prior_outcome(cv, actor, op, request)` inside the writer transaction.
///
/// Returns `Ok(None)` when no key is given or no prior outcome exists, `Ok(Some(Ok(replayed)))`
/// when the exact request already succeeded under `op`, or `Ok(Some(Err(refusal)))` when `op` is
/// malformed or was used for a different request.
pub(crate) fn prior_outcome_py(
    rec: &mut Rec<'_, '_>,
    actor: &str,
    op_val: Option<&Py>,
    request: &Py,
) -> R<Option<Result<Py, Py>>> {
    let Some(raw) = op_val else {
        return Ok(None);
    };
    if matches!(raw, Py::None) || raw.as_str() == Some("") {
        return Ok(None);
    }
    let Some(op) = raw
        .as_str()
        .filter(|s| !s.trim_matches(is_py_space).is_empty() && s.chars().count() <= 200)
    else {
        return Ok(Some(Err(dict([(
            "error",
            Py::str("an operation key is a non-empty string of at most 200 characters"),
        )]))));
    };
    let wanted = opkeys::digest(request);
    let mut prior = None;
    let mut odd = false;
    rec.tx.query(
        PRIOR_KEY,
        &[Param::Text(actor), Param::Text(op)],
        &mut |row| {
            match crate::agent_post::prior_key_row(row)? {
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
    if detail.get("digest").and_then(Py::as_str) != Some(wanted.as_str()) {
        return Ok(Some(Err(dict([
            (
                "error",
                Py::str(
                    "this operation key was already used for a different request; nothing was written. A new occurrence uses a new key",
                ),
            ),
            ("op", Py::str(op)),
            ("first", Py::str(first)),
        ]))));
    }
    let Some(mut result @ Py::Dict(_)) = detail.get("result").cloned() else {
        return fwd("an operation key without its result");
    };
    result.set("replayed", Py::Bool(true));
    Ok(Some(Ok(result)))
}

/// `anchors.record_outcome(cv, actor, op, request, result, conversation=conversation)`.
pub(crate) fn record_keyed_outcome(
    rec: &mut Rec<'_, '_>,
    world: &mut World<'_>,
    actor: &str,
    op: &str,
    request: &Py,
    result: &Py,
    conversation: Option<&str>,
) -> R<String> {
    record_keyed_outcome_at(
        rec,
        world.now,
        world.new_id,
        actor,
        op,
        request,
        result,
        conversation,
    )
}

/// [`record_keyed_outcome`] for a writer with the same clock/id seam but another world type.
#[allow(clippy::too_many_arguments)]
pub(crate) fn record_keyed_outcome_at(
    rec: &mut Rec<'_, '_>,
    now: f64,
    new_id: &mut dyn FnMut(&str) -> String,
    actor: &str,
    op: &str,
    request: &Py,
    result: &Py,
    conversation: Option<&str>,
) -> R<String> {
    let digest = opkeys::digest(request);
    let about = match result {
        Py::Dict(items) => items
            .iter()
            .filter(|(_, value)| value.as_str().is_some_and(|id| id.starts_with("ent-")))
            .map(|(_, value)| value.clone())
            .take(8)
            .collect(),
        _ => Vec::new(),
    };
    crate::turns::act_at(
        rec,
        now,
        new_id,
        actor,
        KEYED,
        conversation,
        None,
        None,
        Py::None,
        None,
        about,
        dict([
            ("op", Py::str(op)),
            ("digest", Py::str(&digest)),
            ("result", result.clone()),
        ]),
    )
}

// -- `POST /api/anchors` (owner door) ------------------------------------------------------------

/// How `POST /api/anchors` ended.
#[derive(Clone, Debug)]
pub enum ApiDecision {
    /// Answered with `status` and JSON body (200 on created/replayed/refused, 409 on not-writable).
    Answered { status: u16, body: Py },
    /// Handed to the compatibility upstream (never happens in the no-Python core for valid shapes).
    Forward(&'static str),
}

fn owner_doer(by: &str) -> Doer<'_> {
    Doer {
        by,
        written_by: Some(UNATTRIBUTED.to_owned()),
        run: None,
        caused_by: None,
    }
}

fn anywhere(_: &mut Rec<'_, '_>, _: Option<&str>) -> R<Result<(), Answer>> {
    Ok(Ok(()))
}

fn api_refusal(mut refusal: Py) -> ApiDecision {
    let not_writable = matches!(
        refusal.get("code").and_then(Py::as_str),
        Some("conversation-in-trash" | "conversation-deleted")
    );
    if not_writable {
        refusal.set("refused", Py::Bool(true));
        ApiDecision::Answered {
            status: 409,
            body: refusal,
        }
    } else {
        ApiDecision::Answered {
            status: 200,
            body: refusal,
        }
    }
}

/// One `POST /api/anchors` inside the writer transaction (`web._routes` -> `anchors.create_anchor`).
/// Returns `(decision, should_commit)`.
fn create_anchor_decide(
    rec: &mut Rec<'_, '_>,
    body: &Py,
    world: &mut World<'_>,
) -> R<(ApiDecision, bool)> {
    if !body.is_dict() {
        return fwd("an anchor body that isn't a JSON object");
    }
    let by = match attributed_py(rec, body, "author")? {
        Ok(by) => by,
        Err(refusal) => return Ok((api_refusal(refusal), false)),
    };
    if let Some(refusal) = participant(rec, &by)? {
        return Ok((api_refusal(refusal), false));
    }
    let mut request = dict([("route", Py::str("anchor"))]);
    for key in [
        "version",
        "type",
        "part",
        "start",
        "end",
        "unit",
        "expected_excerpt",
    ] {
        request.set(key, body.get(key).cloned().unwrap_or(Py::None));
    }
    let op_val = body.get("op");
    match prior_outcome_py(rec, &by, op_val, &request)? {
        Some(Ok(replayed)) => {
            let viewed = with_view(rec, replayed)?;
            return Ok((
                ApiDecision::Answered {
                    status: 200,
                    body: viewed,
                },
                false,
            ));
        }
        Some(Err(refusal)) => return Ok((api_refusal(refusal), false)),
        None => {}
    }
    let mut clock = Clock {
        now: world.now,
        new_id: &mut *world.new_id,
    };
    let out = match find_or_create(rec, &mut clock, body, &owner_doer(&by), &mut anywhere)? {
        Held::Done(out) => out,
        Held::Refused(refusal) => return Ok((api_refusal(refusal), false)),
        Held::Barred(_) => return fwd("a bar this door doesn't set"),
    };
    if let Some(op) = op_val.and_then(Py::as_str).filter(|s| !s.is_empty()) {
        record_keyed_outcome(rec, world, &by, op, &request, &out, None)?;
    }
    let viewed = with_view(rec, out)?;
    Ok((
        ApiDecision::Answered {
            status: 200,
            body: viewed,
        },
        true,
    ))
}

/// Run `POST /api/anchors` in one M2 writer transaction; refusals and replays write nothing.
pub fn run_create_anchor(
    writer: &Writer,
    body: Py,
    root: PathBuf,
    now: f64,
    mut new_id: Box<dyn FnMut(&str) -> String + Send>,
) -> Result<ApiDecision, WriteError> {
    let rolled_back: Arc<Mutex<Option<ApiDecision>>> = Arc::default();
    let said = rolled_back.clone();
    let ran = writer.run(move |tx: &mut Txn<'_>| {
        let mut world = World {
            root: &root,
            now,
            new_id: &mut *new_id,
            offers: None,
        };
        let mut rec = Rec::new(tx, world.root);
        let outcome = match create_anchor_decide(&mut rec, &body, &mut world) {
            Ok(outcome) => outcome,
            Err(Stop::Forward(why)) => (ApiDecision::Forward(why), false),
            Err(Stop::Write(error)) => return Err(error),
        };
        match outcome {
            (decision, true) => Ok(decision),
            (decision, false) => {
                *said
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(decision);
                Err(WriteError::Refused {
                    detail: "create anchor: nothing to write".into(),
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
