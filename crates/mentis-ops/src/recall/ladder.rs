//! What travels with recalled material: `conversation/ladder.py` as delivery reads it -- the
//! trailer (who recorded it, its basis, limits, outcomes, open challenges and status), why
//! governing material holds, what a matched entry brings with it, and what may not be offered.
//!
//! Every read is of the ids asked about, a relation at a time for all of them. Nothing here walks
//! the record.

use std::collections::{BTreeMap, HashMap, HashSet};

use mentis_record::{Flow, Id, Param, ReadScope, RecordError, Value};
use mentis_rules::{Standing, standing_many};
use sha2::{Digest, Sha256};

use crate::pyjson::{Py, dict, loads};
use crate::python;
use crate::vocabulary::Vocabulary;
use crate::window::Window;
use crate::window::reads::{self, text};
use crate::OpError;

const ENTRIES: &str = "SELECT id,family,def_name,def_version,body,seq,attributed_to,recorded_at,\
     link_relation FROM entry WHERE id IN (SELECT value FROM json_each(?1))";
pub(super) const ENTRIES_BY_SEQ: &str = "SELECT id,family,def_name,def_version,body,seq,\
     attributed_to,recorded_at,link_relation FROM entry \
     WHERE seq IN (SELECT value FROM json_each(?1))";
/// `corpus.links(relation=r, frm=ids)` for several relations at once. The relation is not offered
/// to the planner: an index led by it would walk every link of that kind.
const LINKS_FROM: &str = "SELECT id,link_from,link_to,link_relation,body,attributed_to,\
     recorded_at,seq FROM entry WHERE link_from IN (SELECT value FROM json_each(?1)) \
       AND +link_relation IN (SELECT value FROM json_each(?2)) ORDER BY seq";
const LINKS_TO: &str = "SELECT id,link_from,link_to,link_relation,body,attributed_to,\
     recorded_at,seq FROM entry WHERE link_to IN (SELECT value FROM json_each(?1)) \
       AND +link_relation IN (SELECT value FROM json_each(?2)) ORDER BY seq";
const RECORDING_ACTS: &str = "SELECT l.link_to,o.id,o.at,o.actor,o.act,o.conversation,o.turn, \
     o.execution,o.runtime,o.detail FROM entry l JOIN operational o ON o.id = l.link_from \
     WHERE l.link_to IN (SELECT value FROM json_each(?1)) AND +l.link_relation = 'produced' \
     ORDER BY l.seq";

pub(super) const STATEMENTS: &[&str] = &[
    ENTRIES,
    ENTRIES_BY_SEQ,
    LINKS_FROM,
    LINKS_TO,
    RECORDING_ACTS,
];

const DISPUTES: &str = "disputes";
const SUPPORTS: &str = "supports";
const WITHDRAWS: &str = "withdraws";
const PROPOSES: &str = "proposes";
const DECLINES: &str = "declines";
const DERIVED_FROM: &str = "derived-from";
const OUTCOME_OF: &str = "outcome-of";
const IN_CONTEXT: &str = "in-context";
const GROUNDS: &[&str] = &[DERIVED_FROM, "extracted-from", OUTCOME_OF, IN_CONTEXT];
/// Kinds whose deletion ends a whole line (`ROOT_IDENTITY`).
const ROOT_IDENTITY: &[&str] = &["contribution", "topic"];
const TRAILER_OUTCOMES: usize = 3;
/// `EXCERPT_BYTES`.
const EXCERPT_BYTES: i128 = 400;
const LOCATOR: &str = "mentis-held:sha256:";

fn not_owned(why: &str) -> OpError {
    OpError::NotOwned {
        why: format!("recall: {why}"),
    }
}

/// One entry as `corpus.read` gives it.
#[derive(Clone, Debug)]
pub(super) struct Held {
    pub id: String,
    pub family: String,
    pub kind: Option<String>,
    pub version: Option<i64>,
    pub body: Py,
    pub seq: i64,
    pub attributed_to: Option<String>,
    /// As stored: what a row says, and what orders it.
    pub recorded_at: Py,
    pub is_link: bool,
}

impl Held {
    pub fn at(&self) -> f64 {
        reads::as_f64(&self.recorded_at)
    }

    /// `_kind_of`.
    pub fn kind_of(&self) -> &str {
        self.kind
            .as_deref()
            .filter(|kind| !kind.is_empty())
            .unwrap_or("entry")
    }

    fn is_node(&self) -> bool {
        self.family == "entry" && !self.is_link
    }

    /// `(body or {}).get(name)`.
    pub fn field(&self, name: &str) -> Result<Option<&Py>, OpError> {
        member(&self.body, name)
    }
}

/// `(value or {}).get(name)`.
fn member<'a>(value: &'a Py, name: &str) -> Result<Option<&'a Py>, OpError> {
    match value {
        Py::Dict(_) => Ok(value.get(name)),
        other if !other.truthy() => Ok(None),
        _ => Err(not_owned("a body that isn't an object")),
    }
}

fn decoded(body: Option<String>) -> Result<Py, RecordError> {
    match body {
        None => Ok(Py::None),
        Some(body) => loads(&body).ok_or_else(|| RecordError::Sqlite {
            detail: "a recalled body is not JSON".into(),
        }),
    }
}

fn whole(value: Value<'_>) -> Option<i64> {
    match value {
        Value::Integer(value) => Some(value),
        _ => None,
    }
}

fn read_entries(
    scope: &mut dyn ReadScope,
    sql: &'static str,
    list: &str,
) -> Result<Vec<Held>, OpError> {
    let mut out = Vec::new();
    scope.query(sql, &[Param::Text(list)], &mut |row| {
        out.push(Held {
            id: text(row, 0)?.unwrap_or_default(),
            family: text(row, 1)?.unwrap_or_default(),
            kind: text(row, 2)?,
            version: whole(row.value(3)?),
            body: decoded(text(row, 4)?)?,
            seq: whole(row.value(5)?).unwrap_or_default(),
            attributed_to: text(row, 6)?,
            recorded_at: reads::number(row, 7)?,
            is_link: text(row, 8)?.is_some(),
        });
        Ok(Flow::Continue)
    })?;
    Ok(out)
}

/// The entries these ids name; an id the record doesn't hold is absent.
pub(super) fn entries(
    scope: &mut dyn ReadScope,
    ids: &[String],
) -> Result<HashMap<String, Held>, OpError> {
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    let list = mentis_rules::id_list(ids.iter().map(String::as_str));
    Ok(read_entries(scope, ENTRIES, &list)?
        .into_iter()
        .map(|held| (held.id.clone(), held))
        .collect())
}

pub(super) fn entries_by_seq(
    scope: &mut dyn ReadScope,
    seqs: &[i64],
) -> Result<Vec<Held>, OpError> {
    if seqs.is_empty() {
        return Ok(Vec::new());
    }
    let list = serde_json::to_string(seqs).expect("integers are JSON");
    read_entries(scope, ENTRIES_BY_SEQ, &list)
}

#[derive(Clone, Debug)]
pub(super) struct Link {
    pub id: String,
    pub from: String,
    pub to: String,
    pub relation: String,
    pub body: Py,
    pub by: Option<String>,
    pub recorded_at: Py,
}

impl Link {
    fn at(&self) -> f64 {
        reads::as_f64(&self.recorded_at)
    }

    fn field(&self, name: &str) -> Result<Option<&Py>, OpError> {
        member(&self.body, name)
    }

    /// The field where it says something.
    fn said(&self, name: &str) -> Result<Option<&Py>, OpError> {
        Ok(self.field(name)?.filter(|value| value.truthy()))
    }
}

fn links(
    scope: &mut dyn ReadScope,
    sql: &'static str,
    ids: &[String],
    relations: &[&str],
) -> Result<Vec<Link>, OpError> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let list = mentis_rules::id_list(ids.iter().map(String::as_str));
    let relations = mentis_rules::id_list(relations.iter().copied());
    let mut out = Vec::new();
    scope.query(
        sql,
        &[Param::Text(&list), Param::Text(&relations)],
        &mut |row| {
            out.push(Link {
                id: text(row, 0)?.unwrap_or_default(),
                from: text(row, 1)?.unwrap_or_default(),
                to: text(row, 2)?.unwrap_or_default(),
                relation: text(row, 3)?.unwrap_or_default(),
                body: decoded(text(row, 4)?)?,
                by: text(row, 5)?,
                recorded_at: reads::number(row, 6)?,
            });
            Ok(Flow::Continue)
        },
    )?;
    Ok(out)
}

fn links_from(
    scope: &mut dyn ReadScope,
    ids: &[String],
    relations: &[&str],
) -> Result<Vec<Link>, OpError> {
    links(scope, LINKS_FROM, ids, relations)
}

fn links_to(
    scope: &mut dyn ReadScope,
    ids: &[String],
    relations: &[&str],
) -> Result<Vec<Link>, OpError> {
    links(scope, LINKS_TO, ids, relations)
}

fn grouped(links: Vec<Link>, key: impl Fn(&Link) -> &str) -> HashMap<String, Vec<Link>> {
    let mut out: HashMap<String, Vec<Link>> = HashMap::new();
    for link in links {
        out.entry(key(&link).to_owned()).or_default().push(link);
    }
    out
}

/// `sorted(links, key=recorded_at)`: stable over append order.
fn by_time(links: &mut [Link]) {
    links.sort_by(|left, right| left.at().total_cmp(&right.at()));
}

pub(super) fn standing(
    scope: &mut dyn ReadScope,
    ids: &[String],
) -> Result<HashMap<Id, Standing>, OpError> {
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    let named: Vec<Id> = ids.iter().cloned().map(Id).collect();
    Ok(standing_many(scope, &named, None)?)
}

pub(super) fn stands(held: &HashMap<Id, Standing>, id: &str) -> bool {
    held.get(&Id(id.to_owned())).is_some_and(|state| state.stands)
}

pub(super) fn superseded(held: &HashMap<Id, Standing>, id: &str) -> bool {
    held.get(&Id(id.to_owned()))
        .is_some_and(|state| !state.superseded_by.is_empty())
}

/// `is_act_words` of each: which of these are the words of an act on something else.
pub(super) fn act_words(
    scope: &mut dyn ReadScope,
    ids: &[String],
) -> Result<HashSet<String>, OpError> {
    let mut out = HashSet::new();
    for link in links_from(
        scope,
        ids,
        &[DISPUTES, PROPOSES, DECLINES, WITHDRAWS, SUPPORTS],
    )? {
        if link.relation != SUPPORTS || link.said("sets_aside")?.is_some() {
            out.insert(link.from);
        }
    }
    Ok(out)
}

/// One entry a matched entry brings: what was concluded from it, or how that went when tried.
#[derive(Clone, Debug)]
pub(super) struct Neighbour {
    pub id: String,
    pub relation: &'static str,
    pub via: String,
}

/// `neighbourhood` of each parent, in record order.
pub(super) fn neighbourhoods(
    scope: &mut dyn ReadScope,
    parents: &[String],
) -> Result<HashMap<String, Vec<Neighbour>>, OpError> {
    let mut derived = grouped(links_to(scope, parents, &[DERIVED_FROM])?, |link| &link.to);
    let children: Vec<String> = derived
        .values()
        .flatten()
        .map(|link| link.from.clone())
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    let mut outcomes = grouped(links_to(scope, &children, &[OUTCOME_OF])?, |link| &link.to);
    for links in outcomes.values_mut() {
        by_time(links);
    }
    let mut out = HashMap::new();
    for parent in parents {
        let mut seen: HashSet<&str> = HashSet::from([parent.as_str()]);
        let mut brought = Vec::new();
        if let Some(links) = derived.get_mut(parent) {
            by_time(links);
        }
        for link in derived.get(parent).map(Vec::as_slice).unwrap_or(&[]) {
            if !seen.insert(&link.from) {
                continue;
            }
            brought.push(Neighbour {
                id: link.from.clone(),
                relation: DERIVED_FROM,
                via: parent.clone(),
            });
            for outcome in outcomes.get(&link.from).map(Vec::as_slice).unwrap_or(&[]) {
                if seen.insert(&outcome.from) {
                    brought.push(Neighbour {
                        id: outcome.from.clone(),
                        relation: OUTCOME_OF,
                        via: link.from.clone(),
                    });
                }
            }
        }
        out.insert(parent.clone(), brought);
    }
    Ok(out)
}

/// Why a recorded neighbour may not be offered, by what ended it: `deleted` where a deletion
/// superseded it, else `superseded` (`adoption_status`'s first two answers).
pub(super) fn ended_by(
    scope: &mut dyn ReadScope,
    held: &Held,
    standing: &HashMap<Id, Standing>,
) -> Result<Option<&'static str>, OpError> {
    if held.is_node() && ROOT_IDENTITY.contains(&held.kind_of()) {
        return Err(not_owned("a recalled Turn or Topic's line"));
    }
    let Some(state) = standing.get(&Id(held.id.clone())) else {
        return Ok(None);
    };
    if state.superseded_by.is_empty() {
        return Ok(None);
    }
    if held.is_node() {
        let successors: Vec<String> = state.superseded_by.iter().map(|id| id.0.clone()).collect();
        let successors = entries(scope, &successors)?;
        if successors
            .values()
            .any(|record| record.is_node() && record.kind.as_deref() == Some("deletion"))
        {
            return Ok(Some("deleted"));
        }
    }
    Ok(Some("superseded"))
}

/// `_text(entry)`.
fn words_of(held: Option<&Held>) -> Result<String, OpError> {
    Ok(match held {
        Some(held) => match held.field("text")? {
            Some(Py::Str(words)) => words.clone(),
            _ => String::new(),
        },
        None => String::new(),
    })
}

fn first_160(text: &str) -> String {
    text.chars().take(160).collect()
}

/// `_label`'s words for an entry basis.
fn basis_label(entry: &Held, vocabulary: &Vocabulary) -> Result<String, OpError> {
    if entry.kind.as_deref() == Some("contribution") {
        let parts = match entry.field("parts")? {
            Some(Py::List(parts)) => parts.as_slice(),
            Some(other) if other.truthy() => return Err(not_owned("parts that aren't a list")),
            _ => &[],
        };
        let mut said = Vec::new();
        for part in parts {
            if !part.is_dict() || part.get("type").and_then(Py::as_str) != Some("text") {
                continue;
            }
            match part.get("text") {
                None => said.push(""),
                Some(Py::Str(words)) => said.push(words.as_str()),
                Some(_) => return Err(not_owned("a Turn's words that aren't text")),
            }
        }
        let said = said.join(" ");
        let first = python::lines(python::strip(&said)).next().unwrap_or("");
        return Ok(first_160(first));
    }
    // `_said`: the pinned definition's declared order says which statement is principal.
    let declared = match entry
        .kind
        .as_deref()
        .and_then(|kind| vocabulary.pinned_fields(kind, entry.version))
    {
        Some(fields) => fields.items_or_none()?,
        None => Vec::new(),
    };
    let body = match &entry.body {
        Py::Dict(body) => body.as_slice(),
        other if !other.truthy() => &[],
        _ => return Err(not_owned("a basis body that isn't an object")),
    };
    let mut order = Vec::new();
    for field in declared {
        if let Some(field) = field.string()? {
            order.push(field);
        }
    }
    order.extend(body.iter().map(|(name, _)| name.clone()));
    for field in order {
        if let Some(Py::Str(value)) = entry.body.get(&field) {
            let value = python::strip(value);
            if !value.is_empty() {
                return Ok(first_160(value));
            }
        }
    }
    Ok(String::new())
}

/// The cited byte range: `re.search(r"\[(\d+):(\d+)\]$", cite or "")`.
fn span_of(cite: &Py) -> Result<Option<(i128, i128)>, OpError> {
    if !cite.truthy() {
        return Ok(None);
    }
    let Py::Str(cite) = cite else {
        return Err(not_owned("a cite that isn't text"));
    };
    let cite = cite.strip_suffix('\n').unwrap_or(cite);
    let Some((_, inside)) = cite
        .strip_suffix(']')
        .and_then(|head| head.rsplit_once('['))
    else {
        return Ok(None);
    };
    let Some((from, to)) = inside.split_once(':') else {
        return Ok(None);
    };
    let digits = |part: &str| !part.is_empty() && part.chars().all(char::is_numeric);
    if !digits(from) || !digits(to) {
        return Ok(None);
    }
    match (from.parse::<i64>(), to.parse::<i64>()) {
        (Ok(from), Ok(to)) => Ok(Some((i128::from(from), i128::from(to)))),
        _ => Err(not_owned("a cited range Python reads")),
    }
}

/// `data[from:to].decode("utf-8").strip() or None` of the held bytes, when the file is there and
/// hashes to its name.
fn excerpt(window: &Window, digest: &str, from: i128, to: i128) -> Result<Py, OpError> {
    let digest_shaped = digest.len() == 64
        && digest
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
    if !digest_shaped {
        return Ok(Py::None);
    }
    let path = window.held_path(digest);
    if !path.is_file() {
        return Ok(Py::None);
    }
    let data = std::fs::read(&path).map_err(|_| not_owned("a held file this can't read yet"))?;
    let got: String = Sha256::digest(&data)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    if got != digest {
        return Ok(Py::None);
    }
    let length = data.len() as i128;
    let from = from.clamp(0, length) as usize;
    let to = to.clamp(0, length) as usize;
    let cut = data.get(from..to.max(from)).unwrap_or(&[]);
    Ok(match std::str::from_utf8(cut) {
        Ok(words) if !python::strip(words).is_empty() => Py::str(python::strip(words)),
        _ => Py::None,
    })
}

/// `_artifact`: an artifact basis as a reader is shown it, with the cited range and excerpt.
fn artifact(
    reference: &str,
    admission: Option<&Held>,
    cite: &Py,
    purged: bool,
    window: Option<&Window>,
) -> Result<(Py, Py, Py), OpError> {
    let span = span_of(cite)?;
    let range = match span {
        Some((from, to)) => Py::List(vec![Py::int(from), Py::int(to)]),
        None => Py::None,
    };
    let Some(admission) = admission.filter(|held| held.family == "admission") else {
        return Ok((Py::None, range, Py::None));
    };
    let body = &admission.body;
    if !body.is_dict() {
        return Err(not_owned("an admission's body that isn't an object"));
    }
    let said = |name: &str| body.get(name).cloned().unwrap_or(Py::None);
    if body.get("content").and_then(Py::as_str) != Some("held") {
        let nothing = dict([
            ("name", Py::None),
            ("size", Py::None),
            ("media_type", Py::None),
            ("url", Py::None),
        ]);
        return Ok((nothing, range, Py::None));
    }
    let envelope = body.get("envelope").filter(|envelope| envelope.truthy());
    if envelope.is_some_and(|envelope| !envelope.is_dict()) {
        // `describe` raises, and `_artifact` shows nothing of it.
        return Ok((Py::None, range, Py::None));
    }
    let of_envelope = |name: &str| {
        envelope
            .and_then(|envelope| envelope.get(name))
            .cloned()
            .unwrap_or(Py::None)
    };
    let shown = dict([
        ("name", of_envelope("claimed_name")),
        ("size", of_envelope("size")),
        ("media_type", said("payload_type")),
        ("url", Py::str(format!("/api/artifacts/{reference}"))),
    ]);
    let quoted = match span {
        Some((from, to)) if !purged && to - from <= EXCERPT_BYTES => {
            let window = window
                .ok_or_else(|| not_owned("an artifact excerpt, read where no files are"))?;
            let digest = body
                .get("locator")
                .and_then(Py::as_str)
                .and_then(|locator| locator.strip_prefix(LOCATOR))
                .unwrap_or("");
            Some((window, digest.to_owned(), from, to))
        }
        _ => None,
    };
    Ok((
        shown,
        range,
        match quoted {
            Some((window, digest, from, to)) => excerpt(window, &digest, from, to)?,
            None => Py::None,
        },
    ))
}

/// `basis_of` of each: what it rests on, oldest first.
pub(super) fn basis_of(
    scope: &mut dyn ReadScope,
    ids: &[String],
    vocabulary: &Vocabulary,
    window: Option<&Window>,
) -> Result<HashMap<String, Vec<Py>>, OpError> {
    let mut links = links_from(scope, ids, GROUNDS)?;
    by_time(&mut links);
    let targets: Vec<String> = links
        .iter()
        .filter(|link| link.to.starts_with("ent-") || link.to.starts_with("adm-"))
        .map(|link| link.to.clone())
        .collect();
    let targets = entries(scope, &targets)?;
    // A purged artifact still shows its name and facts; only its words are gone.
    let admissions: Vec<String> = links
        .iter()
        .filter(|link| link.to.starts_with("adm-"))
        .map(|link| link.to.clone())
        .collect();
    let purged: HashSet<String> = links_to(scope, &admissions, &["purged"])?
        .into_iter()
        .map(|link| link.to)
        .collect();
    let mut out: HashMap<String, Vec<Py>> = HashMap::new();
    for link in links {
        let cite = link.field("cite")?.cloned().unwrap_or(Py::None);
        let (kind, mut label) = match targets
            .get(&link.to)
            .filter(|_| link.to.starts_with("ent-"))
        {
            Some(entry) => (
                Py::opt_str(entry.kind.as_deref()),
                Py::str(basis_label(entry, vocabulary)?),
            ),
            None => (Py::None, Py::str(&link.to)),
        };
        let mut more = Vec::new();
        if link.to.starts_with("adm-") {
            let (shown, range, quoted) = artifact(
                &link.to,
                targets.get(&link.to),
                &cite,
                purged.contains(&link.to),
                window,
            )?;
            if let Some(name) = shown.get("name").filter(|name| name.truthy()) {
                label = name.clone();
            }
            more = vec![("artifact", shown), ("range", range), ("excerpt", quoted)];
        }
        let mut row = dict([
            ("ref", Py::str(&link.to)),
            ("relation", Py::str(&link.relation)),
            ("kind", kind),
            ("label", label),
            ("cite", cite),
        ]);
        for (name, value) in more {
            row.set(name, value);
        }
        out.entry(link.from).or_default().push(row);
    }
    Ok(out)
}

/// `outcomes_of` of each: its newest three, and how many there are.
pub(super) fn outcomes_of(
    scope: &mut dyn ReadScope,
    ids: &[String],
) -> Result<HashMap<String, (Vec<Py>, usize)>, OpError> {
    let links = links_to(scope, ids, &[OUTCOME_OF])?;
    let outcomes: Vec<String> = links.iter().map(|link| link.from.clone()).collect();
    let held = entries(scope, &outcomes)?;
    let standing = standing(scope, &outcomes)?;
    let mut context: HashMap<String, String> = HashMap::new();
    for link in links_from(scope, &outcomes, &[IN_CONTEXT])? {
        context.entry(link.from).or_insert(link.to);
    }
    let mut rows: HashMap<String, Vec<(f64, Py)>> = HashMap::new();
    for link in links {
        let Some(outcome) = held.get(&link.from) else {
            continue;
        };
        if superseded(&standing, &link.from) {
            continue;
        }
        let said = |name: &str| -> Result<Py, OpError> {
            Ok(outcome.field(name)?.cloned().unwrap_or(Py::None))
        };
        let row = dict([
            ("id", Py::str(&link.from)),
            ("result", said("result")?),
            ("attempted", said("attempted")?),
            ("text", said("text")?),
            (
                "in_context",
                Py::opt_str(context.get(&link.from).map(String::as_str)),
            ),
            ("recorded_at", outcome.recorded_at.clone()),
        ]);
        rows.entry(link.to).or_default().push((outcome.at(), row));
    }
    Ok(rows
        .into_iter()
        .map(|(id, mut rows)| {
            rows.sort_by(|left, right| right.0.total_cmp(&left.0));
            let total = rows.len();
            rows.truncate(TRAILER_OUTCOMES);
            (id, (rows.into_iter().map(|(_, row)| row).collect(), total))
        })
        .collect())
}

/// A reference list's items; Python's `list(value or ())` for the shapes it reads as a list.
fn references(value: Option<&Py>) -> Result<Vec<String>, OpError> {
    match value {
        Some(Py::List(items)) => items
            .iter()
            .map(|item| {
                item.as_str()
                    .map(str::to_owned)
                    .ok_or_else(|| not_owned("challenge evidence that isn't references"))
            })
            .collect(),
        Some(other) if other.truthy() => Err(not_owned("challenge evidence that isn't a list")),
        _ => Ok(Vec::new()),
    }
}

/// `body.get("reason")` equality, for the shapes a reason takes.
fn same_reason(left: &Link, right: &Link) -> Result<bool, OpError> {
    Ok(left.field("reason")? == right.field("reason")?)
}

/// `is_objection_evidence`, given the `disputes` links of the objections asked about.
fn is_objection_evidence(
    support: &Link,
    disputes: &HashMap<String, Vec<Link>>,
) -> Result<bool, OpError> {
    if support.said("sets_aside")?.is_some() {
        return Ok(false);
    }
    for dispute in disputes.get(&support.from).map(Vec::as_slice).unwrap_or(&[]) {
        if dispute.by != support.by {
            continue;
        }
        if !support.body.truthy() || same_reason(support, dispute)? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// `open_challenges` of each.
pub(super) fn open_challenges(
    scope: &mut dyn ReadScope,
    ids: &[String],
) -> Result<HashMap<String, Vec<Py>>, OpError> {
    let links = links_to(scope, ids, &[DISPUTES, SUPPORTS, WITHDRAWS])?;
    // (target, dispute) pairs a set-aside or a withdrawal answered.
    let mut answered: HashSet<(String, String)> = HashSet::new();
    let mut disputes = Vec::new();
    for link in links {
        let naming = match link.relation.as_str() {
            SUPPORTS => "sets_aside",
            WITHDRAWS => "dispute",
            _ => {
                disputes.push(link);
                continue;
            }
        };
        let Some(named) = link.said(naming)? else {
            continue;
        };
        if let Some(named) = named.as_str() {
            answered.insert((link.to.clone(), named.to_owned()));
        }
    }
    disputes.retain(|dispute| !answered.contains(&(dispute.to.clone(), dispute.id.clone())));
    if disputes.is_empty() {
        return Ok(HashMap::new());
    }
    by_time(&mut disputes);
    let objections: Vec<String> = disputes.iter().map(|link| link.from.clone()).collect();
    let held = entries(scope, &objections)?;
    // What a challenge written before `evidence` cites: `supports` links its objection wrote.
    let own = grouped(links_from(scope, &objections, &[DISPUTES])?, |link| &link.from);
    let legacy = grouped(links_from(scope, &objections, &[SUPPORTS])?, |link| &link.from);
    let people: Vec<String> = disputes.iter().filter_map(|link| link.by.clone()).collect();
    let aliases = crate::views::aliases(scope, &people)?;
    let mut out: HashMap<String, Vec<Py>> = HashMap::new();
    for dispute in &disputes {
        let words = words_of(held.get(&dispute.from))?;
        let because = if !words.is_empty() {
            Py::str(words)
        } else {
            dispute.said("reason")?.cloned().unwrap_or_else(|| Py::str(""))
        };
        let mut evidence = references(dispute.field("evidence")?)?;
        for support in legacy.get(&dispute.from).map(Vec::as_slice).unwrap_or(&[]) {
            if support.by == dispute.by && is_objection_evidence(support, &own)? {
                evidence.push(support.to.clone());
            }
        }
        let mut seen = HashSet::new();
        evidence.retain(|reference| seen.insert(reference.clone()));
        let by = dispute.by.as_deref();
        out.entry(dispute.to.clone()).or_default().push(dict([
            ("link", Py::str(&dispute.id)),
            ("objection", Py::str(&dispute.from)),
            ("by", Py::opt_str(by)),
            (
                "by_alias",
                Py::opt_str(by.map(|id| aliases.get(id).map_or(id, String::as_str))),
            ),
            ("because", because),
            (
                "evidence",
                Py::List(evidence.into_iter().map(Py::str).collect()),
            ),
            ("at", dispute.recorded_at.clone()),
            ("resolution", Py::str("open")),
            ("withdrawn", Py::None),
            ("set_aside", Py::None),
        ]));
    }
    Ok(out)
}

/// `support_for` of each: the `supports` links that are support, as the ids they come from.
fn supports_of(
    scope: &mut dyn ReadScope,
    ids: &[String],
) -> Result<HashMap<String, Vec<String>>, OpError> {
    let supports = links_to(scope, ids, &[SUPPORTS])?;
    let sources: Vec<String> = supports.iter().map(|link| link.from.clone()).collect();
    let own = grouped(links_from(scope, &sources, &[DISPUTES])?, |link| &link.from);
    let mut out: HashMap<String, Vec<String>> = HashMap::new();
    for support in supports {
        if support.said("sets_aside")?.is_some() || is_objection_evidence(&support, &own)? {
            continue;
        }
        out.entry(support.to).or_default().push(support.from);
    }
    Ok(out)
}

/// `adoption_status` of material that neither stands nor was superseded.
fn adoption_status(requests: &[Link], declines: &[Link]) -> Result<&'static str, OpError> {
    if requests.is_empty() {
        return Ok("recorded");
    }
    for request in requests {
        let mut closed = false;
        for decline in declines {
            closed |= match decline.said("request")? {
                Some(named) => named.as_str() == Some(request.id.as_str()),
                None => request.at() <= decline.at(),
            };
        }
        if !closed {
            return Ok("adoption_requested");
        }
    }
    Ok("declined")
}

#[derive(Clone, Debug)]
struct RecordingAct {
    id: String,
    at: f64,
    actor: String,
    act: String,
    conversation: Option<String>,
    turn: Option<String>,
    execution: Option<String>,
    runtime: Option<String>,
    detail: Py,
}

/// `_recording_act` of each: the named recording acts in contract order, the earliest of one
/// name; else the first act that produced it.
fn recording_acts(
    scope: &mut dyn ReadScope,
    ids: &[String],
) -> Result<HashMap<String, RecordingAct>, OpError> {
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    let list = mentis_rules::id_list(ids.iter().map(String::as_str));
    let mut raw: HashMap<String, Vec<RecordingAct>> = HashMap::new();
    scope.query(RECORDING_ACTS, &[Param::Text(&list)], &mut |row| {
        let target = text(row, 0)?.unwrap_or_default();
        let at = reads::as_f64(&reads::number(row, 2)?);
        raw.entry(target).or_default().push(RecordingAct {
            id: text(row, 1)?.unwrap_or_default(),
            at,
            actor: text(row, 3)?.unwrap_or_default(),
            act: text(row, 4)?.unwrap_or_default(),
            conversation: text(row, 5)?,
            turn: text(row, 6)?,
            execution: text(row, 7)?,
            runtime: text(row, 8)?,
            detail: decoded(text(row, 9)?)?,
        });
        Ok(Flow::Continue)
    })?;
    let mut out = HashMap::new();
    for (target, acts) in raw {
        let picked = ["material-recorded", "material-proposed"]
            .into_iter()
            .find_map(|name| {
                acts.iter()
                    .filter(|act| act.act == name)
                    .min_by(|left, right| left.at.total_cmp(&right.at))
            })
            .or_else(|| acts.first())
            .cloned();
        if let Some(picked) = picked {
            out.insert(target, picked);
        }
    }
    Ok(out)
}

/// `recorded_by` of each.
fn recorded_by(
    scope: &mut dyn ReadScope,
    held: &HashMap<String, Held>,
    ids: &[String],
) -> Result<HashMap<String, Py>, OpError> {
    let acts = recording_acts(scope, ids)?;
    let participant_of = |id: &String| -> Option<String> {
        acts.get(id)
            .map(|act| act.actor.clone())
            .filter(|actor| !actor.is_empty())
            .or_else(|| held.get(id).and_then(|entry| entry.attributed_to.clone()))
    };
    let people: Vec<String> = ids.iter().filter_map(participant_of).collect();
    let aliases = crate::views::aliases(scope, &people)?;
    let turns: Vec<&str> = acts
        .values()
        .filter_map(|act| act.turn.as_deref())
        .collect();
    let homes = reads::homes_of(scope, &turns)?;
    let numbers = reads::numbers_of(scope, &homes)?;
    let mut conversations: HashSet<String> = acts
        .values()
        .filter_map(|act| act.conversation.clone())
        .collect();
    conversations.extend(homes.values().cloned());
    let mut personas = HashSet::new();
    for act in acts.values() {
        if let Some(Py::Str(persona)) = member(&act.detail, "persona")? {
            if persona.starts_with("ent-") {
                personas.insert(persona.clone());
            }
        }
    }
    let named: Vec<Id> = conversations.into_iter().map(Id).collect();
    let names = mentis_rules::name_reads(scope, &named)?;
    let worn = entries(scope, &personas.into_iter().collect::<Vec<_>>())?;
    let mut out = HashMap::with_capacity(ids.len());
    for id in ids {
        let act = acts.get(id);
        let participant = participant_of(id);
        let participant = participant.as_deref();
        let turn = act.and_then(|act| act.turn.as_deref());
        let conversation = act.and_then(|act| {
            act.conversation
                .as_deref()
                .or_else(|| turn.and_then(|turn| homes.get(turn).map(String::as_str)))
        });
        let conversation_name = match conversation.filter(|id| !id.is_empty()) {
            None => Py::None,
            Some(id) => match names.get(&Id(id.to_owned())) {
                Some(mentis_rules::NameRead::Named(name)) => Py::str(name),
                Some(mentis_rules::NameRead::Unnamed) | None => Py::None,
                Some(mentis_rules::NameRead::NotPlain) => {
                    return Err(not_owned("a Conversation's name that isn't text"));
                }
            },
        };
        let detail = |name: &str| -> Result<Py, OpError> {
            Ok(match act {
                Some(act) => member(&act.detail, name)?.cloned().unwrap_or(Py::None),
                None => Py::None,
            })
        };
        let persona = detail("persona")?;
        let persona_name = match persona.as_str().and_then(|id| worn.get(id)) {
            Some(entry) => entry.field("name")?.cloned().unwrap_or(Py::None),
            None => Py::None,
        };
        let entry = held.get(id);
        out.insert(
            id.clone(),
            dict([
                ("participant", Py::opt_str(participant)),
                (
                    "alias",
                    Py::opt_str(
                        participant
                            .filter(|id| !id.is_empty())
                            .map(|id| aliases.get(id).map_or(id, String::as_str)),
                    ),
                ),
                (
                    "runtime",
                    Py::opt_str(act.and_then(|act| act.runtime.as_deref())),
                ),
                ("model", detail("model")?),
                ("persona", persona),
                ("persona_name", persona_name),
                ("conversation", Py::opt_str(conversation)),
                ("conversation_name", conversation_name),
                ("turn", Py::opt_str(turn)),
                (
                    "number",
                    turn.and_then(|turn| numbers.get(turn))
                        .map_or(Py::None, |number| Py::int(*number)),
                ),
                (
                    "execution",
                    Py::opt_str(act.and_then(|act| act.execution.as_deref())),
                ),
                (
                    "at",
                    entry.map_or(Py::None, |entry| entry.recorded_at.clone()),
                ),
                ("act", Py::opt_str(act.map(|act| act.id.as_str()))),
            ]),
        );
    }
    Ok(out)
}

/// `trailer` of each delivered item: read now, nothing summarised. `ids` name material that stands
/// or was neither superseded nor deleted, which is all the knowledge channel delivers.
pub(super) fn trailers(
    scope: &mut dyn ReadScope,
    held: &HashMap<String, Held>,
    standing: &HashMap<Id, Standing>,
    ids: &[String],
    vocabulary: &Vocabulary,
    window: Option<&Window>,
) -> Result<HashMap<String, Py>, OpError> {
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    let mut by = recorded_by(scope, held, ids)?;
    let mut basis = basis_of(scope, ids, vocabulary, window)?;
    let mut outcomes = outcomes_of(scope, ids)?;
    let mut challenges = open_challenges(scope, ids)?;
    let mut asked = grouped(links_to(scope, ids, &[PROPOSES])?, |link| &link.to);
    let mut declined = grouped(links_to(scope, ids, &[DECLINES])?, |link| &link.to);
    let mut out = HashMap::with_capacity(ids.len());
    for id in ids {
        let status = if stands(standing, id) {
            "adopted"
        } else {
            adoption_status(
                &asked.remove(id).unwrap_or_default(),
                &declined.remove(id).unwrap_or_default(),
            )?
        };
        let limits = match held.get(id) {
            Some(entry) => match entry.field("limits")? {
                Some(Py::Str(limits)) if !python::strip(limits).is_empty() => Py::str(limits),
                _ => Py::None,
            },
            None => Py::None,
        };
        let (latest, total) = outcomes.remove(id).unwrap_or_default();
        out.insert(
            id.clone(),
            dict([
                ("recorded_by", by.remove(id).unwrap_or(Py::None)),
                ("basis", Py::List(basis.remove(id).unwrap_or_default())),
                ("limits", limits),
                ("outcomes", Py::List(latest)),
                ("outcomes_total", Py::int(total)),
                (
                    "challenges",
                    Py::List(challenges.remove(id).unwrap_or_default()),
                ),
                ("status", Py::str(status)),
            ]),
        );
    }
    Ok(out)
}

/// `why_this_holds` for each of these: the evidence on the item and its open challenges, as the
/// note a governing component carries.
pub(super) fn why_this_holds(
    scope: &mut dyn ReadScope,
    ids: &[String],
    vocabulary: &Vocabulary,
    window: Option<&Window>,
) -> Result<HashMap<String, Py>, OpError> {
    let mut out = HashMap::new();
    if ids.is_empty() {
        return Ok(out);
    }
    let supports = supports_of(scope, ids)?;
    let sources: Vec<String> = supports.values().flatten().cloned().collect();
    let sources = entries(scope, &sources)?;
    let mut basis = basis_of(scope, ids, vocabulary, window)?;
    let mut outcomes = outcomes_of(scope, ids)?;
    let mut challenges = open_challenges(scope, ids)?;
    for id in ids {
        let support = supports.get(id).cloned().unwrap_or_default();
        let entry_basis = basis.remove(id).unwrap_or_default();
        let (entry_outcomes, total) = outcomes.remove(id).unwrap_or_default();
        let mut kinds: BTreeMap<String, usize> = BTreeMap::new();
        for source in &support {
            let kind = sources
                .get(source)
                .and_then(|entry| entry.kind.as_deref())
                .filter(|kind| !kind.is_empty())
                .unwrap_or("evidence");
            *kinds.entry(kind.to_owned()).or_default() += 1;
        }
        for item in &entry_basis {
            let kind = item
                .get("kind")
                .and_then(Py::as_str)
                .filter(|kind| !kind.is_empty())
                .unwrap_or("source");
            *kinds.entry(kind.to_owned()).or_default() += 1;
        }
        let mut evidence: Vec<String> = kinds
            .into_iter()
            .map(|(kind, count)| format!("{count} {kind}"))
            .collect();
        if total > 0 {
            let mut results = Vec::new();
            for outcome in &entry_outcomes {
                results.push(match outcome.get("result") {
                    None | Some(Py::None) => "None".to_owned(),
                    Some(Py::Bool(true)) => "True".to_owned(),
                    Some(Py::Bool(false)) => "False".to_owned(),
                    Some(Py::Int(value) | Py::Str(value)) => value.clone(),
                    Some(Py::Float(value)) => crate::pyjson::float_repr(*value),
                    Some(Py::List(_) | Py::Dict(_)) => {
                        return Err(not_owned("an outcome result whose words are Python's"));
                    }
                });
            }
            evidence.push(format!(
                "{total} outcome{} ({})",
                if total == 1 { "" } else { "s" },
                results.join(", ")
            ));
        }
        let why = if evidence.is_empty() {
            Py::None
        } else {
            Py::str(format!("why this holds: {}", evidence.join(", ")))
        };
        out.insert(
            id.clone(),
            dict([
                ("why", why),
                (
                    "supports",
                    Py::List(support.into_iter().map(Py::str).collect()),
                ),
                ("basis", Py::List(entry_basis)),
                ("outcomes", Py::List(entry_outcomes)),
                (
                    "challenges",
                    Py::List(challenges.remove(id).unwrap_or_default()),
                ),
            ]),
        );
    }
    Ok(out)
}
