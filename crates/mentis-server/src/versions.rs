//! `mentis.conversation.versions` on the M2 writer, as far as the owner's post commands and the
//! anchor operations need it: lineage and deletion, the inert-material refusal, a Turn's edit and
//! a Delete. A refusal is Python's whole refusal dict.

use std::collections::HashSet;

use mentis_ops::rules;
use mentis_record::pyjson::{self, Py, dict};
use mentis_record::write::{ActRecord, EntryRecord, WriteError};
use mentis_record::{Flow, Id, Param, Value};

use crate::agent_post::World;
use crate::anchors::{self, anchor_turn, conversation_of};
use crate::artifacts::{R, Rec, Stop, fwd, json_col, text_col};
use crate::leases::is_py_space;
use crate::turns::{CONTRIBUTION, CONVERSATION, SUPERSEDES, definition, links_from};

pub(crate) const UNATTRIBUTED: &str = "unattributed-local-request";
const DELETION: &str = "deletion";
const TOPIC: &str = "topic";
const ANCHOR: &str = "anchor";
const REACTION: &str = "reaction";
const PARTICIPANT: &str = "participant";
const REACTS_TO: &str = "reacts-to";
const ESTABLISHES: &str = "establishes";
const PERSONA: &str = "persona";
const SCOPED_TO: &str = "scoped-to";

const NOT_DELETABLE_HERE: [&str; 12] = [
    CONVERSATION,
    PARTICIPANT,
    TOPIC,
    DELETION,
    ANCHOR,
    "response-set",
    "answer",
    "marked-ready",
    "own-words",
    "interpretation",
    "interpretation-reply",
    "timer-mark",
];

/// Kinds whose entries only their form operation may write. This is
/// `conversation.versions.generic_write_refusal`, shared by generic doors.
const GENERIC_WRITE_CLOSED: [&str; 7] = [
    "response-set", "answer", "marked-ready", "own-words", "interpretation",
    "interpretation-reply", "timer-mark",
];

const ENTRY_ROW: &str = "SELECT family, def_name, link_from, link_relation, body, \
    attributed_to, written_by, recorded_at FROM entry WHERE id = ?1";
const SUPERSEDES_REASON: &str = "SELECT body FROM entry WHERE link_from = ?1 AND link_to = ?2 \
    AND link_relation = (SELECT json_extract(body, '$.relation') FROM entry \
      WHERE family = 'definition' AND json_extract(body, '$.substrate_role') = 'supersedes' \
      ORDER BY seq LIMIT 1) ORDER BY seq LIMIT 1";

pub const STATEMENTS: [&str; 3] = [ENTRY_ROW, SUPERSEDES_REASON, LINKS_TO];

fn py_strip(s: &str) -> &str {
    s.trim_matches(is_py_space)
}

#[derive(Clone, Debug)]
pub(crate) struct Row {
    pub(crate) family: Option<String>,
    pub(crate) def_name: Option<String>,
    pub(crate) link_from: Option<String>,
    pub(crate) link_relation: Option<String>,
    pub(crate) body: Py,
    pub(crate) attributed_to: Option<String>,
    pub(crate) written_by: Option<String>,
    pub(crate) recorded_at: f64,
}

impl Row {
    pub(crate) fn is_node(&self) -> bool {
        self.family.as_deref() == Some("entry") && self.link_relation.is_none()
    }

    pub(crate) fn is_kind(&self, kind: &str) -> bool {
        self.is_node() && self.def_name.as_deref() == Some(kind)
    }

    pub(crate) fn is_deletion(&self) -> bool {
        self.is_kind(DELETION)
    }
}

pub(crate) fn entry_row(rec: &mut Rec<'_, '_>, id: &str) -> R<Option<Row>> {
    if id.is_empty() {
        return Ok(None);
    }
    let mut got = None;
    let mut odd = false;
    rec.tx.query(ENTRY_ROW, &[Param::Text(id)], &mut |row| {
        let Some(body) = json_col(row, 4)? else {
            odd = true;
            return Ok(Flow::Stop);
        };
        let recorded_at = match row.value(7)? {
            Value::Real(x) => x,
            Value::Integer(n) => n as f64,
            _ => 0.0,
        };
        got = Some(Row {
            family: text_col(row, 0)?,
            def_name: text_col(row, 1)?,
            link_from: text_col(row, 2)?,
            link_relation: text_col(row, 3)?,
            body,
            attributed_to: text_col(row, 5)?,
            written_by: text_col(row, 6)?,
            recorded_at,
        });
        Ok(Flow::Stop)
    })?;
    if odd {
        return fwd("an entry body this can't read");
    }
    Ok(got)
}

pub(crate) fn line_of(rec: &mut Rec<'_, '_>, id: &str) -> R<Option<rules::Line>> {
    let ids = [Id(id.to_owned())];
    let mut scope = rec.scope();
    let mut lines = rules::lines_of(&mut scope, &ids).map_err(|e| {
        Stop::Write(WriteError::Refused {
            detail: e.to_string(),
        })
    })?;
    Ok(lines.remove(&ids[0]))
}

pub(crate) fn standing_of(rec: &mut Rec<'_, '_>, id: &str) -> R<rules::Standing> {
    let ids = [Id(id.to_owned())];
    let mut scope = rec.scope();
    let mut map = rules::standing_many(&mut scope, &ids, None).map_err(|e| {
        Stop::Write(WriteError::Refused {
            detail: e.to_string(),
        })
    })?;
    Ok(map.remove(&ids[0]).unwrap_or_else(|| rules::Standing {
        entry: Id(id.to_owned()),
        stands: false,
        established_by: Vec::new(),
        superseded_by: Vec::new(),
        incoming: Vec::new(),
    }))
}

pub(crate) fn standing_py(rec: &mut Rec<'_, '_>, id: &str) -> R<Py> {
    let st = standing_of(rec, id)?;
    Ok(dict([
        ("entry", Py::str(&st.entry.0)),
        ("stands", Py::Bool(st.stands)),
        (
            "established_by",
            Py::List(st.established_by.iter().map(|i| Py::str(&i.0)).collect()),
        ),
        (
            "superseded_by",
            Py::List(st.superseded_by.iter().map(|i| Py::str(&i.0)).collect()),
        ),
        (
            "incoming",
            Py::Dict(
                st.incoming
                    .iter()
                    .map(|(rel, ids)| {
                        (
                            rel.clone(),
                            Py::List(ids.iter().map(|i| Py::str(&i.0)).collect()),
                        )
                    })
                    .collect(),
            ),
        ),
    ]))
}

pub(crate) fn keeps_root_identity(kind: Option<&str>) -> bool {
    matches!(
        kind,
        Some(CONTRIBUTION | TOPIC | CONVERSATION | PARTICIPANT)
    )
}

pub(crate) fn generic_write_refusal(kind: &str) -> Option<Py> {
    GENERIC_WRITE_CLOSED.contains(&kind).then(|| dict([
        ("error", Py::str(format!("a {kind} is written only by its own operation (filling in the block it belongs to), never by a generic door"))),
        ("kind", Py::str(kind)),
    ]))
}

/// `versions.conversation_line_refusal(corpus, *ids)`.
///
/// Participant and Conversation versions are names, and only their dedicated rename writers may
/// make them. A generic supersession at either end would otherwise merge two identities.
pub(crate) fn conversation_line_refusal(
    rec: &mut Rec<'_, '_>,
    ids: &[Option<&str>],
) -> R<Option<Py>> {
    for eid in ids.iter().copied().flatten() {
        if eid.is_empty() {
            continue;
        }
        let Some(row) = entry_row(rec, eid)? else {
            continue;
        };
        let Some(kind @ (CONVERSATION | PARTICIPANT)) =
            row.is_node().then_some(row.def_name.as_deref()).flatten()
        else {
            continue;
        };
        return Ok(Some(dict([
            (
                "error",
                Py::str(format!(
                    "a {kind}'s next version is its new name, written only by renaming it; a generic supersede, revise or proposal does not write one"
                )),
            ),
            ("entry", Py::str(eid)),
            ("kind", Py::str(kind)),
        ])));
    }
    Ok(None)
}

/// A deletion record: its id, when it was made and by whom.
pub(crate) struct Deletion {
    pub(crate) id: String,
    pub(crate) at: Option<f64>,
    pub(crate) by: Option<String>,
}

/// `versions.deletion_of(corpus, eid)`.
pub(crate) fn deletion_of(rec: &mut Rec<'_, '_>, eid: &str) -> R<Option<Deletion>> {
    let Some(row) = entry_row(rec, eid)? else {
        return Ok(None);
    };
    if !row.is_node() {
        return Ok(None);
    }
    if keeps_root_identity(row.def_name.as_deref()) {
        return Ok(line_of(rec, eid)?
            .and_then(|line| line.deletion)
            .map(|d| Deletion {
                id: d.id,
                at: Some(d.recorded_at),
                by: d.attributed_to,
            }));
    }
    for id in standing_of(rec, eid)?.superseded_by {
        if let Some(record) = entry_row(rec, &id.0)?
            && record.is_deletion()
        {
            return Ok(Some(Deletion {
                id: id.0,
                at: Some(record.recorded_at),
                by: record.attributed_to,
            }));
        }
    }
    Ok(None)
}

/// `versions.line_deletion(corpus, eid)`.
fn line_deletion(rec: &mut Rec<'_, '_>, eid: &str) -> R<Option<Deletion>> {
    let mut seen: HashSet<String> = HashSet::from([eid.to_owned()]);
    let mut todo = vec![eid.to_owned()];
    let mut found: Option<Deletion> = None;
    while let Some(current) = todo.pop() {
        for next in standing_of(rec, &current)?.superseded_by {
            if !seen.insert(next.0.clone()) {
                continue;
            }
            let Some(record) = entry_row(rec, &next.0)? else {
                continue;
            };
            if !record.is_deletion() {
                todo.push(next.0);
            } else if found
                .as_ref()
                .is_none_or(|earlier| Some(record.recorded_at) < earlier.at)
            {
                found = Some(Deletion {
                    id: next.0,
                    at: Some(record.recorded_at),
                    by: record.attributed_to,
                });
            }
        }
    }
    Ok(found)
}

fn source_deletion(
    rec: &mut Rec<'_, '_>,
    sel: &Py,
    root: Option<&str>,
) -> R<Option<(String, Option<f64>)>> {
    let vid = sel.get("version").and_then(Py::as_str);
    for x in [root, vid].into_iter().flatten() {
        if !x.is_empty()
            && let Some(r) = entry_row(rec, x)?
            && let Some(act) = r.body.get("erased").and_then(Py::as_str)
        {
            return Ok(Some((act.to_owned(), None)));
        }
    }
    for x in [root, vid].into_iter().flatten() {
        if !x.is_empty()
            && let Some(deletion) = deletion_of(rec, x)?
        {
            return Ok(Some((deletion.id, deletion.at)));
        }
    }
    Ok(None)
}

/// `versions.inert_refusal(corpus, *ids)`.
pub(crate) fn inert_refusal(rec: &mut Rec<'_, '_>, ids: &[Option<&str>]) -> R<Option<Py>> {
    for eid in ids.iter().copied().flatten() {
        if eid.is_empty() {
            continue;
        }
        let Some(e) = entry_row(rec, eid)? else {
            continue;
        };
        // A Turn nothing supersedes was never edited or deleted: the ordinary post's case, told
        // by one indexed look instead of its line.
        if e.is_kind(CONTRIBUTION) && rec.links_to(eid, SUPERSEDES)?.is_empty() {
            continue;
        }
        if e.is_deletion() {
            return Ok(Some(dict([
                (
                    "error",
                    Py::str(
                        "that is the record of a deletion, not material; it cannot be established, replaced, edited or used as support",
                    ),
                ),
                ("entry", Py::str(eid)),
                ("deletion", Py::str(eid)),
            ])));
        }
        if e.link_relation.is_some()
            && let Some(from_id) = e.link_from.as_deref()
            && let Some(src) = entry_row(rec, from_id)?
            && src.is_deletion()
        {
            return Ok(Some(dict([
                (
                    "error",
                    Py::str(
                        "that link records a deletion. Deleted material is not restored in place: write it again as new material, with its own provenance",
                    ),
                ),
                ("entry", Py::str(eid)),
                ("deletion", Py::str(from_id)),
            ])));
        }
        if e.is_kind(ANCHOR) {
            let root = anchor_turn(rec, eid)?;
            let sel = e
                .body
                .get("selector")
                .filter(|s| s.is_dict())
                .cloned()
                .unwrap_or_else(|| dict([]));
            let vid = sel.get("version").and_then(Py::as_str);
            let anchored = root.as_deref().or(vid);
            if let Some((del_id, del_at)) = source_deletion(rec, &sel, root.as_deref())? {
                return Ok(Some(dict([
                    (
                        "error",
                        Py::str(
                            "that anchors material that was deleted. What is attached to it stays as history, but it is not used as new support, provenance or interaction",
                        ),
                    ),
                    ("entry", Py::str(eid)),
                    ("deletion", Py::str(&del_id)),
                    ("deleted_at", del_at.map_or(Py::None, Py::Float)),
                    ("anchored", anchored.map_or(Py::None, Py::str)),
                ])));
            }
        }
        if e.is_node() {
            if let Some(Deletion {
                id: del_id,
                at: del_at,
                ..
            }) = deletion_of(rec, eid)?
            {
                return Ok(Some(dict([
                    (
                        "error",
                        Py::str(
                            "that was deleted. It has no current standing or effect and is not used as new support or provenance; if its content is wanted again, write it again as new material",
                        ),
                    ),
                    ("entry", Py::str(eid)),
                    ("deletion", Py::str(&del_id)),
                    ("deleted_at", del_at.map_or(Py::None, Py::Float)),
                ])));
            }
            if let Some(Deletion {
                id: del_id,
                at: del_at,
                ..
            }) = line_deletion(rec, eid)?
            {
                return Ok(Some(dict([
                    (
                        "error",
                        Py::str(
                            "that is an earlier version of an item that was later deleted. The item has no current standing or effect, and nothing is written onto any version of it; if its content is wanted again, write it again as new material",
                        ),
                    ),
                    ("entry", Py::str(eid)),
                    ("deletion", Py::str(&del_id)),
                    ("deleted_at", del_at.map_or(Py::None, Py::Float)),
                ])));
            }
        }
    }
    Ok(None)
}

pub(crate) fn append_entry(
    rec: &mut Rec<'_, '_>,
    world: &mut World<'_>,
    kind: &str,
    body: Py,
    attributed_to: &str,
    written_by: Option<&str>,
    origin: Option<&str>,
) -> R<String> {
    let Some((version, _)) = definition(rec, kind)? else {
        return fwd("a Kind the record doesn't define");
    };
    let id = (world.new_id)("ent");
    rec.tx.append_entry(&EntryRecord {
        id: id.clone(),
        family: "entry".into(),
        def_name: Some(kind.into()),
        def_version: Some(version),
        body,
        attributed_to: attributed_to.into(),
        written_by: written_by.map(str::to_owned),
        recorded_at: world.now,
        origin: origin.map(str::to_owned),
        link_from: None,
        link_to: None,
        link_relation: None,
        link_relation_version: None,
    })?;
    Ok(id)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn append_link(
    rec: &mut Rec<'_, '_>,
    world: &mut World<'_>,
    from: &str,
    to: &str,
    relation: &str,
    reason: &str,
    attributed_to: &str,
    written_by: Option<&str>,
) -> R<String> {
    append_link_with(
        rec,
        world,
        from,
        to,
        relation,
        dict([("reason", Py::str(reason))]),
        attributed_to,
        written_by,
    )
}

/// [`append_link`] with the body given whole: a carried placement's declaration beside its reason.
#[allow(clippy::too_many_arguments)]
pub(crate) fn append_link_with(
    rec: &mut Rec<'_, '_>,
    world: &mut World<'_>,
    from: &str,
    to: &str,
    relation: &str,
    body: Py,
    attributed_to: &str,
    written_by: Option<&str>,
) -> R<String> {
    let Some(version) = rec.relation_version(relation)? else {
        return fwd("a relation the record doesn't define");
    };
    let id = (world.new_id)("ent");
    rec.tx.append_entry(&EntryRecord {
        id: id.clone(),
        family: "entry".into(),
        def_name: Some(relation.into()),
        def_version: Some(version),
        body,
        attributed_to: attributed_to.into(),
        written_by: written_by.map(str::to_owned),
        recorded_at: world.now,
        origin: None,
        link_from: Some(from.into()),
        link_to: Some(to.into()),
        link_relation: Some(relation.into()),
        link_relation_version: Some(version),
    })?;
    Ok(id)
}

const LINKS_TO: &str = "SELECT id, link_from FROM entry WHERE link_to = ?1 AND link_relation = ?2 \
    ORDER BY seq";

fn standing_links_to(rec: &mut Rec<'_, '_>, to: &str, relation: &str) -> R<Vec<(String, String)>> {
    let mut found = Vec::new();
    rec.tx
        .query(LINKS_TO, &[Param::Text(to), Param::Text(relation)], &mut |row| {
            if let (Some(id), Some(from)) = (text_col(row, 0)?, text_col(row, 1)?) {
                found.push((id, from));
            }
            Ok(Flow::Continue)
        })?;
    Ok(found)
}

/// `Conversations.carry_intake_forward`: a Persona replaced by another Persona takes what was
/// placed on it (`carry_placements_forward`) and its `carries-intake` and `designated-as` links
/// with it. Anything else writes nothing. Asked wherever a supersession takes effect, inside
/// that act's transaction.
///
/// What each carried placement declares (`delivery`/`when`) is carried with it: the newest live
/// link of that material on the old Persona (delivery-fix F1, W9). `Some(refusal)` when the new
/// Persona already holds that material at another level or condition, or the material's Kind may
/// not be placed on a Persona; the caller returns it, which writes nothing.
pub(crate) fn carry_intake_forward(
    rec: &mut Rec<'_, '_>,
    world: &mut World<'_>,
    predecessor: &str,
    replacement: &str,
    by: &str,
    written_by: Option<&str>,
) -> R<Option<Py>> {
    if predecessor == replacement {
        return Ok(None);
    }
    for end in [predecessor, replacement] {
        if !entry_row(rec, end)?.is_some_and(|row| row.is_node() && row.is_kind(PERSONA)) {
            return Ok(None);
        }
    }
    const CARRIED: &str = "carried forward to the Persona's new version";
    let mut placed = Vec::new();
    for (id, from) in standing_links_to(rec, predecessor, SCOPED_TO)? {
        if standing_of(rec, &id)?.superseded_by.is_empty() {
            placed.push((id, from));
        }
    }
    let mut declared = Vec::new();
    for (_, from) in &placed {
        if declared.iter().any(|(held, _)| held == from) {
            continue;
        }
        let at = crate::entry_governance_writes::declared_placements(rec, from)?;
        let was = at.iter().find(|p| p.place == predecessor).cloned();
        let now = at.iter().find(|p| p.place == replacement).cloned();
        let Some(mut was) = was else { continue };
        was.place = replacement.to_owned();
        if let Some(refusal) =
            crate::entry_governance_writes::carried_refusal(rec, from, &was, now.as_ref(), predecessor)?
        {
            return Ok(Some(refusal));
        }
        declared.push((from.clone(), was));
    }
    for (old, from) in placed {
        let body = match declared.iter().find(|(held, _)| held == &from) {
            Some((_, was)) => was.body("carried by the Persona's new version"),
            None => dict([("reason", Py::str("carried by the Persona's new version"))]),
        };
        let link = append_link_with(
            rec,
            world,
            &from,
            replacement,
            SCOPED_TO,
            body,
            by,
            written_by,
        )?;
        append_link(rec, world, &link, &old, SUPERSEDES, CARRIED, by, written_by)?;
        rec.forget();
    }
    let mut designations = Vec::new();
    for relation in ["carries-intake", "designated-as"] {
        for (id, from) in standing_links_to(rec, predecessor, relation)? {
            designations.push((relation, id, from));
        }
    }
    const REPLACED: &str = "the designated Persona was replaced by this version";
    for (relation, old, from) in designations {
        if !standing_of(rec, &old)?.stands {
            continue;
        }
        let link = append_link(
            rec, world, &from, replacement, relation, REPLACED, by, written_by,
        )?;
        append_link(rec, world, &link, &link, ESTABLISHES, REPLACED, by, written_by)?;
        append_link(rec, world, &link, &old, SUPERSEDES, CARRIED, by, written_by)?;
        rec.forget();
    }
    Ok(None)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn append_act(
    rec: &mut Rec<'_, '_>,
    world: &mut World<'_>,
    actor: &str,
    act: &str,
    conversation: Option<&str>,
    turn: Option<&str>,
    because: Option<&str>,
    caused_by: Option<&str>,
    about: Vec<Py>,
    detail: Option<Py>,
) -> R<String> {
    let id = (world.new_id)("opr");
    rec.tx.append_act(&ActRecord {
        id: id.clone(),
        at: world.now,
        actor: actor.into(),
        act: act.into(),
        conversation: conversation.map(str::to_owned),
        turn: turn.map(str::to_owned),
        because: because.map(str::to_owned),
        caused_by: caused_by.map(str::to_owned),
        about: Some(Py::List(about)),
        detail,
        ..ActRecord::default()
    })?;
    Ok(id)
}

const REFERENCE_PARTS: [&str; 5] = ["topic", "turn", "conversation", "acquired", "object"];

/// `versions.reparted(parts, text)`.
fn reparted(parts: &[Py], text: &str) -> Vec<Py> {
    let mut refs = Vec::new();
    let mut kept = Vec::new();
    for p in parts {
        let kind = p.get("type").and_then(Py::as_str).unwrap_or("");
        if REFERENCE_PARTS.contains(&kind) {
            if p.get("text")
                .and_then(Py::as_str)
                .is_some_and(|t| !t.is_empty())
            {
                refs.push(p.clone());
            }
        } else if kind != "text" {
            kept.push(p.clone());
        }
    }
    let mut out = Vec::new();
    let mut rest = text;
    for r in refs {
        let r_text = r.get("text").and_then(Py::as_str).unwrap_or("");
        let Some(at) = rest.find(r_text) else {
            continue;
        };
        let r_len = r_text.len();
        if at > 0 {
            out.push(dict([
                ("type", Py::str("text")),
                ("text", Py::str(&rest[..at])),
            ]));
        }
        out.push(r);
        rest = &rest[at + r_len..];
    }
    if !rest.is_empty() || out.is_empty() {
        out.push(dict([("type", Py::str("text")), ("text", Py::str(rest))]));
    }
    out.extend(kept);
    out
}

/// `versions.history_view(corpus, tid, alias=cv.alias)`.
pub(crate) fn history_view(rec: &mut Rec<'_, '_>, tid: &str) -> R<Py> {
    let Some(line) = line_of(rec, tid)? else {
        return fwd("no lineage for Turn");
    };
    let mut deletion = match &line.deletion {
        Some(d) => {
            let Some(body) = pyjson::loads(&d.body_json) else {
                return fwd("unreadable deletion body");
            };
            Some((d.id.clone(), d.recorded_at, d.attributed_to.clone(), body))
        }
        None => None,
    };
    if deletion.is_none() && !line.versions.is_empty()
        && let Some(Deletion {
            id: del_id,
            at: del_at,
            by: del_by,
        }) = line_deletion(rec, &line.root)?
        {
            let body = entry_row(rec, &del_id)?
                .map(|r| r.body)
                .unwrap_or_else(|| dict([]));
            deletion = Some((del_id, del_at.unwrap_or_default(), del_by, body));
        }
    let mut rows = Vec::with_capacity(line.versions.len());
    for (i, v) in line.versions.iter().enumerate() {
        let Some(v_body) = pyjson::loads(&v.body_json) else {
            return fwd("unreadable version body");
        };
        let written_by = entry_row(rec, &v.id)?.and_then(|r| r.written_by);
        let by = v.attributed_to.as_deref();
        let by_alias = match by {
            Some(actor) => Py::str(crate::contribute::alias(rec, actor)?),
            None => Py::None,
        };
        let mut because = Py::None;
        if i > 0 {
            let older = line.versions[i - 1].id.as_str();
            let mut link_body = None;
            rec.tx.query(
                SUPERSEDES_REASON,
                &[Param::Text(&v.id), Param::Text(older)],
                &mut |row| {
                    link_body = json_col(row, 0)?;
                    Ok(Flow::Stop)
                },
            )?;
            if let Some(b) = link_body {
                because = b.get("reason").cloned().unwrap_or(Py::None);
            }
        }
        rows.push(dict([
            ("entry", Py::str(&v.id)),
            ("version", Py::int(i + 1)),
            ("body", v_body),
            ("at", Py::Float(v.recorded_at)),
            ("by", Py::opt_str(by)),
            ("by_alias", by_alias),
            ("written_by", Py::opt_str(written_by.as_deref())),
            ("because", because),
            (
                "current",
                Py::Bool(i + 1 == line.versions.len() && deletion.is_none()),
            ),
        ]));
    }
    let deleted = match deletion {
        None => Py::None,
        Some((record, at, by, body)) => {
            let by_alias = match by.as_deref() {
                Some(actor) => Py::str(crate::contribute::alias(rec, actor)?),
                None => Py::None,
            };
            let reason = body
                .get("reason")
                .filter(|r| r.truthy())
                .cloned()
                .unwrap_or(Py::None);
            dict([
                ("record", Py::str(&record)),
                ("at", Py::Float(at)),
                ("by", Py::opt_str(by.as_deref())),
                ("by_alias", by_alias),
                ("because", reason),
            ])
        }
    };
    Ok(dict([
        ("entry", Py::str(tid)),
        ("versions", Py::List(rows)),
        (
            "current",
            Py::opt_str(line.versions.last().map(|v| v.id.as_str())),
        ),
        ("deleted", deleted),
    ]))
}

/// `versions.edit` of a Turn: its next version, which only its author writes. `Ok(Err)` is
/// Python's refusal.
pub(crate) fn edit(
    rec: &mut Rec<'_, '_>,
    world: &mut World<'_>,
    tid: &str,
    by: &str,
    text: Option<&str>,
    because: Option<&str>,
) -> R<Result<Py, Py>> {
    let Some(root) = entry_row(rec, tid)?.filter(|row| row.is_kind(CONTRIBUTION)) else {
        return fwd("editing something other than a Turn");
    };
    if let Some(refusal) = inert_refusal(rec, &[Some(tid)])? {
        return Ok(Err(refusal));
    }
    if Some(by) != root.attributed_to.as_deref() {
        return Ok(Err(dict([
            (
                "error",
                Py::str("only the author of a Turn can edit it: a Turn is what they said"),
            ),
            ("entry", Py::str(tid)),
            ("author", Py::opt_str(root.attributed_to.as_deref())),
        ])));
    }
    let text = match text {
        Some(s) if !py_strip(s).is_empty() => s,
        _ => {
            return Ok(Err(dict([
                (
                    "error",
                    Py::str("an edited Turn says something; to take it back, delete it"),
                ),
                ("entry", Py::str(tid)),
            ])));
        }
    };
    let Some(line) = line_of(rec, tid)? else {
        return fwd("no lineage for Turn");
    };
    let Some(head_entry) = line.versions.last() else {
        return fwd("empty lineage for Turn");
    };
    let head_id = head_entry.id.clone();
    let Some(head_body) = pyjson::loads(&head_entry.body_json) else {
        return fwd("unreadable head body");
    };
    let old_parts = match head_body.get("parts") {
        None | Some(Py::None) => Vec::new(),
        Some(Py::List(p)) => p.clone(),
        Some(_) => return fwd("head parts not a list"),
    };
    let new_parts = reparted(&old_parts, text);
    if anchors::same(&Py::List(new_parts.clone()), &Py::List(old_parts)) {
        return Ok(Err(dict([
            ("error", Py::str("nothing changed")),
            ("entry", Py::str(tid)),
        ])));
    }
    let addressed_to = match head_body.get("addressed_to") {
        None | Some(Py::None) => Vec::new(),
        Some(Py::List(a)) => a.clone(),
        Some(_) => return fwd("addressed_to not a list"),
    };
    let head_stands = standing_of(rec, &head_id)?.stands;
    let new_body = dict([
        ("parts", Py::List(new_parts)),
        ("addressed_to", Py::List(addressed_to)),
    ]);
    let conv = conversation_of(rec, tid)?;
    let new_id = append_entry(
        rec,
        world,
        CONTRIBUTION,
        new_body,
        by,
        Some(UNATTRIBUTED),
        None,
    )?;
    let established = if head_stands {
        Some(append_link(
            rec,
            world,
            &new_id,
            &new_id,
            ESTABLISHES,
            "the current version of material this Kind does not adjudicate; it records deliberate creation and approves nothing",
            by,
            Some(UNATTRIBUTED),
        )?)
    } else {
        None
    };
    let reason = because.unwrap_or("edited");
    let link_id = append_link(
        rec,
        world,
        &new_id,
        &head_id,
        SUPERSEDES,
        reason,
        by,
        Some(UNATTRIBUTED),
    )?;
    let oid = append_act(
        rec,
        world,
        by,
        "turn-edited",
        conv.as_deref(),
        Some(tid),
        because,
        None,
        vec![Py::str(tid), Py::str(&head_id), Py::str(&new_id)],
        Some(dict([
            ("version", Py::str(&new_id)),
            ("replaces", Py::str(&head_id)),
            ("link", Py::str(&link_id)),
            ("established", Py::opt_str(established.as_deref())),
            ("gated", Py::Bool(false)),
        ])),
    )?;
    rec.forget();
    let standing = standing_py(rec, &head_id)?;
    let version_standing = standing_py(rec, &new_id)?;
    let versions = history_view(rec, tid)?;
    Ok(Ok(dict([
        ("entry", Py::str(tid)),
        ("edited", Py::str(&head_id)),
        ("version", Py::str(&new_id)),
        ("kind", Py::str(CONTRIBUTION)),
        ("act", Py::str(&oid)),
        ("mode", Py::str("edited")),
        ("gated", Py::Bool(false)),
        (
            "says",
            Py::str("The new version is current; the old one is kept."),
        ),
        ("standing", standing),
        ("version_standing", version_standing),
        ("versions", versions),
    ])))
}

/// `versions.delete` of a Turn or a reaction: a deletion record ends its line and nothing is
/// erased. `Ok(Err)` is Python's refusal.
pub(crate) fn delete(
    rec: &mut Rec<'_, '_>,
    world: &mut World<'_>,
    eid: &str,
    by: &str,
    because_str: Option<&str>,
) -> R<Result<Py, Py>> {
    let Some(root) = entry_row(rec, eid)? else {
        return Ok(Err(dict([
            ("error", Py::str("the record holds no such entry")),
            ("entry", Py::str(eid)),
        ])));
    };
    let kind = root.def_name.clone().unwrap_or_default();
    if !root.is_node() {
        return Ok(Err(dict([
            (
                "error",
                Py::str(
                    "only an entry of a Kind can be deleted; a definition, an admission or a link is not one. Held artifact bytes have their own door, purge.",
                ),
            ),
            ("entry", Py::str(eid)),
        ])));
    }
    if NOT_DELETABLE_HERE.contains(&kind.as_str()) {
        let tail = if kind == DELETION {
            "a deletion record is itself the record of an act"
        } else if kind == ANCHOR {
            "an anchor is a place other things point at, and asserts nothing to take back"
        } else {
            "what should become of everything filed under or taking part in it is undecided"
        };
        return Ok(Err(dict([
            (
                "error",
                Py::str(format!("deleting a {kind} is not offered: {tail}")),
            ),
            ("entry", Py::str(eid)),
            ("kind", Py::str(&kind)),
        ])));
    }
    let is_reaction_occurrence =
        root.is_kind(REACTION) && !links_from(rec, eid, REACTS_TO)?.is_empty();
    let own = if is_reaction_occurrence {
        let reactor = root.attributed_to.as_deref().unwrap_or("");
        let on = match root.body.get("about").and_then(Py::as_str) {
            Some(aid) => anchors::anchor_turn(rec, aid)?,
            None => None,
        };
        Some(anchors::own_line(rec, eid, on.as_deref(), reactor)?)
    } else {
        None
    };
    let already = if let Some(deletion) = deletion_of(rec, eid)? {
        Some(deletion.id)
    } else if let Some(ref o) = own {
        o.withdrawal.clone()
    } else {
        line_deletion(rec, eid)?.map(|deletion| deletion.id)
    };
    if let Some(del_id) = already {
        return Ok(Err(dict([
            ("error", Py::str("that was already deleted")),
            ("entry", Py::str(eid)),
            ("deletion", Py::str(&del_id)),
        ])));
    }
    let head_id = if keeps_root_identity(Some(&kind)) {
        line_of(rec, eid)?
            .and_then(|l| l.versions.last().map(|v| v.id.clone()))
            .unwrap_or_else(|| eid.to_owned())
    } else {
        eid.to_owned()
    };
    if let Some(ref o) = own {
        if o.changed_to.is_some() {
            return Ok(Err(dict([
                (
                    "error",
                    Py::str(
                        "a later version replaced this one; delete the current version instead",
                    ),
                ),
                ("entry", Py::str(eid)),
                ("current", Py::str(&o.head)),
            ])));
        }
    } else if !keeps_root_identity(Some(&kind)) && !standing_of(rec, eid)?.superseded_by.is_empty()
    {
        let current = line_of(rec, eid)?
            .and_then(|l| l.versions.last().map(|v| v.id.clone()))
            .unwrap_or_else(|| eid.to_owned());
        return Ok(Err(dict([
            (
                "error",
                Py::str("a later version replaced this one; delete the current version instead"),
            ),
            ("entry", Py::str(eid)),
            ("current", Py::str(&current)),
        ])));
    }
    let is_turn = kind == CONTRIBUTION;
    let conv = if is_turn {
        conversation_of(rec, eid)?
    } else {
        None
    };
    let reason = because_str.unwrap_or("deleted");
    let record = append_entry(
        rec,
        world,
        DELETION,
        dict([("reason", Py::str(reason))]),
        by,
        Some(UNATTRIBUTED),
        None,
    )?;
    let link_id = append_link(
        rec,
        world,
        &record,
        &head_id,
        SUPERSEDES,
        reason,
        by,
        Some(UNATTRIBUTED),
    )?;
    let oid = append_act(
        rec,
        world,
        by,
        if is_turn {
            "turn-deleted"
        } else {
            "material-deleted"
        },
        conv.as_deref(),
        is_turn.then_some(eid),
        because_str,
        None,
        vec![Py::str(eid), Py::str(&head_id)],
        Some(dict([
            ("deletion", Py::str(&record)),
            ("link", Py::str(&link_id)),
            ("ends", Py::str(&head_id)),
        ])),
    )?;
    rec.forget();
    let standing = standing_py(rec, &head_id)?;
    Ok(Ok(dict([
        ("entry", Py::str(eid)),
        ("deleted", Py::str(&head_id)),
        ("deletion", Py::str(&record)),
        ("link", Py::str(&link_id)),
        ("act", Py::str(&oid)),
        ("kind", Py::str(&kind)),
        ("standing", standing),
        (
            "erases",
            Py::str(
                "nothing. Every version, act and link is still in the record, and history still says what it contributed before this.",
            ),
        ),
    ])))
}
