//! The Epistemic Ladder, read from the record (`mentis/conversation/ladder.py`) and the belief
//! axis beside it (`governance.disputes_of`). Reads only; nothing here is stored.

use std::collections::HashSet;
use std::rc::Rc;

use crate::pyjson::{Py, dict, loads};
use crate::stored::python_says;
use crate::window::Window;
use crate::{OpError, python};

use super::records::{Entry, Records, Written};

pub(crate) const DERIVED_FROM: &str = "derived-from";
pub(crate) const EXTRACTED_FROM: &str = "extracted-from";
pub(crate) const OUTCOME_OF: &str = "outcome-of";
pub(crate) const IN_CONTEXT: &str = "in-context";
pub(crate) const SUPPORTS: &str = "supports";
pub(crate) const DISPUTES: &str = "disputes";
pub(crate) const PROPOSES: &str = "proposes";
pub(crate) const DECLINES: &str = "declines";
pub(crate) const WITHDRAWS: &str = "withdraws";
pub(crate) const PRODUCED: &str = "produced";
pub(crate) const PROPOSES_TO_SUPERSEDE: &str = "proposes-to-supersede";
pub(crate) const SCOPED_TO: &str = "scoped-to";

/// `RECORDING_ACTS`, best first.
const RECORDING_ACTS: [&str; 2] = ["material-recorded", "material-proposed"];
/// `versions.ROOT_IDENTITY`: a Kind whose later versions are the same item.
const ROOT_IDENTITY: [&str; 4] = ["contribution", "topic", "conversation", "participant"];

/// `_ref` as `startswith("ent-")` reads it.
fn is_entry_id(id: &str) -> bool {
    id.starts_with("ent-")
}

pub(crate) fn by_time(links: &mut [Rc<Entry>]) {
    links.sort_by(|a, b| a.recorded_at.total_cmp(&b.recorded_at));
}

// -- small words ----------------------------------------------------------------------------------

/// `_text`: `body["text"]` where it is text.
pub(crate) fn text_of(entry: Option<&Entry>) -> Result<String, OpError> {
    let Some(entry) = entry else {
        return Ok(String::new());
    };
    Ok(entry
        .get("text")?
        .and_then(Py::as_str)
        .unwrap_or_default()
        .to_owned())
}

/// `said_of(body)`: the first stated value, trimmed.
pub(crate) fn said_of(fields: &[(String, Py)]) -> Option<String> {
    fields.iter().find_map(|(_, value)| {
        let words = python::strip(value.as_str()?);
        (!words.is_empty()).then(|| words.to_owned())
    })
}

/// `web.ladder._said`: the principal statement of a body.
pub(crate) fn said(entry: Option<&Entry>) -> Result<String, OpError> {
    let Some(entry) = entry else {
        return Ok(String::new());
    };
    if let Some(words) = entry.get("text")?.and_then(Py::as_str)
        && !python::strip(words).is_empty()
    {
        return Ok(words.to_owned());
    }
    Ok(said_of(entry.fields()?).unwrap_or_default())
}

/// The first `most` characters.
pub(crate) fn first_chars(text: &str, most: usize) -> String {
    text.chars().take(most).collect()
}

/// `governance._said`: an entry's Kind and its principal statement, in the order its own version
/// of the Kind declares.
pub(crate) fn kind_and_words(
    rec: &mut Records<'_>,
    id: &str,
) -> Result<(Option<String>, Option<String>), OpError> {
    let Some(entry) = rec.entry(id)? else {
        return Ok((None, None));
    };
    let vocabulary = rec.vocabulary()?;
    let mut order: Vec<String> = Vec::new();
    if let Some(kind) = entry.kind.as_deref()
        && let Some(fields) = vocabulary.pinned_fields(kind, entry.version)
    {
        for field in fields.items_or_none()? {
            order.push(
                field
                    .string()?
                    .ok_or_else(|| python_says("a Kind's field that isn't a name"))?,
            );
        }
    }
    let body = entry.fields()?;
    for (key, _) in body {
        if !order.contains(key) {
            order.push(key.clone());
        }
    }
    for key in order {
        if let Some(words) = entry.get(&key)?.and_then(Py::as_str) {
            let words = python::strip(words);
            if !words.is_empty() {
                return Ok((entry.kind.clone(), Some(words.to_owned())));
            }
        }
    }
    Ok((entry.kind.clone(), None))
}

/// `_label`: a held reference's Kind and a short statement of it.
pub(crate) fn label(rec: &mut Records<'_>, id: &str) -> Result<(Py, String), OpError> {
    if !is_entry_id(id) {
        return Ok((Py::None, id.to_owned()));
    }
    let Some(entry) = rec.entry(id)? else {
        return Ok((Py::None, id.to_owned()));
    };
    if entry.kind.as_deref() == Some("contribution") {
        let parts = entry.field("parts")?;
        let mut words = Vec::new();
        if parts.truthy() {
            let Some(parts) = parts.as_list() else {
                return Err(python_says("a Turn's parts that aren't a list"));
            };
            for part in parts {
                if part.is_dict() && part.get("type").and_then(Py::as_str) == Some("text") {
                    match part.get("text") {
                        None => words.push(""),
                        Some(Py::Str(text)) => words.push(text.as_str()),
                        Some(_) => return Err(python_says("a text part that isn't text")),
                    }
                }
            }
        }
        let joined = words.join(" ");
        let first = python::lines(python::strip(&joined))
            .next()
            .unwrap_or_default();
        return Ok((Py::str("contribution"), first_chars(first, 160)));
    }
    let (kind, words) = kind_and_words(rec, id)?;
    Ok((
        Py::opt_str(kind.as_deref()),
        first_chars(words.as_deref().unwrap_or_default(), 160),
    ))
}

// -- status ---------------------------------------------------------------------------------------

pub(crate) fn is_deletion(entry: &Entry) -> bool {
    entry.is_node() && entry.kind.as_deref() == Some("deletion")
}

/// Whether `deletion_of` finds this entry deleted.
pub(crate) fn is_deleted(rec: &mut Records<'_>, id: &str) -> Result<bool, OpError> {
    let Some(entry) = rec.entry(id)? else {
        return Ok(false);
    };
    if !entry.is_node() {
        return Ok(false);
    }
    if entry
        .kind
        .as_deref()
        .is_some_and(|kind| ROOT_IDENTITY.contains(&kind))
    {
        let id = mentis_record::Id(id.to_owned());
        let lines = mentis_rules::lines_of(rec.scope, std::slice::from_ref(&id))?;
        return Ok(lines.get(&id).is_some_and(|line| line.deletion.is_some()));
    }
    for successor in rec.stands(id)?.superseded_by {
        if rec
            .entry(&successor.0)?
            .is_some_and(|record| is_deletion(&record))
        {
            return Ok(true);
        }
    }
    Ok(false)
}

/// `_requests`: the adoption requests naming this entry and the declines, each by time.
#[allow(clippy::type_complexity)]
pub(crate) fn requests(
    rec: &mut Records<'_>,
    id: &str,
) -> Result<(Vec<Rc<Entry>>, Vec<Rc<Entry>>), OpError> {
    let mut requests = rec.to_by(PROPOSES, id)?;
    let mut declines = rec.to_by(DECLINES, id)?;
    by_time(&mut requests);
    by_time(&mut declines);
    Ok((requests, declines))
}

/// `_open_requests`: those no decline answers.
pub(crate) fn open_requests(
    requests: &[Rc<Entry>],
    declines: &[Rc<Entry>],
) -> Result<Vec<Rc<Entry>>, OpError> {
    let mut closed: HashSet<&str> = HashSet::new();
    for decline in declines {
        match decline.get("request")? {
            Some(named) if named.truthy() => match named.as_str() {
                Some(named) => {
                    if let Some(request) = requests.iter().find(|r| r.id == named) {
                        closed.insert(request.id.as_str());
                    }
                }
                None => return Err(python_says("a decline naming what isn't an id")),
            },
            _ => closed.extend(
                requests
                    .iter()
                    .filter(|r| r.recorded_at <= decline.recorded_at)
                    .map(|r| r.id.as_str()),
            ),
        }
    }
    Ok(requests
        .iter()
        .filter(|r| !closed.contains(r.id.as_str()))
        .cloned()
        .collect())
}

/// `adoption_status`.
pub(crate) fn adoption_status(rec: &mut Records<'_>, id: &str) -> Result<&'static str, OpError> {
    if is_deleted(rec, id)? {
        return Ok("deleted");
    }
    let standing = rec.stands(id)?;
    if !standing.superseded_by.is_empty() {
        return Ok("superseded");
    }
    if standing.stands {
        return Ok("adopted");
    }
    let (asked, declines) = requests(rec, id)?;
    if !asked.is_empty() {
        return Ok(if open_requests(&asked, &declines)?.is_empty() {
            "declined"
        } else {
            "adoption_requested"
        });
    }
    Ok("recorded")
}

/// Everything [`adoption_status`] and the challenge reads ask of these, read together.
pub(crate) fn preload(rec: &mut Records<'_>, ids: &[String]) -> Result<(), OpError> {
    rec.load(ids)?;
    rec.stand(ids)?;
    rec.load_to(ids)?;
    rec.load_from(ids)?;
    let mut successors = Vec::new();
    for id in ids {
        successors.extend(rec.stands(id)?.superseded_by.into_iter().map(|s| s.0));
    }
    rec.load(&successors)?;
    Ok(())
}

/// What [`recorded_by`] asks of each of these, read together: the acts that produced them, and
/// the numbers of the Turns those acts name, a Conversation ranked once for all of its Turns.
pub(crate) fn preload_recorded(rec: &mut Records<'_>, ids: &[String]) -> Result<(), OpError> {
    rec.load_to(ids)?;
    let mut sources = Vec::new();
    for id in ids {
        sources.extend(
            rec.to_by(PRODUCED, id)?
                .iter()
                .map(|link| link.source().to_owned()),
        );
    }
    rec.load_acts(&sources)?;
    let mut turns = Vec::new();
    for source in &sources {
        turns.extend(
            rec.act(source)?
                .and_then(|written| written.act.turn.clone()),
        );
    }
    rec.load_from(&turns)?;
    let mut numbered = Vec::new();
    for turn in turns {
        if let Some(conversation) = rec.conversation_of(&turn)? {
            numbered.push((turn, conversation));
        }
    }
    rec.load_numbers(&numbered)
}

// -- challenges -----------------------------------------------------------------------------------

/// `governance._link_view`: one link, as the act it is.
pub(crate) fn link_view(rec: &mut Records<'_>, link: &Entry) -> Result<Py, OpError> {
    let by_alias = rec.shown_alias(link.attributed_to.as_deref())?;
    // `(link_entry["body"] or {}).get("reason")`
    let reason = link.field("reason")?;
    Ok(dict([
        ("link", Py::str(&link.id)),
        ("relation", Py::opt_str(link.relation.as_deref())),
        ("from", Py::opt_str(link.from.as_deref())),
        ("to", Py::opt_str(link.to.as_deref())),
        ("reason", reason),
        ("by", Py::opt_str(link.attributed_to.as_deref())),
        ("by_alias", by_alias),
        ("written_by", Py::opt_str(link.written_by.as_deref())),
        ("at", link.at.clone()),
    ]))
}

/// One challenge as `disputes_of` finds it: the `disputes` link, the first answer that set it
/// aside and the first that took it back.
#[derive(Clone)]
pub(crate) struct Dispute {
    pub link: Rc<Entry>,
    pub aside: Option<Rc<Entry>>,
    pub back: Option<Rc<Entry>>,
}

impl Dispute {
    pub fn open(&self) -> bool {
        self.aside.is_none() && self.back.is_none()
    }
}

/// The first link by time naming each dispute in its body's `field`.
fn first_naming(
    links: &[Rc<Entry>],
    field: &str,
    dispute: &str,
) -> Result<Option<Rc<Entry>>, OpError> {
    let mut first: Option<Rc<Entry>> = None;
    for link in links {
        if link.get(field)?.and_then(Py::as_str) == Some(dispute)
            && first
                .as_ref()
                .is_none_or(|held| link.recorded_at < held.recorded_at)
        {
            first = Some(link.clone());
        }
    }
    Ok(first)
}

/// `disputes_of`, oldest first.
pub(crate) fn disputes_of(rec: &mut Records<'_>, id: &str) -> Result<Vec<Dispute>, OpError> {
    let mut links = rec.to_by(DISPUTES, id)?;
    if links.is_empty() {
        return Ok(Vec::new());
    }
    by_time(&mut links);
    let supports = rec.to_by(SUPPORTS, id)?;
    let withdraws = rec.to_by(WITHDRAWS, id)?;
    links
        .into_iter()
        .map(|link| {
            Ok(Dispute {
                aside: first_naming(&supports, "sets_aside", &link.id)?,
                back: first_naming(&withdraws, "dispute", &link.id)?,
                link,
            })
        })
        .collect()
}

/// `disputes_of`'s public rows, shared by the governance read and owner relation writers.
pub(crate) fn dispute_rows(rec: &mut Records<'_>, id: &str) -> Result<Vec<Py>, OpError> {
    let mut out = Vec::new();
    for dispute in disputes_of(rec, id)? {
        let mut row = link_view(rec, &dispute.link)?;
        row.set("disputed_by", Py::opt_str(dispute.link.from.as_deref()));
        row.set("set_aside", match &dispute.aside {
            Some(link) => link_view(rec, link)?,
            None => Py::None,
        });
        row.set("withdrawn", match &dispute.back {
            Some(link) => link_view(rec, link)?,
            None => Py::None,
        });
        row.set("open", Py::Bool(dispute.open()));
        out.push(row);
    }
    Ok(out)
}

/// `is_objection_evidence`.
fn is_objection_evidence(rec: &mut Records<'_>, link: &Entry) -> Result<bool, OpError> {
    if link.relation.as_deref() != Some(SUPPORTS) {
        return Ok(false);
    }
    if link.field("sets_aside")?.truthy() {
        return Ok(false);
    }
    let reason = link.field("reason")?;
    let empty = !link.body.truthy();
    for dispute in rec.from_by(DISPUTES, link.source())? {
        if dispute.attributed_to != link.attributed_to {
            continue;
        }
        if empty || reason == dispute.field("reason")? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// `challenge_evidence`.
fn challenge_evidence(rec: &mut Records<'_>, dispute: &Entry) -> Result<Vec<Py>, OpError> {
    let named = dispute.field("evidence")?;
    let mut out: Vec<Py> = if named.truthy() {
        match named {
            Py::List(items) => items,
            _ => return Err(python_says("evidence that isn't a list")),
        }
    } else {
        Vec::new()
    };
    for link in rec.from_by(SUPPORTS, dispute.source())? {
        if link.attributed_to == dispute.attributed_to && is_objection_evidence(rec, &link)? {
            out.push(Py::opt_str(link.to.as_deref()));
        }
    }
    let mut kept: Vec<Py> = Vec::with_capacity(out.len());
    for item in out {
        if matches!(item, Py::List(_) | Py::Dict(_)) {
            return Err(python_says("evidence Python can't keep once"));
        }
        if !kept.contains(&item) {
            kept.push(item);
        }
    }
    Ok(kept)
}

/// How many challenges to this entry are open.
pub(crate) fn open_count(rec: &mut Records<'_>, id: &str) -> Result<usize, OpError> {
    Ok(disputes_of(rec, id)?
        .iter()
        .filter(|dispute| dispute.open())
        .count())
}

/// `challenges_of`: every challenge to this entry, each with its resolution.
pub(crate) fn challenges_of(rec: &mut Records<'_>, id: &str) -> Result<Vec<Py>, OpError> {
    let disputes = disputes_of(rec, id)?;
    let mut out = Vec::with_capacity(disputes.len());
    for dispute in disputes {
        let link = dispute.link.clone();
        let objection = rec.entry(link.source())?;
        let aside = match &dispute.aside {
            Some(aside) => dict([
                ("link", Py::str(&aside.id)),
                ("by", Py::opt_str(aside.attributed_to.as_deref())),
                ("by_alias", rec.shown_alias(aside.attributed_to.as_deref())?),
                ("because", aside.field("reason")?),
                ("at", aside.at.clone()),
            ]),
            None => Py::None,
        };
        let back = match &dispute.back {
            Some(back) => {
                let note = rec.entry(back.source())?;
                dict([
                    ("link", Py::str(&back.id)),
                    ("by", Py::opt_str(back.attributed_to.as_deref())),
                    ("by_alias", rec.shown_alias(back.attributed_to.as_deref())?),
                    ("because", Py::Str(text_of(note.as_deref())?)),
                    ("at", back.at.clone()),
                ])
            }
            None => Py::None,
        };
        let resolution = match (&dispute.back, &dispute.aside) {
            (None, None) => "open",
            (Some(_), None) => "withdrawn",
            (Some(back), Some(aside)) if back.recorded_at <= aside.recorded_at => "withdrawn",
            _ => "set_aside",
        };
        let mut because = Py::Str(text_of(objection.as_deref())?);
        if !because.truthy() {
            let reason = link.field("reason")?;
            if reason.truthy() {
                because = reason;
            }
        }
        let evidence = challenge_evidence(rec, &link)?;
        out.push(dict([
            ("link", Py::str(&link.id)),
            ("objection", Py::opt_str(link.from.as_deref())),
            ("by", Py::opt_str(link.attributed_to.as_deref())),
            ("by_alias", rec.shown_alias(link.attributed_to.as_deref())?),
            ("because", because),
            ("evidence", Py::List(evidence)),
            ("at", link.at.clone()),
            ("resolution", Py::str(resolution)),
            ("withdrawn", back),
            ("set_aside", aside),
        ]));
    }
    Ok(out)
}

// -- who recorded it ------------------------------------------------------------------------------

/// `_recording_act`.
fn recording_act(rec: &mut Records<'_>, id: &str) -> Result<Option<Rc<Written>>, OpError> {
    let produced = rec.to_by(PRODUCED, id)?;
    let sources: Vec<&str> = produced.iter().map(|link| link.source()).collect();
    rec.load_acts(&sources)?;
    let mut acts = Vec::new();
    for source in sources {
        acts.extend(rec.act(source)?);
    }
    for name in RECORDING_ACTS {
        let mut first: Option<&Rc<Written>> = None;
        for written in acts.iter().filter(|written| written.act.is(name)) {
            if first.is_none_or(|held| written.act.at < held.act.at) {
                first = Some(written);
            }
        }
        if let Some(first) = first {
            return Ok(Some(first.clone()));
        }
    }
    Ok(acts.into_iter().next())
}

/// An act's `detail`, `or {}`.
pub(crate) fn detail_of(written: &Written) -> Result<Py, OpError> {
    let detail = loads(written.act.detail()?.text())
        .ok_or_else(|| python_says("an act's detail this can't hold"))?;
    if !detail.truthy() {
        return Ok(Py::Dict(Vec::new()));
    }
    if !detail.is_dict() {
        return Err(python_says("an act's detail that isn't an object"));
    }
    Ok(detail)
}

/// `recorded_by`, as the dict it answers.
pub(crate) fn recorded_by(rec: &mut Records<'_>, id: &str) -> Result<Py, OpError> {
    let entry = rec.entry(id)?;
    let written = recording_act(rec, id)?;
    let act = written.as_ref().map(|written| &written.act);
    let detail = match &written {
        Some(written) => detail_of(written)?,
        None => Py::Dict(Vec::new()),
    };
    let who: Option<String> = act
        .and_then(|act| act.actor.clone())
        .filter(|actor| !actor.is_empty())
        .or_else(|| entry.as_ref().and_then(|entry| entry.attributed_to.clone()));
    let mut conversation = act.and_then(|act| act.conversation.clone());
    let turn = act.and_then(|act| act.turn.clone());
    if conversation.is_none()
        && let Some(turn) = &turn
    {
        conversation = rec.conversation_of(turn)?;
    }
    let persona = detail.get("persona").cloned().unwrap_or(Py::None);
    let worn = match persona.as_str().filter(|id| is_entry_id(id)) {
        Some(persona) => rec.entry(persona)?,
        None => None,
    };
    let persona_name = match &worn {
        Some(worn) => worn.field("name")?,
        None => Py::None,
    };
    let conversation_name = match conversation.as_deref().filter(|c| !c.is_empty()) {
        Some(conversation) => rec.conversation_name(conversation)?,
        None => Py::None,
    };
    let number = match turn.as_deref().filter(|turn| !turn.is_empty()) {
        Some(turn) => rec.turn_number(turn)?,
        None => Py::None,
    };
    let alias = rec.alias_or_none(who.as_deref())?;
    Ok(dict([
        ("participant", Py::opt_str(who.as_deref())),
        ("alias", alias),
        (
            "runtime",
            Py::opt_str(act.and_then(|act| act.runtime.as_deref())),
        ),
        ("model", detail.get("model").cloned().unwrap_or(Py::None)),
        ("persona", persona),
        ("persona_name", persona_name),
        ("conversation", Py::opt_str(conversation.as_deref())),
        ("conversation_name", conversation_name),
        ("turn", Py::opt_str(turn.as_deref())),
        ("number", number),
        (
            "execution",
            Py::opt_str(act.and_then(|act| act.execution.as_deref())),
        ),
        (
            "at",
            entry.as_ref().map_or(Py::None, |entry| entry.at.clone()),
        ),
        ("act", Py::opt_str(act.map(|act| act.id.as_str()))),
    ]))
}

// -- evidence -------------------------------------------------------------------------------------

/// The links an entry rests on, oldest first.
pub(crate) fn grounds(rec: &mut Records<'_>, id: &str) -> Result<Vec<Rc<Entry>>, OpError> {
    let mut links: Vec<Rc<Entry>> = rec
        .links_from(id)?
        .iter()
        .filter(|link| {
            matches!(
                link.relation.as_deref(),
                Some(DERIVED_FROM | EXTRACTED_FROM | OUTCOME_OF | IN_CONTEXT)
            )
        })
        .cloned()
        .collect();
    by_time(&mut links);
    Ok(links)
}

/// How much of a cited passage is quoted.
const EXCERPT_BYTES: u64 = 400;

/// The byte range a cite ends with: `\[(\d+):(\d+)\]$`.
fn cited_range(cite: &Py) -> Result<Option<(u64, u64)>, OpError> {
    let cite = match cite {
        Py::Str(cite) => cite.as_str(),
        cite if !cite.truthy() => return Ok(None),
        _ => return Err(python_says("a cite that isn't text")),
    };
    // `$` also stands before a final line break.
    let cite = cite.strip_suffix('\n').unwrap_or(cite);
    let Some((start, end)) = cite
        .strip_suffix(']')
        .and_then(|cite| cite.rsplit_once('['))
        .and_then(|(_, range)| range.split_once(':'))
    else {
        return Ok(None);
    };
    let number = |digits: &str| -> Result<Option<u64>, OpError> {
        if digits.is_empty() {
            return Ok(None);
        }
        if !digits.is_ascii() {
            return Err(python_says("a range in another script's digits"));
        }
        if !digits.bytes().all(|b| b.is_ascii_digit()) {
            return Ok(None);
        }
        digits
            .parse()
            .map(Some)
            .map_err(|_| python_says("a range past what is counted here"))
    };
    Ok(number(start)?.zip(number(end)?))
}

/// `_artifact`: a cited file as a reader is shown it, as `(artifact, range, excerpt)`.
fn artifact(
    rec: &mut Records<'_>,
    window: &Window,
    reference: &str,
    cite: &Py,
) -> Result<(Py, Py, Py), OpError> {
    let range = cited_range(cite)?;
    let short = range.is_some_and(|(start, end)| end.saturating_sub(start) <= EXCERPT_BYTES);
    let about =
        crate::window::objects::described_cached(window, rec.scope, &[reference.to_owned()])?
            .remove(reference)
            .ok_or_else(|| python_says("a file nothing described"))?;
    let state = about.get("state").and_then(Py::as_str);
    let mut excerpt = Py::None;
    if short
        && state == Some("held")
        && let Some((start, end)) = range
        && let Some(digest) = about.get("digest").and_then(Py::as_str)
        && let Some(data) = crate::object_reads::verified_whole(window, digest)?
    {
        // `data[start:end]`, which Python clips.
        let clip = |at: u64| usize::try_from(at).unwrap_or(usize::MAX).min(data.len());
        let (start, end) = (clip(start), clip(end));
        if let Ok(words) = std::str::from_utf8(&data[start..end.max(start)]) {
            let words = python::strip(words);
            if !words.is_empty() {
                excerpt = Py::str(words);
            }
        }
    }
    let span = range.map_or(Py::None, |(start, end)| {
        Py::List(vec![Py::int(start), Py::int(end)])
    });
    if matches!(state, None | Some("unknown" | "not-an-artifact")) {
        return Ok((Py::None, span, excerpt));
    }
    let field = |name: &str| about.get(name).cloned().unwrap_or(Py::None);
    let shown = dict([
        ("name", field("name")),
        ("size", field("size")),
        ("media_type", field("claimed_media_type")),
        ("url", field("url")),
    ]);
    Ok((shown, span, excerpt))
}

/// `basis_of`.
pub(crate) fn basis_of(
    rec: &mut Records<'_>,
    window: &Window,
    id: &str,
) -> Result<Vec<Py>, OpError> {
    let links = grounds(rec, id)?;
    let targets: Vec<&str> = links.iter().map(|link| link.target()).collect();
    rec.load(&targets)?;
    let mut out = Vec::with_capacity(links.len());
    for link in &links {
        let reference = link.target();
        let (kind, words) = label(rec, reference)?;
        let cite = link.field("cite")?;
        let mut row = dict([
            ("ref", Py::str(reference)),
            ("relation", Py::opt_str(link.relation.as_deref())),
            ("kind", kind),
            ("label", Py::Str(words)),
            ("cite", cite.clone()),
        ]);
        if reference.starts_with("adm-") {
            let (shown, span, excerpt) = artifact(rec, window, reference, &cite)?;
            if let Some(name) = shown.get("name").filter(|name| name.truthy()) {
                row.set("label", name.clone());
            }
            row.set("artifact", shown);
            row.set("range", span);
            row.set("excerpt", excerpt);
        }
        out.push(row);
    }
    Ok(out)
}

/// One outcome, as `outcomes_of` answers it.
pub(crate) struct Outcome {
    pub row: Py,
    pub at: f64,
    pub result: Py,
    pub context: Option<String>,
}

/// `outcomes_of`, newest first.
pub(crate) fn outcomes_of(rec: &mut Records<'_>, id: &str) -> Result<Vec<Outcome>, OpError> {
    let links = rec.to_by(OUTCOME_OF, id)?;
    let sources: Vec<String> = links.iter().map(|link| link.source().to_owned()).collect();
    rec.load(&sources)?;
    rec.stand(&sources)?;
    rec.load_from(&sources)?;
    let mut out = Vec::new();
    for source in sources {
        let Some(outcome) = rec.entry(&source)? else {
            continue;
        };
        if !rec.stands(&source)?.superseded_by.is_empty() {
            continue;
        }
        let context = rec
            .from_by(IN_CONTEXT, &source)?
            .first()
            .map(|link| link.target().to_owned());
        let result = outcome.field("result")?;
        out.push(Outcome {
            row: dict([
                ("id", Py::str(&source)),
                ("result", result.clone()),
                ("attempted", outcome.field("attempted")?),
                ("text", outcome.field("text")?),
                ("in_context", Py::opt_str(context.as_deref())),
                ("recorded_at", outcome.at.clone()),
            ]),
            at: outcome.recorded_at,
            result,
            context,
        });
    }
    out.sort_by(|a, b| b.at.total_cmp(&a.at));
    Ok(out)
}

/// The links `cited_by` counts, oldest first.
pub(crate) fn citations(rec: &mut Records<'_>, id: &str) -> Result<Vec<Rc<Entry>>, OpError> {
    let mut links: Vec<Rc<Entry>> = rec.links_to(id)?.iter().cloned().collect();
    by_time(&mut links);
    let mut out = Vec::new();
    for link in links {
        match link.relation.as_deref() {
            Some(DERIVED_FROM | OUTCOME_OF) => {}
            Some(SUPPORTS) => {
                if link.field("sets_aside")?.truthy() {
                    continue;
                }
                rec.load_from(&[link.source()])?;
                if is_objection_evidence(rec, &link)? {
                    continue;
                }
            }
            _ => continue,
        }
        out.push(link);
    }
    Ok(out)
}

/// One `cited_by` row.
pub(crate) fn citation(rec: &mut Records<'_>, link: &Entry) -> Result<Py, OpError> {
    let source = link.source();
    let kind = rec.entry(source)?.and_then(|entry| entry.kind.clone());
    let by_alias = rec.shown_alias(link.attributed_to.as_deref())?;
    Ok(dict([
        ("entry", Py::str(source)),
        ("kind", Py::opt_str(kind.as_deref())),
        ("relation", Py::opt_str(link.relation.as_deref())),
        ("by", Py::opt_str(link.attributed_to.as_deref())),
        ("by_alias", by_alias),
        ("at", link.at.clone()),
    ]))
}

/// `lineage`: what this came from and what came from it, three steps each way.
#[allow(clippy::type_complexity)]
pub(crate) fn lineage(
    rec: &mut Records<'_>,
    id: &str,
) -> Result<(Vec<(String, Py)>, Vec<(String, Py)>), OpError> {
    fn node(
        rec: &mut Records<'_>,
        reference: &str,
        relation: &str,
        via: &str,
        depth: i32,
    ) -> Result<(String, Py), OpError> {
        let (kind, words) = label(rec, reference)?;
        let known = kind.truthy();
        let mut row = dict([
            ("id", Py::str(reference)),
            ("kind", kind),
            ("label", Py::Str(words)),
            ("relation", Py::str(relation)),
            ("via", Py::str(via)),
            ("depth", Py::int(depth)),
        ]);
        if known
            && let Some(entry) = rec.entry(reference)?
            && entry.get("result")?.is_some()
        {
            row.set("result", entry.field("result")?);
            row.set("attempted", entry.field("attempted")?);
        }
        Ok((reference.to_owned(), row))
    }
    fn walk(rec: &mut Records<'_>, id: &str, up: bool) -> Result<Vec<(String, Py)>, OpError> {
        let mut out = Vec::new();
        let mut seen: HashSet<String> = HashSet::from([id.to_owned()]);
        let mut frontier = vec![id.to_owned()];
        for depth in 1..=3 {
            let mut next = Vec::new();
            if up {
                frontier.retain(|id| is_entry_id(id));
                rec.load_from(&frontier)?;
            } else {
                rec.load_to(&frontier)?;
            }
            for current in &frontier {
                let links = if up {
                    rec.links_from(current)?
                } else {
                    rec.links_to(current)?
                };
                for link in links.iter() {
                    let Some(relation) = link.relation.as_deref() else {
                        continue;
                    };
                    let basis = matches!(relation, DERIVED_FROM | EXTRACTED_FROM);
                    let wanted = if up {
                        basis
                    } else {
                        basis || matches!(relation, OUTCOME_OF | PROPOSES_TO_SUPERSEDE)
                    };
                    let other = if up { link.target() } else { link.source() };
                    if wanted && seen.insert(other.to_owned()) {
                        out.push(node(rec, other, relation, current, depth)?);
                        next.push(other.to_owned());
                    }
                }
            }
            frontier = next;
        }
        Ok(out)
    }
    let up = walk(rec, id, true)?;
    let down = walk(rec, id, false)?;
    Ok((up, down))
}

// -- placement ------------------------------------------------------------------------------------

/// `placements_now`: where this material is placed, oldest first, each once.
pub(crate) fn placements_now(rec: &mut Records<'_>, id: &str) -> Result<Vec<String>, OpError> {
    let links = rec.from_by(SCOPED_TO, id)?;
    let ids: Vec<&str> = links.iter().map(|link| link.id.as_str()).collect();
    rec.stand(&ids)?;
    let mut out: Vec<String> = Vec::new();
    for link in &links {
        if rec.stands(&link.id)?.superseded_by.is_empty() {
            let target = link.target().to_owned();
            if !out.contains(&target) {
                out.push(target);
            }
        }
    }
    Ok(out)
}
