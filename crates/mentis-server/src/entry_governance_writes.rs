//! The owner's generic ladder decisions (`POST /api/entries/<id>/<act>`).
//!
//! These are deliberately not worker operations. The HTTP owner door has already authenticated
//! the caller; this module additionally preserves Python's durable attribution rule: an act which
//! confers standing must name the Brain's owner as its actor. All reads which decide the write and
//! all resulting links/acts share one M2 writer transaction.

use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};

use mentis_record::pyjson::{Py, dict};
use mentis_record::write::{EntryRecord, Txn, WriteError, Writer};
use mentis_record::{Flow, Param, Value};

use crate::artifacts::{R, Rec, Stop, World, fwd, json_col, repr, text_col};
use crate::contribute::ladder_link_at;
use crate::governance_writes::Decision;
use crate::leases::is_py_space;
use crate::turns::{act_at, definition, owner};
use crate::versions;

const ESTABLISHES: &str = "establishes";
const SUPERSEDES: &str = "supersedes";
const SCOPED_TO: &str = "scoped-to";
const DECLINES: &str = "declines";
const DISPUTES: &str = "disputes";
const SUPPORTS: &str = "supports";

const OPEN_REQUESTS: &str = "SELECT p.id, p.body FROM entry p WHERE p.link_to = ?1 \
    AND p.link_relation = 'proposes' AND NOT EXISTS (SELECT 1 FROM entry d \
      WHERE d.link_to = ?1 AND d.link_relation = 'declines' \
      AND json_extract(d.body, '$.request') = p.id) ORDER BY p.seq";
const PLACEMENTS: &str = "SELECT id, link_to FROM entry WHERE link_from = ?1 \
    AND link_relation = 'scoped-to' ORDER BY seq";
const PROPOSED: &str = "SELECT id, link_to FROM entry WHERE link_from = ?1 \
    AND link_relation = 'proposes-to-supersede' ORDER BY seq";
const OPEN_ASKS: &str = "SELECT e.id, e.actor, e.conversation, e.turn, \
    json_extract(e.about, '$[0]') FROM operational e \
    WHERE e.act = 'expectation-recorded' AND EXISTS (SELECT 1 FROM json_each(e.detail, '$.material') \
      WHERE value = ?1) AND NOT EXISTS (SELECT 1 FROM operational m INDEXED BY idx_operational_caused_by \
      WHERE m.caused_by = e.id AND m.act = 'expectation-met') ORDER BY e.seq";
const LINK_ROW: &str = "SELECT link_from, link_to, link_relation, body FROM entry WHERE id = ?1";
const RESOLUTIONS: &str = "SELECT id, link_relation, body, attributed_to, recorded_at \
    FROM entry WHERE link_to = ?1 AND link_relation IN ('withdraws', 'supports') ORDER BY seq";
const DISPUTE_ROWS: &str = "SELECT id, link_relation, link_from, link_to, body, \
    attributed_to, written_by, recorded_at FROM entry WHERE link_to = ?1 \
    AND link_relation IN ('disputes', 'supports', 'withdraws') ORDER BY seq";
const DECISION_CONTEXT: &str = "SELECT conversation FROM operational WHERE conversation IS NOT NULL \
    AND EXISTS (SELECT 1 FROM json_each(about) WHERE value = ?1) ORDER BY seq DESC LIMIT 1";
const WHOLE_BRAIN: &str = "SELECT id FROM entry INDEXED BY idx_entry_definition WHERE family = 'entry' \
    AND def_name = 'whole-brain' AND link_relation IS NULL ORDER BY seq, id LIMIT 1";

pub const STATEMENTS: &[&str] = &[
    OPEN_REQUESTS,
    PLACEMENTS,
    PROPOSED,
    OPEN_ASKS,
    LINK_ROW,
    RESOLUTIONS,
    DISPUTE_ROWS,
    DECISION_CONTEXT,
    WHOLE_BRAIN,
];

#[derive(Clone)]
struct LinkViewRow {
    id: String,
    relation: String,
    from: String,
    to: String,
    body: Py,
    by: Option<String>,
    written_by: Option<String>,
    at: Py,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Act {
    Adopt,
    Decline,
    Establish,
    SetAside,
    Supersede,
    EstablishReplacement,
}

impl Act {
    fn word(self) -> &'static str {
        match self {
            Self::Adopt => "adopt",
            Self::Decline => "decline",
            Self::Establish => "establish",
            Self::SetAside => "set-aside",
            Self::Supersede => "supersede",
            Self::EstablishReplacement => "establish-replacement",
        }
    }

    fn confers(self) -> bool {
        matches!(
            self,
            Self::Establish | Self::Supersede | Self::EstablishReplacement
        )
    }
}

#[derive(Clone, Debug)]
pub struct Asked {
    entry: String,
    act: Act,
    body: Py,
}

/// A plain, undecoded entry id and one of the six owner acts. Compatibility spellings stay Python's.
pub fn asked(path: &str, body: &Py) -> Option<Asked> {
    let rest = path.strip_prefix("/api/entries/")?;
    let (entry, action) = rest.split_once('/')?;
    if entry.is_empty()
        || action.contains('/')
        || !entry
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b':'))
    {
        return None;
    }
    let act = match action {
        "adopt" => Act::Adopt,
        "decline" => Act::Decline,
        "establish" => Act::Establish,
        "set-aside" => Act::SetAside,
        "supersede" => Act::Supersede,
        "establish-replacement" => Act::EstablishReplacement,
        _ => return None,
    };
    let body = match body {
        Py::Dict(_) => body.clone(),
        body if !body.truthy() => Py::Dict(Vec::new()),
        _ => return None,
    };
    Some(Asked {
        entry: entry.to_owned(),
        act,
        body,
    })
}

fn refused(body: Py) -> Result<Decision, Decision> {
    Err(Decision::Refused(body))
}

fn error(words: impl Into<String>) -> Py {
    dict([("error", Py::Str(words.into()))])
}

fn error_at(words: impl Into<String>, entry: &str, act: Act) -> Py {
    dict([
        ("error", Py::Str(words.into())),
        ("entry", Py::str(entry)),
        ("act", Py::str(act.word())),
    ])
}

fn attributed(rec: &mut Rec<'_, '_>, body: &Py) -> R<Result<String, Py>> {
    let given = body.get("attributed_to").cloned().unwrap_or(Py::None);
    crate::entry_writes::attributed(rec, &given)
}

fn reason(body: &Py) -> Result<String, Py> {
    let given = body.get("because").cloned().unwrap_or(Py::None);
    match given.as_str().map(|s| s.trim_matches(is_py_space)) {
        Some(s) if !s.is_empty() => Ok(s.to_owned()),
        _ => Err(error(
            "say why in `because`; a blank reason records nothing",
        )),
    }
}

fn standing_reason(body: &Py, act: Act) -> Result<String, Py> {
    crate::entry_writes::stated_reason(body.get("because"), act.word()).map(str::to_owned)
}

fn current_kind(rec: &mut Rec<'_, '_>, entry: &str) -> R<Option<String>> {
    Ok(rec.entry(entry)?.and_then(|row| row.def_name))
}

fn adoptable(rec: &mut Rec<'_, '_>, entry: &str) -> R<bool> {
    let Some(kind) = current_kind(rec, entry)? else {
        return Ok(false);
    };
    let Some((_, declared)) = definition(rec, &kind)? else {
        return Ok(false);
    };
    Ok(matches!(
        declared.get("knowing").and_then(Py::as_str),
        Some("that" | "how")
    ) && declared.get("standing_apt") == Some(&Py::Bool(true)))
}

fn knowing_of(rec: &mut Rec<'_, '_>, entry: &str) -> R<Option<String>> {
    let Some(kind) = current_kind(rec, entry)? else {
        return Ok(None);
    };
    Ok(definition(rec, &kind)?.and_then(|(_, declared)| {
        declared
            .get("knowing")
            .and_then(Py::as_str)
            .map(str::to_owned)
    }))
}

fn falsifier_refusal(rec: &mut Rec<'_, '_>, entry: &str, body: &Py) -> R<Option<Py>> {
    let Some(kind) = current_kind(rec, entry)? else {
        return Ok(None);
    };
    let Some((version, declared)) = definition(rec, &kind)? else {
        return Ok(None);
    };
    create_falsifier_refusal(
        &kind,
        version,
        &declared,
        body.get("falsifier"),
        Some(entry),
    )
}

/// The governance-owned falsifier rule for an act which creates and establishes material in one
/// transaction. The caller has already resolved the current Kind definition.
pub(crate) fn create_falsifier_refusal(
    kind: &str,
    version: i64,
    declared: &Py,
    given: Option<&Py>,
    entry: Option<&str>,
) -> R<Option<Py>> {
    if declared.get("expects_falsifier") != Some(&Py::Bool(true)) {
        return Ok(None);
    }
    let given = given.cloned().unwrap_or(Py::None);
    if given
        .as_str()
        .is_some_and(|s| !s.trim_matches(is_py_space).is_empty())
    {
        return Ok(None);
    }
    let Some(shown_kind) = mentis_record::pyjson::repr(kind) else {
        return fwd("a Kind name whose repr Python words");
    };
    let mut fields = vec![(
        "error",
        Py::str(format!(
            "the current definition of {shown_kind} declares that its material owes a check that could prove it wrong, so establishing it names one. Something that cannot be wrong is not the sort of thing establishing means anything about. Say it in `falsifier`."
        )),
    )];
    if let Some(entry) = entry {
        fields.push(("entry", Py::str(entry)));
    }
    fields.extend([
        ("kind", Py::str(kind)),
        ("field", Py::str("falsifier")),
        ("given", given),
        ("expects_falsifier", Py::Bool(true)),
        ("expects_falsifier_from", Py::str("current-kind-definition")),
        ("expects_falsifier_kind_version", Py::int(version)),
    ]);
    Ok(Some(Py::Dict(
        fields
            .into_iter()
            .map(|(name, value)| (name.to_owned(), value))
            .collect(),
    )))
}

fn link(
    rec: &mut Rec<'_, '_>,
    world: &mut World<'_>,
    from: &str,
    to: &str,
    relation: &str,
    body: Py,
    actor: &str,
    observed: bool,
) -> R<String> {
    let written_by = observed.then(|| versions::UNATTRIBUTED.to_owned());
    ladder_link_at(
        rec,
        world.now,
        world.new_id,
        from,
        to,
        relation,
        body,
        actor,
        &written_by,
    )
}

fn establish(
    rec: &mut Rec<'_, '_>,
    world: &mut World<'_>,
    entry: &str,
    actor: &str,
    because: &str,
    observed: bool,
) -> R<String> {
    link(
        rec,
        world,
        entry,
        entry,
        ESTABLISHES,
        dict([("reason", Py::str(because))]),
        actor,
        observed,
    )
}

/// Establish a just-created entry exactly as Python's `create_and_establish` path does. The
/// establishing relation always records the observed owner writer.
pub(crate) fn establish_created(
    rec: &mut Rec<'_, '_>,
    now: f64,
    new_id: &mut dyn FnMut(&str) -> String,
    entry: &str,
    actor: &str,
) -> R<()> {
    let root = rec.root.clone();
    let mut world = World {
        now,
        root: &root,
        new_id,
    };
    establish(rec, &mut world, entry, actor, "created directly", true)?;
    Ok(())
}

/// Record the optional falsifier which belongs to a create-time establishing act. Python records
/// it after the material, grounds, links and report, so this is deliberately separate from the
/// establishing relation helper above.
pub(crate) fn record_created_falsifier(
    rec: &mut Rec<'_, '_>,
    now: f64,
    new_id: &mut dyn FnMut(&str) -> String,
    entry: &str,
    actor: &str,
    falsifier: Option<&str>,
) -> R<()> {
    if let Some(falsifier) = falsifier {
        act_at(
            rec,
            now,
            new_id,
            actor,
            "material-established",
            None,
            None,
            None,
            Py::None,
            None,
            vec![Py::str(entry)],
            dict([
                ("falsifier", Py::str(falsifier)),
                ("established", Py::str("created directly")),
            ]),
        )?;
    }
    Ok(())
}

fn open_requests(rec: &mut Rec<'_, '_>, entry: &str) -> R<Vec<(String, Py)>> {
    let mut out = Vec::new();
    rec.tx
        .query(OPEN_REQUESTS, &[Param::Text(entry)], &mut |row| {
            let Some(id) = text_col(row, 0)? else {
                return Ok(Flow::Continue);
            };
            let Some(body) = json_col(row, 1)? else {
                return Ok(Flow::Continue);
            };
            out.push((id, body));
            Ok(Flow::Continue)
        })?;
    Ok(out)
}

pub(crate) fn decision_context_for(
    rec: &mut Rec<'_, '_>,
    entry: &str,
    body: &Py,
) -> R<Option<String>> {
    if let Some(conversation) = body.get("conversation").and_then(Py::as_str) {
        return Ok(Some(conversation.to_owned()));
    }
    let mut context = None;
    rec.tx
        .query(DECISION_CONTEXT, &[Param::Text(entry)], &mut |row| {
            context = text_col(row, 0)?;
            Ok(Flow::Stop)
        })?;
    Ok(context)
}

fn decision_context(rec: &mut Rec<'_, '_>, asked: &Asked) -> R<Option<String>> {
    decision_context_for(rec, &asked.entry, &asked.body)
}

fn whole_brain(rec: &mut Rec<'_, '_>, world: &mut World<'_>, actor: &str) -> R<String> {
    let mut found = None;
    rec.tx.query(WHOLE_BRAIN, &[], &mut |row| {
        found = text_col(row, 0)?;
        Ok(Flow::Stop)
    })?;
    if let Some(found) = found {
        return Ok(found);
    }
    let Some((version, _)) = definition(rec, "whole-brain")? else {
        return fwd("a Brain without the whole-brain Kind");
    };
    let id = (world.new_id)("ent");
    let written_by = Some(versions::UNATTRIBUTED.to_owned());
    rec.tx.append_entry(&EntryRecord {
        id: id.clone(),
        family: "entry".into(),
        def_name: Some("whole-brain".into()),
        def_version: Some(version),
        body: dict([
            ("name", Py::str("Whole Brain")),
            (
                "about",
                Py::str("every Conversation in this Brain, now and later, and work at Brain scope"),
            ),
        ]),
        attributed_to: actor.into(),
        written_by: written_by.clone(),
        recorded_at: world.now,
        origin: Some("human".into()),
        link_from: None,
        link_to: None,
        link_relation: None,
        link_relation_version: None,
    })?;
    establish(rec, world, &id, actor, "created directly", true)?;
    Ok(id)
}

/// [`versions::carry_intake_forward`], where one of these acts ends a predecessor.
fn carry(
    rec: &mut Rec<'_, '_>,
    world: &mut World<'_>,
    predecessor: &str,
    replacement: &str,
    actor: &str,
    observed: bool,
) -> R<Option<Py>> {
    rec.forget();
    let mut writing = crate::agent_post::World {
        root: world.root,
        now: world.now,
        new_id: &mut *world.new_id,
        offers: None,
    };
    versions::carry_intake_forward(
        rec,
        &mut writing,
        predecessor,
        replacement,
        actor,
        observed.then_some(versions::UNATTRIBUTED),
    )
}

fn live_links(rec: &mut Rec<'_, '_>, sql: &'static str, entry: &str) -> R<Vec<(String, String)>> {
    let mut rows = Vec::new();
    rec.tx.query(sql, &[Param::Text(entry)], &mut |row| {
        if let (Some(id), Some(to)) = (text_col(row, 0)?, text_col(row, 1)?) {
            rows.push((id, to));
        }
        Ok(Flow::Continue)
    })?;
    let mut out = Vec::new();
    for (id, to) in rows {
        if versions::standing_of(rec, &id)?.superseded_by.is_empty()
            && !out.iter().any(|(_, held)| held == &to)
        {
            out.push((id, to));
        }
    }
    Ok(out)
}

pub(crate) fn placements(rec: &mut Rec<'_, '_>, entry: &str) -> R<Vec<String>> {
    Ok(live_links(rec, PLACEMENTS, entry)?
        .into_iter()
        .map(|(_, to)| to)
        .collect())
}

/// One live placement of an entry: where, and what the NEWEST live link there declares (the
/// link `condense::placement_delivery` reads), with `delivery`/`when` as stored (absent = `None`).
#[derive(Clone, Debug)]
pub(crate) struct Placed {
    pub place: String,
    pub delivery: Option<Py>,
    pub when: Option<Py>,
}

impl Placed {
    /// What decides delivery: the level (absent is full) and, for a conditional, its condition.
    fn key(&self) -> (Py, Py) {
        let level = self.delivery.clone().unwrap_or_else(|| Py::str("full"));
        let when = if level.as_str() == Some("conditional") {
            self.when.clone().filter(Py::truthy).unwrap_or(Py::None)
        } else {
            Py::None
        };
        (level, when)
    }

    /// The body a carried link is written with: the reason, and the declaration copied verbatim.
    pub(crate) fn body(&self, reason: &str) -> Py {
        let mut body = dict([("reason", Py::str(reason))]);
        if let Some(delivery) = &self.delivery {
            body.set("delivery", delivery.clone());
        }
        if let Some(when) = &self.when {
            body.set("when", when.clone());
        }
        body
    }

    fn words(&self) -> String {
        match &self.delivery {
            None => "full (none declared)".to_owned(),
            Some(Py::Str(level)) if level == "conditional" => match &self.when {
                Some(Py::Str(when)) if !when.is_empty() => format!("conditional when \"{when}\""),
                Some(Py::None) | None => "conditional, no condition recorded".to_owned(),
                Some(Py::Str(_)) => "conditional, no condition recorded".to_owned(),
                Some(_) => "conditional, a condition that is not text".to_owned(),
            },
            Some(Py::Str(level)) => level.clone(),
            Some(_) => "a level that is not text".to_owned(),
        }
    }
}

/// `placement_declarations`: every live placement of `entry`, destinations in first-link order,
/// each with what its newest live link declares.
pub(crate) fn declared_placements(rec: &mut Rec<'_, '_>, entry: &str) -> R<Vec<Placed>> {
    let mut rows = Vec::new();
    rec.tx.query(PLACEMENTS, &[Param::Text(entry)], &mut |row| {
        if let (Some(id), Some(to)) = (text_col(row, 0)?, text_col(row, 1)?) {
            rows.push((id, to));
        }
        Ok(Flow::Continue)
    })?;
    let mut out: Vec<(Placed, f64)> = Vec::new();
    for (id, to) in rows {
        if !versions::standing_of(rec, &id)?.superseded_by.is_empty() {
            continue;
        }
        let Some(link) = rec.entry(&id)? else {
            continue;
        };
        let declared = |name: &str| link.body.get(name).filter(|v| !matches!(v, Py::None)).cloned();
        let placed = Placed {
            place: to.clone(),
            delivery: declared("delivery"),
            when: declared("when"),
        };
        match out.iter_mut().find(|(held, _)| held.place == to) {
            Some(held) if link.recorded_at >= held.1 => *held = (placed, link.recorded_at),
            Some(_) => {}
            None => out.push((placed, link.recorded_at)),
        }
    }
    Ok(out.into_iter().map(|(placed, _)| placed).collect())
}

/// Several declarations at one place that do not agree, said so the owner can place explicitly.
fn disagreement(place: &str, held: &[(String, Placed)]) -> Py {
    let parts: Vec<String> = held
        .iter()
        .map(|(entry, placed)| format!("{entry}: {}", placed.words()))
        .collect();
    dict([
        (
            "error",
            Py::str(format!(
                "the material this succeeds is placed at {place} at different delivery levels or \
                 conditions ({}), so the placement cannot be carried; place it explicitly with the \
                 owner's place door at the level wanted, then try again",
                parts.join("; ")
            )),
        ),
        ("place", Py::str(place)),
        (
            "placed",
            Py::List(
                held.iter()
                    .map(|(entry, placed)| {
                        dict([
                            ("entry", Py::str(entry)),
                            ("delivery", placed.delivery.clone().unwrap_or(Py::None)),
                            ("when", placed.when.clone().unwrap_or(Py::None)),
                        ])
                    })
                    .collect(),
            ),
        ),
    ])
}

/// `succession_placements` (delivery-fix F1): what a successor inherits from its predecessors'
/// placements. Per place, the newest live link of each predecessor, and the link the successor
/// already holds there, must declare the same level and condition; any difference refuses the
/// whole act (the caller returns the refusal, which rolls the transaction back). A place the
/// successor already holds keeps its own link. What is carried is checked against the Kind's
/// placeability, and a legacy condition is copied intact, whatever its length.
pub(crate) fn succession_placements(
    rec: &mut Rec<'_, '_>,
    predecessors: &[String],
    successor: &str,
) -> R<Result<Vec<Placed>, Py>> {
    let mut each = Vec::new();
    for predecessor in predecessors {
        each.push((predecessor.clone(), declared_placements(rec, predecessor)?));
    }
    let held = declared_placements(rec, successor)?;
    let mut places: Vec<&str> = Vec::new();
    for (_, placed) in &each {
        for p in placed {
            if !places.contains(&p.place.as_str()) {
                places.push(&p.place);
            }
        }
    }
    let mut carried = Vec::new();
    for place in places {
        let mut at: Vec<(String, Placed)> = Vec::new();
        for (predecessor, placed) in &each {
            if let Some(p) = placed.iter().find(|p| p.place == place) {
                at.push((predecessor.clone(), p.clone()));
            }
        }
        let own = held.iter().find(|p| p.place == place);
        if let Some(own) = own {
            at.push((successor.to_owned(), own.clone()));
        }
        let first = at[0].1.key();
        if at.iter().any(|(_, p)| p.key() != first) {
            return Ok(Err(disagreement(place, &at)));
        }
        if own.is_none() {
            carried.push(at[0].1.clone());
        }
    }
    for placed in &carried {
        if let Some(refusal) = crate::entry_writes::placement_declaration_refusal(
            rec,
            successor,
            Some(&placed.place),
            placed.delivery.as_ref(),
        )? {
            return Ok(Err(refusal));
        }
    }
    Ok(Ok(carried))
}

/// Persona carry (delivery-fix F1, W9): why material placed on an old Persona version cannot be
/// carried to the new one with what it declares, or `None`. `was` is its declaration, already
/// moved to the new Persona; `now` what the new Persona already holds of it.
pub(crate) fn carried_refusal(
    rec: &mut Rec<'_, '_>,
    material: &str,
    was: &Placed,
    now: Option<&Placed>,
    predecessor: &str,
) -> R<Option<Py>> {
    if let Some(now) = now
        && now.key() != was.key()
    {
        return Ok(Some(dict([
            (
                "error",
                Py::str(format!(
                    "{material} is carried by Persona {predecessor} at {} and already placed on its new version {} at {}, so the carried placement cannot be decided; place it explicitly with the owner's place door at the level wanted, then try again",
                    was.words(),
                    was.place,
                    now.words()
                )),
            ),
            ("entry", Py::str(material)),
            ("where", Py::str(&was.place)),
        ])));
    }
    crate::entry_writes::placement_declaration_refusal(
        rec,
        material,
        Some(&was.place),
        was.delivery.as_ref(),
    )
}

fn is_whole_brain(rec: &mut Rec<'_, '_>, place: &str) -> R<bool> {
    Ok(versions::entry_row(rec, place)?
        .is_some_and(|row| row.def_name.as_deref() == Some("whole-brain")))
}

/// The supersede door's question beyond destinations (delivery-fix F1, W5): the replacement is
/// placed at every predecessor place at the same level and condition.
fn level_refusal(rec: &mut Rec<'_, '_>, predecessor: &str, replacement: &str) -> R<Option<Py>> {
    let old = declared_placements(rec, predecessor)?;
    let new = declared_placements(rec, replacement)?;
    for was in &old {
        if let Some(now) = new.iter().find(|p| p.place == was.place)
            && now.key() != was.key()
        {
            let mut refusal = disagreement(
                &was.place,
                &[
                    (predecessor.to_owned(), was.clone()),
                    (replacement.to_owned(), now.clone()),
                ],
            );
            refusal.set(
                "error",
                Py::str(format!(
                    "the replacement is placed at {} at a different delivery level or condition \
                     ({predecessor}: {}; {replacement}: {}), so ending this would change how that \
                     scope is governed without anybody placing it so; place the replacement \
                     explicitly at the level wanted, then try again",
                    was.place,
                    was.words(),
                    now.words()
                )),
            );
            refusal.set("entry", Py::str(predecessor));
            return Ok(Some(refusal));
        }
    }
    Ok(None)
}

fn proposed_predecessors(rec: &mut Rec<'_, '_>, entry: &str) -> R<Vec<String>> {
    Ok(live_links(rec, PROPOSED, entry)?
        .into_iter()
        .map(|(_, to)| to)
        .collect())
}

pub(crate) fn answered_asks(
    rec: &mut Rec<'_, '_>,
    world: &mut World<'_>,
    entry: &str,
    actor: &str,
    answered_by: &str,
) -> R<Py> {
    let mut asks = Vec::new();
    rec.tx.query(OPEN_ASKS, &[Param::Text(entry)], &mut |row| {
        asks.push((
            text_col(row, 0)?,
            text_col(row, 1)?,
            text_col(row, 2)?,
            text_col(row, 3)?,
            text_col(row, 4)?,
        ));
        Ok(Flow::Continue)
    })?;
    let mut answers = Vec::new();
    for (expectation, requested_by, conversation, turn, expected_of) in asks {
        let Some(expectation) = expectation else {
            continue;
        };
        let met = act_at(
            rec,
            world.now,
            world.new_id,
            actor,
            "expectation-met",
            conversation.as_deref(),
            turn.as_deref(),
            None,
            Py::str(format!("answered by acting on the material: {answered_by}")),
            Some(&expectation),
            vec![Py::str(entry)],
            dict([
                ("answered_by_act", Py::str(answered_by)),
                ("entry", Py::str(entry)),
            ]),
        )?;
        answers.push(dict([
            ("expectation", Py::str(&expectation)),
            ("act", Py::str(met)),
            ("of", Py::opt_str(expected_of.as_deref())),
            ("requested_by", Py::opt_str(requested_by.as_deref())),
            ("turn", Py::opt_str(turn.as_deref())),
        ]));
    }
    let any = !answers.is_empty();
    let mut out = dict([
        ("answers", Py::List(answers)),
        ("answers_a_request", Py::Bool(any)),
    ]);
    if any {
        out.set("say", Py::str("The request to you is answered."));
    }
    Ok(out)
}

fn merge(mut into: Py, more: Py) -> Py {
    if let Py::Dict(items) = more {
        for (key, value) in items {
            into.set(&key, value);
        }
    }
    into
}

fn establish_act(
    rec: &mut Rec<'_, '_>,
    world: &mut World<'_>,
    asked: &Asked,
    actor: &str,
    because: &str,
) -> R<Result<Decision, Decision>> {
    if let Some(refusal) = falsifier_refusal(rec, &asked.entry, &asked.body)? {
        return Ok(refused(refusal));
    }
    let established = establish(rec, world, &asked.entry, actor, because, false)?;
    let falsifier = asked
        .body
        .get("falsifier")
        .and_then(Py::as_str)
        .map(|s| s.trim_matches(is_py_space))
        .filter(|s| !s.is_empty());
    let mut detail = dict([("link", Py::str(&established))]);
    if let Some(falsifier) = falsifier {
        detail.set("falsifier", Py::str(falsifier));
    }
    let oid = act_at(
        rec,
        world.now,
        world.new_id,
        actor,
        "material-established",
        None,
        None,
        None,
        Py::str(because),
        None,
        vec![Py::str(&asked.entry)],
        detail,
    )?;
    let answer = dict([
        ("entry", Py::str(&asked.entry)),
        ("established", Py::str(established)),
        ("act", Py::str(oid)),
        ("falsifier", Py::opt_str(falsifier)),
        ("standing", versions::standing_py(rec, &asked.entry)?),
    ]);
    Ok(Ok(Decision::Answered(merge(
        answer,
        answered_asks(rec, world, &asked.entry, actor, "established")?,
    ))))
}

fn decline(
    rec: &mut Rec<'_, '_>,
    world: &mut World<'_>,
    asked: &Asked,
    actor: &str,
    because: &str,
) -> R<Result<Decision, Decision>> {
    let context = decision_context(rec, asked)?;
    if definition(rec, DECLINES)?.is_none() {
        return Ok(refused(error(
            "this Brain does not define the 'declines' relation; run the ladder vocabulary repair before recording this act",
        )));
    }
    let requests = open_requests(rec, &asked.entry)?;
    let selected = asked.body.get("request").and_then(Py::as_str);
    let chosen: Vec<_> = requests
        .into_iter()
        .filter(|(id, _)| selected.is_none_or(|selected| id == selected))
        .collect();
    if chosen.is_empty() {
        return Ok(refused(error_at(
            "name an open adoption request for this entry",
            &asked.entry,
            asked.act,
        )));
    }
    let written_by = Some(versions::UNATTRIBUTED.to_owned());
    let note = crate::ladder_writes::established_note_at(
        rec,
        world.now,
        world.new_id,
        because,
        actor,
        &written_by,
    )?;
    let mut links = Vec::new();
    for (request, _) in chosen {
        links.push(link(
            rec,
            world,
            &note,
            &asked.entry,
            DECLINES,
            dict([("request", Py::str(request))]),
            actor,
            true,
        )?);
    }
    let oid = act_at(
        rec,
        world.now,
        world.new_id,
        actor,
        "adoption-declined",
        context.as_deref(),
        None,
        None,
        Py::str(because),
        None,
        vec![Py::str(&asked.entry)],
        dict([("links", Py::List(links.iter().map(Py::str).collect()))]),
    )?;
    let answer = dict([
        ("entry", Py::str(&asked.entry)),
        ("declined", Py::List(links.iter().map(Py::str).collect())),
        ("act", Py::str(oid)),
    ]);
    Ok(Ok(Decision::Answered(merge(
        answer,
        answered_asks(rec, world, &asked.entry, actor, "declined")?,
    ))))
}

fn adopt(
    rec: &mut Rec<'_, '_>,
    world: &mut World<'_>,
    asked: &Asked,
    actor: &str,
    because: &str,
) -> R<Result<Decision, Decision>> {
    let context = decision_context(rec, asked)?;
    if !adoptable(rec, &asked.entry)? {
        return Ok(refused(error_at(
            "this Kind does not declare standing_apt true, so its material stays evidence and is not adoptable; to adopt what it says, record a lesson from it",
            &asked.entry,
            asked.act,
        )));
    }
    if asked.body.get("body").is_some() {
        return fwd("an adoption with edited wording");
    }
    if versions::standing_of(rec, &asked.entry)?.stands {
        return Ok(refused(error_at(
            "this material already stands; adopting it again would establish it twice",
            &asked.entry,
            asked.act,
        )));
    }
    if let Some(refusal) = falsifier_refusal(rec, &asked.entry, &asked.body)? {
        let words = refusal.get("error").cloned().unwrap_or(Py::None);
        return Ok(refused(dict([
            ("error", words),
            ("entry", Py::str(&asked.entry)),
            ("act", Py::str(asked.act.word())),
        ])));
    }
    let requests = open_requests(rec, &asked.entry)?;
    let request_body = requests
        .last()
        .map(|(_, body)| body)
        .cloned()
        .unwrap_or_else(|| dict([]));
    let replacements = match asked.body.get("replaces") {
        Some(Py::List(items)) if items.iter().all(|v| v.as_str().is_some()) => {
            let mut out = Vec::new();
            for id in items.iter().filter_map(Py::as_str) {
                if !out.iter().any(|held| held == id) {
                    out.push(id.to_owned());
                }
            }
            out
        }
        Some(Py::None) | None => match request_body.get("replaces") {
            Some(Py::List(items)) => items
                .iter()
                .filter_map(Py::as_str)
                .map(str::to_owned)
                .collect(),
            _ => proposed_predecessors(rec, &asked.entry)?,
        },
        _ => {
            return Ok(refused(error_at(
                "replaces must be a list of held entries",
                &asked.entry,
                asked.act,
            )));
        }
    };
    for predecessor in &replacements {
        if rec.entry(predecessor)?.is_none() {
            return Ok(refused(error_at(
                format!("the record holds no such reference: {predecessor:?}"),
                &asked.entry,
                asked.act,
            )));
        }
    }
    let scope = asked
        .body
        .get("scope")
        .cloned()
        .or_else(|| request_body.get("scope").cloned());
    if let Some(scope) = scope.as_ref() {
        let kind = current_kind(rec, &asked.entry)?.unwrap_or_default();
        if let Some(problem) = crate::ladder_writes::scope_refusal(rec, &kind, scope)? {
            return Ok(refused(error_at(problem, &asked.entry, asked.act)));
        }
    }
    let established = establish(rec, world, &asked.entry, actor, because, true)?;
    if knowing_of(rec, &asked.entry)?.as_deref() == Some("how") {
        // WHERE IT ALREADY STANDS IS KEPT, what its predecessors declared is carried (F1), and
        // the scope's own level is honoured or refused, never dropped (delivery-fix F2).
        let own = declared_placements(rec, &asked.entry)?;
        let mut writes = match succession_placements(rec, &replacements, &asked.entry)? {
            Ok(carried) => carried,
            Err(refusal) => {
                let words = refusal.get("error").cloned().unwrap_or(Py::None);
                return Ok(refused(dict([
                    ("error", words),
                    ("entry", Py::str(&asked.entry)),
                    ("act", Py::str(asked.act.word())),
                ])));
            }
        };
        if let Some(scope @ Py::Dict(_)) = scope.as_ref() {
            let place = if scope.get("whole_brain") == Some(&Py::Bool(true)) {
                whole_brain(rec, world, actor)?
            } else {
                let where_ = scope
                    .get("where")
                    .or_else(|| scope.get("conversation"))
                    .and_then(Py::as_str)
                    .unwrap_or_default()
                    .to_owned();
                if rec.entry(&where_)?.is_none() {
                    return Ok(refused(error_at(
                        format!("the record holds no such reference: {where_:?}"),
                        &asked.entry,
                        asked.act,
                    )));
                }
                where_
            };
            let given = |name: &str| scope.get(name).filter(|v| !matches!(v, Py::None)).cloned();
            let declared = Placed {
                place: place.clone(),
                delivery: given("delivery"),
                when: given("when"),
            };
            let existing = own
                .iter()
                .chain(writes.iter())
                .find(|p| p.place == place)
                .cloned();
            if let Some(existing) = existing {
                if existing.key() != declared.key() {
                    return Ok(refused(error_at(
                        format!(
                            "scope places this at {place} at {}, where it is already placed at {}; place it explicitly with the owner's place door at the level wanted, then adopt without that scope",
                            declared.words(),
                            existing.words()
                        ),
                        &asked.entry,
                        asked.act,
                    )));
                }
            } else {
                let mut refusal = crate::entry_writes::placement_declaration_refusal(
                    rec,
                    &asked.entry,
                    Some(&place),
                    declared.delivery.as_ref(),
                )?;
                if refusal.is_none() && is_whole_brain(rec, &place)? {
                    refusal = crate::entry_writes::whole_brain_refusal(rec, &asked.entry)?;
                }
                if let Some(refusal) = refusal {
                    let words = refusal.get("error").cloned().unwrap_or(Py::None);
                    return Ok(refused(dict([
                        ("error", words),
                        ("entry", Py::str(&asked.entry)),
                        ("act", Py::str(asked.act.word())),
                    ])));
                }
                writes.push(declared);
            }
        }
        for placed in &writes {
            link(
                rec,
                world,
                &asked.entry,
                &placed.place,
                SCOPED_TO,
                placed.body(because),
                actor,
                true,
            )?;
        }
    }
    for predecessor in &replacements {
        if let Some(refusal) = supersession_refusal(rec, predecessor, &asked.entry)? {
            return Ok(refused(refusal));
        }
    }
    let mut links = Vec::new();
    for predecessor in &replacements {
        links.push(link(
            rec,
            world,
            &asked.entry,
            predecessor,
            SUPERSEDES,
            dict([("reason", Py::str(because))]),
            actor,
            true,
        )?);
    }
    for predecessor in &replacements {
        if let Some(refusal) = carry(rec, world, predecessor, &asked.entry, actor, true)? {
            let words = refusal.get("error").cloned().unwrap_or(Py::None);
            return Ok(refused(dict([
                ("error", words),
                ("entry", Py::str(&asked.entry)),
                ("act", Py::str(asked.act.word())),
            ])));
        }
    }
    let oid = act_at(
        rec,
        world.now,
        world.new_id,
        actor,
        "material-adopted",
        context.as_deref(),
        None,
        None,
        Py::str(because),
        None,
        vec![Py::str(&asked.entry), Py::str(&asked.entry)],
        dict([
            ("established", Py::str(&established)),
            (
                "replaces",
                Py::List(replacements.iter().map(Py::str).collect()),
            ),
            ("links", Py::List(links.iter().map(Py::str).collect())),
            ("scope", scope.unwrap_or(Py::None)),
            (
                "falsifier",
                asked.body.get("falsifier").cloned().unwrap_or(Py::None),
            ),
        ]),
    )?;
    let mut answers = answered_asks(rec, world, &asked.entry, actor, "adopted")?;
    for predecessor in &replacements {
        if predecessor == &asked.entry {
            continue;
        }
        let more = answered_asks(rec, world, predecessor, actor, "adopted")?;
        if let Some(extra) = more.get("answers").and_then(Py::as_list) {
            let mut all = answers
                .get("answers")
                .and_then(Py::as_list)
                .unwrap_or_default()
                .to_vec();
            all.extend_from_slice(extra);
            answers.set("answers", Py::List(all));
        }
    }
    if matches!(answers.get("answers"), Some(Py::List(a)) if !a.is_empty()) {
        answers.set("answers_a_request", Py::Bool(true));
        answers.set("say", Py::str("The request to you is answered."));
    }
    Ok(Ok(Decision::Answered(merge(
        dict([
            ("entry", Py::str(&asked.entry)),
            ("adopted", Py::str(established)),
            ("act", Py::str(oid)),
            ("standing", versions::standing_py(rec, &asked.entry)?),
        ]),
        answers,
    ))))
}

pub(crate) fn replacement_shape_refusal(
    rec: &mut Rec<'_, '_>,
    predecessor: &str,
    replacement: &str,
) -> R<Option<Py>> {
    if predecessor == replacement {
        return Ok(Some(dict([
            ("error", Py::str("an entry cannot supersede itself")),
            ("entry", Py::str(predecessor)),
        ])));
    }
    let Some(old) = rec.entry(predecessor)? else {
        return Ok(Some(dict([
            ("error", Py::str("the record holds no such entry")),
            ("entry", Py::str(predecessor)),
        ])));
    };
    let Some(new) = rec.entry(replacement)? else {
        return Ok(Some(dict([
            ("error", Py::str("the record holds no such entry")),
            ("entry", Py::str(replacement)),
        ])));
    };
    if old.def_name != new.def_name {
        return Ok(Some(dict([
            (
                "error",
                Py::str("a replacement is the same Kind as what it replaces"),
            ),
            ("entry", Py::str(predecessor)),
        ])));
    }
    Ok(None)
}

pub(crate) fn supersession_refusal(
    rec: &mut Rec<'_, '_>,
    predecessor: &str,
    replacement: &str,
) -> R<Option<Py>> {
    if let Some(refusal) = replacement_shape_refusal(rec, predecessor, replacement)? {
        return Ok(Some(refusal));
    }
    if !versions::standing_of(rec, replacement)?.stands {
        return Ok(Some(dict([
            (
                "error",
                Py::str(
                    "the replacement does not stand, so ending this would leave nothing in its place",
                ),
            ),
            ("entry", Py::str(predecessor)),
        ])));
    }
    let old_places = placements(rec, predecessor)?;
    let new_places = placements(rec, replacement)?;
    if old_places.iter().any(|place| !new_places.contains(place)) {
        let mut left = old_places;
        left.sort();
        let mut right = new_places;
        right.sort();
        return Ok(Some(dict([
            (
                "error",
                Py::str(
                    "the replacement is not placed where this material applies, so ending it would leave that scope governed by nothing",
                ),
            ),
            ("entry", Py::str(predecessor)),
            ("applies_at", Py::List(left.iter().map(Py::str).collect())),
            (
                "replacement_at",
                Py::List(right.iter().map(Py::str).collect()),
            ),
        ])));
    }
    level_refusal(rec, predecessor, replacement)
}

fn supersede(
    rec: &mut Rec<'_, '_>,
    world: &mut World<'_>,
    asked: &Asked,
    actor: &str,
    because: &str,
) -> R<Result<Decision, Decision>> {
    let Some(replacement) = asked.body.get("replacement").and_then(Py::as_str) else {
        return Ok(refused(error(
            "superseding needs a replacement entry that exists",
        )));
    };
    if rec.entry(replacement)?.is_none() {
        return Ok(refused(error(
            "superseding needs a replacement entry that exists",
        )));
    }
    let also = match asked.body.get("also_replaces") {
        None | Some(Py::None) => Vec::new(),
        Some(Py::Str(id)) => vec![id.clone()],
        Some(Py::List(ids)) => ids
            .iter()
            .filter_map(Py::as_str)
            .map(str::to_owned)
            .collect(),
        _ => return fwd("an also_replaces shape Python diagnoses"),
    };
    let mut predecessors = vec![asked.entry.clone()];
    for id in also {
        if !predecessors.contains(&id) {
            predecessors.push(id);
        }
    }
    for predecessor in &predecessors {
        if let Some(refusal) = supersession_refusal(rec, predecessor, replacement)? {
            let mut refusal = refusal;
            refusal.set(
                "predecessors",
                Py::List(predecessors.iter().map(Py::str).collect()),
            );
            return Ok(refused(refusal));
        }
    }
    let mut links = Vec::new();
    for predecessor in &predecessors {
        links.push((
            predecessor.clone(),
            link(
                rec,
                world,
                replacement,
                predecessor,
                SUPERSEDES,
                dict([("reason", Py::str(because))]),
                actor,
                false,
            )?,
        ));
        if let Some(mut refusal) = carry(rec, world, predecessor, replacement, actor, false)? {
            refusal.set(
                "predecessors",
                Py::List(predecessors.iter().map(Py::str).collect()),
            );
            return Ok(refused(refusal));
        }
    }
    let link_map = Py::Dict(links.iter().map(|(k, v)| (k.clone(), Py::str(v))).collect());
    let oid = act_at(
        rec,
        world.now,
        world.new_id,
        actor,
        "material-superseded",
        None,
        None,
        None,
        Py::str(because),
        None,
        predecessors.iter().map(Py::str).collect(),
        dict([
            ("replacement", Py::str(replacement)),
            ("links", link_map.clone()),
        ]),
    )?;
    let mut answers = dict([
        ("answers", Py::List(Vec::new())),
        ("answers_a_request", Py::Bool(false)),
    ]);
    for predecessor in &predecessors {
        let more = answered_asks(rec, world, predecessor, actor, "superseded")?;
        if let Some(extra) = more.get("answers").and_then(Py::as_list) {
            let mut all = answers
                .get("answers")
                .and_then(Py::as_list)
                .unwrap_or_default()
                .to_vec();
            all.extend_from_slice(extra);
            answers.set("answers", Py::List(all));
        }
    }
    if matches!(answers.get("answers"), Some(Py::List(a)) if !a.is_empty()) {
        answers.set("answers_a_request", Py::Bool(true));
        answers.set("say", Py::str("The request to you is answered."));
    }
    let replaced = Py::Dict(
        predecessors
            .iter()
            .map(|p| Ok((p.clone(), versions::standing_py(rec, p)?)))
            .collect::<R<Vec<_>>>()?,
    );
    Ok(Ok(Decision::Answered(merge(
        dict([
            ("entry", Py::str(&asked.entry)),
            ("superseded_by", Py::str(replacement)),
            ("link", Py::str(&links[0].1)),
            ("act", Py::str(oid)),
            (
                "predecessors",
                Py::List(predecessors.iter().map(Py::str).collect()),
            ),
            ("links", link_map),
            ("standing", versions::standing_py(rec, &asked.entry)?),
            ("replaced", replaced),
            (
                "replacement_standing",
                versions::standing_py(rec, replacement)?,
            ),
        ]),
        answers,
    ))))
}

fn establish_replacement(
    rec: &mut Rec<'_, '_>,
    world: &mut World<'_>,
    asked: &Asked,
    actor: &str,
    because: &str,
) -> R<Result<Decision, Decision>> {
    let Some(replacement) = asked.body.get("replacement").and_then(Py::as_str) else {
        return Ok(refused(dict([
            (
                "error",
                Py::str(
                    "establishing a replacement needs the proposed successor, and this record holds no such entry",
                ),
            ),
            ("replacement", Py::None),
            ("entry", Py::str(&asked.entry)),
        ])));
    };
    if rec.entry(replacement)?.is_none() {
        return Ok(refused(dict([
            (
                "error",
                Py::str(
                    "establishing a replacement needs the proposed successor, and this record holds no such entry",
                ),
            ),
            ("replacement", Py::str(replacement)),
            ("entry", Py::str(&asked.entry)),
        ])));
    }
    let named = proposed_predecessors(rec, replacement)?;
    if !named.contains(&asked.entry) {
        return Ok(refused(dict([
            (
                "error",
                Py::str(
                    "nothing in the record says this was proposed as a replacement for that. Superseding material nobody proposed against it is the supersede act, which says so plainly.",
                ),
            ),
            ("entry", Py::str(&asked.entry)),
            ("replacement", Py::str(replacement)),
            (
                "proposed_to_replace",
                Py::List(named.iter().map(Py::str).collect()),
            ),
        ])));
    }
    if let Some(refusal) = falsifier_refusal(rec, replacement, &asked.body)? {
        let mut refusal = refusal;
        refusal.set("act", Py::str(asked.act.word()));
        refusal.set("entry", Py::str(&asked.entry));
        refusal.set("replacement", Py::str(replacement));
        return Ok(refused(refusal));
    }
    let (predecessors, chosen_by) = match asked.body.get("also_replaces") {
        None => {
            let mut all = vec![asked.entry.clone()];
            for id in &named {
                if !all.contains(id) {
                    all.push(id.clone());
                }
            }
            (all, "the proposal")
        }
        Some(Py::Str(id)) => (vec![asked.entry.clone(), id.clone()], "the caller"),
        Some(Py::List(ids)) => {
            let mut all = vec![asked.entry.clone()];
            for id in ids.iter().filter_map(Py::as_str) {
                if !all.iter().any(|held| held == id) {
                    all.push(id.to_owned());
                }
            }
            (all, "the caller")
        }
        _ => return fwd("an also_replaces shape Python diagnoses"),
    };
    for predecessor in &predecessors {
        if rec.entry(predecessor)?.is_none() {
            return Ok(refused(dict([
                ("error", Py::str("the record holds no such entry")),
                ("entry", Py::str(predecessor)),
                (
                    "predecessors",
                    Py::List(predecessors.iter().map(Py::str).collect()),
                ),
            ])));
        }
    }
    let predecessor_refs: Vec<Option<&str>> = predecessors
        .iter()
        .map(|predecessor| Some(predecessor.as_str()))
        .collect();
    if let Some(mut refusal) = versions::inert_refusal(rec, &predecessor_refs)? {
        refusal.set("act", Py::str(asked.act.word()));
        refusal.set(
            "predecessors",
            Py::List(predecessors.iter().map(Py::str).collect()),
        );
        return Ok(refused(refusal));
    }
    let placed_at = {
        let mut out = Vec::new();
        for predecessor in &predecessors {
            for place in placements(rec, predecessor)? {
                if !out.contains(&place) {
                    out.push(place);
                }
            }
        }
        out
    };
    let established = if versions::standing_of(rec, replacement)?.stands {
        None
    } else {
        Some(establish(
            rec,
            world,
            replacement,
            actor,
            if because.is_empty() {
                "the proposed replacement was accepted"
            } else {
                because
            },
            true,
        )?)
    };
    // WHAT EACH PLACE DECLARES IS CARRIED, and a place the replacement already holds is compared,
    // never skipped silently (delivery-fix F1).
    let carried = match succession_placements(rec, &predecessors, replacement)? {
        Ok(carried) => carried,
        Err(mut refusal) => {
            refusal.set(
                "predecessors",
                Py::List(predecessors.iter().map(Py::str).collect()),
            );
            refusal.set("replacement", Py::str(replacement));
            return Ok(refused(refusal));
        }
    };
    for placed in &carried {
        link(
            rec,
            world,
            replacement,
            &placed.place,
            SCOPED_TO,
            placed.body("inherited from the material this replaces"),
            actor,
            true,
        )?;
    }
    for predecessor in &predecessors {
        let refusal = supersession_refusal(rec, predecessor, replacement)?;
        let refusal = refusal.or_else(|| (!named.contains(predecessor)).then(|| dict([
            ("error", Py::str("nothing in the record says this was proposed as a replacement for that. Superseding material nobody proposed against it is the supersede act, which says so plainly.")),
            ("entry", Py::str(predecessor)),
            ("proposed_to_replace", Py::List(named.iter().map(Py::str).collect())),
        ])));
        if let Some(mut refusal) = refusal {
            refusal.set(
                "predecessors",
                Py::List(predecessors.iter().map(Py::str).collect()),
            );
            refusal.set("replacement", Py::str(replacement));
            return Ok(refused(refusal));
        }
    }
    let why = if because.is_empty() {
        "the proposed replacement was accepted"
    } else {
        because
    };
    let mut links = Vec::new();
    for predecessor in &predecessors {
        links.push((
            predecessor.clone(),
            link(
                rec,
                world,
                replacement,
                predecessor,
                SUPERSEDES,
                dict([("reason", Py::str(why))]),
                actor,
                true,
            )?,
        ));
        if let Some(mut refusal) = carry(rec, world, predecessor, replacement, actor, true)? {
            refusal.set(
                "predecessors",
                Py::List(predecessors.iter().map(Py::str).collect()),
            );
            refusal.set("replacement", Py::str(replacement));
            return Ok(refused(refusal));
        }
    }
    let link_map = Py::Dict(links.iter().map(|(k, v)| (k.clone(), Py::str(v))).collect());
    let mut detail = dict([
        ("replacement", Py::str(replacement)),
        ("links", link_map.clone()),
        (
            "predecessors",
            Py::List(predecessors.iter().map(Py::str).collect()),
        ),
        (
            "established",
            established.as_ref().map_or(Py::None, Py::str),
        ),
        (
            "placed_at",
            Py::List(placed_at.iter().map(Py::str).collect()),
        ),
    ]);
    if let Some(f) = asked
        .body
        .get("falsifier")
        .and_then(Py::as_str)
        .filter(|s| !s.trim().is_empty())
    {
        detail.set("falsifier", Py::str(f.trim()));
    }
    detail.set("from_proposal", Py::Bool(true));
    detail.set("predecessors_chosen_by", Py::str(chosen_by));
    let oid = act_at(
        rec,
        world.now,
        world.new_id,
        actor,
        "material-superseded",
        None,
        None,
        None,
        Py::str(because),
        None,
        predecessors
            .iter()
            .map(Py::str)
            .chain(std::iter::once(Py::str(replacement)))
            .collect(),
        detail,
    )?;
    let replaced = Py::Dict(
        predecessors
            .iter()
            .map(|p| Ok((p.clone(), versions::standing_py(rec, p)?)))
            .collect::<R<Vec<_>>>()?,
    );
    let mut answer = dict([
        ("entry", Py::str(&asked.entry)),
        ("superseded_by", Py::str(replacement)),
        ("replacement", Py::str(replacement)),
        (
            "established",
            established.as_ref().map_or(Py::None, Py::str),
        ),
        ("act", Py::str(oid)),
        ("link", Py::str(&links[0].1)),
        ("links", link_map),
        (
            "predecessors",
            Py::List(predecessors.iter().map(Py::str).collect()),
        ),
        ("predecessors_chosen_by", Py::str(chosen_by)),
        (
            "placed_at",
            Py::List(placed_at.iter().map(Py::str).collect()),
        ),
        ("standing", versions::standing_py(rec, &asked.entry)?),
        ("state", Py::str("ended")),
        ("replaced", replaced),
        (
            "replacement_standing",
            versions::standing_py(rec, replacement)?,
        ),
        (
            "one_act",
            Py::str(
                "the successor was established and every predecessor it replaced was ended together. Past delivery records that name the old material stay exactly as they are.",
            ),
        ),
        (
            "kept",
            Py::str(
                "the proposal is still in the record and still says it was proposed; any competing proposal is untouched and still readable.",
            ),
        ),
    ]);
    for predecessor in &predecessors {
        answer = merge(
            answer,
            answered_asks(rec, world, predecessor, actor, "superseded")?,
        );
    }
    Ok(Ok(Decision::Answered(answer)))
}

fn shown_alias(rec: &mut Rec<'_, '_>, who: Option<&str>) -> R<Py> {
    let Some(who) = who.filter(|who| !who.is_empty()) else {
        return Ok(Py::None);
    };
    let Some(row) = versions::entry_row(rec, who)? else {
        return Ok(Py::str(who));
    };
    if row.def_name.as_deref() != Some("participant") {
        return Ok(Py::str(who));
    }
    let body = match versions::line_of(rec, who)?
        .and_then(|line| line.versions.last().map(|entry| entry.body_json.clone()))
        .and_then(|body| mentis_record::pyjson::loads(&body))
    {
        Some(body) => body,
        None => row.body,
    };
    Ok(body
        .get("alias")
        .and_then(Py::as_str)
        .filter(|alias| !alias.is_empty())
        .map_or_else(|| Py::str(who), Py::str))
}

fn link_view(rec: &mut Rec<'_, '_>, row: &LinkViewRow) -> R<Py> {
    Ok(dict([
        ("link", Py::str(&row.id)),
        ("relation", Py::str(&row.relation)),
        ("from", Py::str(&row.from)),
        ("to", Py::str(&row.to)),
        (
            "reason",
            row.body.get("reason").cloned().unwrap_or(Py::None),
        ),
        ("by", Py::opt_str(row.by.as_deref())),
        ("by_alias", shown_alias(rec, row.by.as_deref())?),
        ("written_by", Py::opt_str(row.written_by.as_deref())),
        ("at", row.at.clone()),
    ]))
}

fn disputes_of(rec: &mut Rec<'_, '_>, entry: &str) -> R<Py> {
    let mut rows = Vec::new();
    let mut odd = false;
    rec.tx
        .query(DISPUTE_ROWS, &[Param::Text(entry)], &mut |row| {
            let at = match row.value(7)? {
                Value::Real(value) => Py::Float(value),
                Value::Integer(value) => Py::int(value),
                _ => {
                    odd = true;
                    return Ok(Flow::Stop);
                }
            };
            let (Some(id), Some(relation), Some(from), Some(to), Some(body)) = (
                text_col(row, 0)?,
                text_col(row, 1)?,
                text_col(row, 2)?,
                text_col(row, 3)?,
                json_col(row, 4)?,
            ) else {
                odd = true;
                return Ok(Flow::Stop);
            };
            rows.push(LinkViewRow {
                id,
                relation,
                from,
                to,
                body,
                by: text_col(row, 5)?,
                written_by: text_col(row, 6)?,
                at,
            });
            Ok(Flow::Continue)
        })?;
    if odd {
        return fwd("a dispute link Python reads its own way");
    }
    let mut out = Vec::new();
    for dispute in rows.iter().filter(|row| row.relation == DISPUTES) {
        let aside = rows.iter().find(|row| {
            row.relation == SUPPORTS
                && row.body.get("sets_aside").and_then(Py::as_str) == Some(&dispute.id)
        });
        let back = rows.iter().find(|row| {
            row.relation == "withdraws"
                && row.body.get("dispute").and_then(Py::as_str) == Some(&dispute.id)
        });
        let mut view = link_view(rec, dispute)?;
        view.set("disputed_by", Py::str(&dispute.from));
        view.set(
            "set_aside",
            match aside {
                Some(row) => link_view(rec, row)?,
                None => Py::None,
            },
        );
        view.set(
            "withdrawn",
            match back {
                Some(row) => link_view(rec, row)?,
                None => Py::None,
            },
        );
        view.set("open", Py::Bool(aside.is_none() && back.is_none()));
        out.push(view);
    }
    Ok(Py::List(out))
}

fn set_aside(
    rec: &mut Rec<'_, '_>,
    world: &mut World<'_>,
    asked: &Asked,
    actor: &str,
    because: &str,
) -> R<Result<Decision, Decision>> {
    let dispute = asked.body.get("dispute").and_then(Py::as_str);
    let mut row = None;
    if let Some(dispute) = dispute {
        rec.tx.query(LINK_ROW, &[Param::Text(dispute)], &mut |r| {
            row = Some((
                text_col(r, 0)?,
                text_col(r, 1)?,
                text_col(r, 2)?,
                json_col(r, 3)?,
            ));
            Ok(Flow::Stop)
        })?;
    }
    let valid = matches!(&row, Some((Some(_), Some(to), Some(rel), _))
        if to == &asked.entry && rel == DISPUTES);
    if !valid {
        return Ok(refused(dict([
            (
                "error",
                Py::str(
                    "name the dispute being set aside: a `disputes` link recorded against this entry",
                ),
            ),
            ("entry", Py::str(&asked.entry)),
            ("dispute", dispute.map_or(Py::None, Py::str)),
        ])));
    }
    let objection = row.and_then(|r| r.0).unwrap();
    if let Some(refusal) = versions::inert_refusal(rec, &[Some(&objection)])? {
        let mut refusal = refusal;
        refusal.set("act", Py::str(asked.act.word()));
        return Ok(refused(refusal));
    }
    let dispute = dispute.unwrap();
    let mut withdrawn = None;
    let mut prior = None;
    rec.tx
        .query(RESOLUTIONS, &[Param::Text(&asked.entry)], &mut |r| {
            let id = text_col(r, 0)?;
            let relation = text_col(r, 1)?;
            let body = json_col(r, 2)?;
            if relation.as_deref() == Some("withdraws")
                && body
                    .as_ref()
                    .and_then(|b| b.get("withdraws"))
                    .and_then(Py::as_str)
                    == Some(dispute)
            {
                withdrawn = id.clone();
            }
            if relation.as_deref() == Some(SUPPORTS)
                && body
                    .as_ref()
                    .and_then(|b| b.get("sets_aside"))
                    .and_then(Py::as_str)
                    == Some(dispute)
            {
                prior = id;
            }
            Ok(Flow::Continue)
        })?;
    if let Some(withdrawn) = withdrawn {
        return Ok(refused(dict([
            (
                "error",
                Py::str(
                    "that challenge was withdrawn by the participant who made it; there is nothing left to set aside",
                ),
            ),
            ("entry", Py::str(&asked.entry)),
            ("dispute", Py::str(dispute)),
            ("withdrawn", Py::str(withdrawn)),
        ])));
    }
    if let Some(prior) = prior {
        return Ok(refused(dict([
            ("error", Py::str("that dispute has already been set aside")),
            ("entry", Py::str(&asked.entry)),
            ("dispute", Py::str(dispute)),
            ("set_aside", Py::str(prior)),
        ])));
    }
    let support = link(
        rec,
        world,
        &objection,
        &asked.entry,
        SUPPORTS,
        dict([
            ("reason", Py::str(because)),
            ("sets_aside", Py::str(dispute)),
        ]),
        actor,
        false,
    )?;
    let oid = act_at(
        rec,
        world.now,
        world.new_id,
        actor,
        "dispute-set-aside",
        None,
        None,
        None,
        Py::str(because),
        None,
        vec![Py::str(&asked.entry)],
        dict([("dispute", Py::str(dispute)), ("link", Py::str(&support))]),
    )?;
    let answer = dict([
        ("entry", Py::str(&asked.entry)),
        ("dispute", Py::str(dispute)),
        ("set_aside", Py::str(support)),
        ("act", Py::str(oid)),
        ("standing", versions::standing_py(rec, &asked.entry)?),
        ("disputes", disputes_of(rec, &asked.entry)?),
        (
            "erases",
            Py::str(
                "nothing. The challenge is still recorded and still says what it said; what is recorded is that it was answered and the material held.",
            ),
        ),
    ]);
    Ok(Ok(Decision::Answered(merge(
        answer,
        answered_asks(rec, world, &asked.entry, actor, "dispute set aside")?,
    ))))
}

fn job(
    tx: &mut Txn<'_>,
    root: &std::path::Path,
    asked: &Asked,
    now: f64,
    new_id: &mut dyn FnMut(&str) -> String,
) -> R<Result<Decision, Decision>> {
    let rec = &mut Rec::new(tx, root);
    if rec.entry(&asked.entry)?.is_none() {
        return Ok(refused(dict([
            ("error", Py::str("the record holds no such entry")),
            ("entry", Py::str(&asked.entry)),
        ])));
    }
    let actor = match attributed(rec, &asked.body)? {
        Ok(actor) => actor,
        Err(answer) => return Ok(refused(answer)),
    };
    let brain_owner = owner(rec)?;
    if matches!(asked.act, Act::Adopt | Act::Decline) && brain_owner.as_deref() != Some(&actor) {
        return Ok(refused(error_at(
            "only the owner may adopt or decline adoption",
            &asked.entry,
            asked.act,
        )));
    }
    if asked.act == Act::SetAside && brain_owner.as_deref() != Some(&actor) {
        return Ok(refused(error_at(
            "only the owner may set aside a challenge; the participant who made it may withdraw it (withdraw-challenge)",
            &asked.entry,
            asked.act,
        )));
    }
    let also = match asked.body.get("also_replaces") {
        None | Some(Py::None) => Vec::new(),
        Some(Py::Str(id)) => vec![id.as_str()],
        Some(Py::List(ids)) => ids.iter().filter_map(Py::as_str).collect(),
        _ => return fwd("an also_replaces shape Python diagnoses"),
    };
    let mut guarded = vec![
        Some(asked.entry.as_str()),
        asked.body.get("replacement").and_then(Py::as_str),
    ];
    guarded.extend(also.iter().copied().map(Some));
    if let Some(mut refusal) = versions::inert_refusal(rec, &guarded)? {
        refusal.set("act", Py::str(asked.act.word()));
        return Ok(refused(refusal));
    }
    if matches!(asked.act, Act::Supersede | Act::EstablishReplacement)
        && let Some(mut refusal) = versions::conversation_line_refusal(rec, &guarded)?
    {
        refusal.set("act", Py::str(asked.act.word()));
        return Ok(refused(refusal));
    }
    let because = match asked.act {
        Act::Adopt | Act::Decline | Act::SetAside => match reason(&asked.body) {
            Ok(s) => s,
            Err(mut refusal) => {
                if asked.act == Act::SetAside {
                    refusal = dict([
                        (
                            "error",
                            Py::str(
                                "setting a dispute aside says why: it is an answer to an argument, not a dismissal of one",
                            ),
                        ),
                        ("entry", Py::str(&asked.entry)),
                        ("needs", Py::str("because")),
                    ]);
                } else {
                    refusal.set("entry", Py::str(&asked.entry));
                    refusal.set("act", Py::str(asked.act.word()));
                }
                return Ok(refused(refusal));
            }
        },
        _ => match standing_reason(&asked.body, asked.act) {
            Ok(s) => s,
            Err(refusal) => return Ok(refused(refusal)),
        },
    };
    if asked.act.confers() && brain_owner.as_ref().is_some_and(|owner| owner != &actor) {
        let owner = brain_owner.unwrap();
        return Ok(refused(dict([
            (
                "error",
                Py::str(format!(
                    "only the owner may {}: it confers standing, and this act names {}, who is not the owner. Ask for adoption instead (request-adoption)",
                    asked.act.word().replace('-', " "),
                    repr(&actor)?,
                )),
            ),
            ("entry", Py::str(&asked.entry)),
            ("act", Py::str(asked.act.word())),
            ("attributed_to", Py::str(&actor)),
            ("owner", Py::str(owner)),
        ])));
    }
    let mut world = World { now, root, new_id };
    match asked.act {
        Act::Adopt => adopt(rec, &mut world, asked, &actor, &because),
        Act::Decline => decline(rec, &mut world, asked, &actor, &because),
        Act::Establish => establish_act(rec, &mut world, asked, &actor, &because),
        Act::SetAside => set_aside(rec, &mut world, asked, &actor, &because),
        Act::Supersede => supersede(rec, &mut world, asked, &actor, &because),
        Act::EstablishReplacement => {
            establish_replacement(rec, &mut world, asked, &actor, &because)
        }
    }
}

pub fn run(
    writer: &Writer,
    asked: Asked,
    root: PathBuf,
    now: f64,
    mut new_id: Box<dyn FnMut(&str) -> String + Send>,
) -> Result<Decision, WriteError> {
    let rolled_back: Arc<Mutex<Option<Decision>>> = Arc::default();
    let said = rolled_back.clone();
    let ran = writer.run(move |tx| {
        let undone = match job(tx, &root, &asked, now, &mut *new_id) {
            Ok(Ok(done)) => return Ok(done),
            Ok(Err(refused)) => refused,
            Err(Stop::Forward(why)) => Decision::Forward(why),
            Err(Stop::Write(error)) => return Err(error),
        };
        *said.lock().unwrap_or_else(PoisonError::into_inner) = Some(undone);
        Err(WriteError::Refused {
            detail: "entry governance: nothing to write".into(),
        })
    });
    let ran = match rolled_back
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .take()
    {
        Some(decision) => return Ok(decision),
        None => ran?,
    };
    if let Decision::Answered(answer) = &ran {
        crate::entry_writes::reconcile_answered(writer, answer);
    }
    Ok(ran)
}
