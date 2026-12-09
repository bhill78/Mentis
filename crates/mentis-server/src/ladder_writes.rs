//! The material-ladder writes on the M2 writer.
//!
//! This owns material whose current Kind declares `knowing: that|how`, including Kind-declared
//! bodies (`body_refusal`: capabilities, participant/persona references, line lists, activities),
//! contextual outcomes, and plain or byte-range artifact basis citations (`basis_reference`, over
//! `mentis_ops::window::objects::describe_artifact`). The entry, grounds, operational act, and
//! optional `produced` edge share the op-key transaction.

use mentis_ops::rules;
use mentis_ops::window::objects::artifact_citation as citation;
use mentis_record::Id;
use mentis_record::pyjson::{self, Py, dict};
use mentis_record::write::EntryRecord;
use mentis_record::{Flow, Param};

use crate::artifacts::{Grant, InTxn, R, Rec, Stop, fwd, json_col, text_arg, text_col};
use crate::contribute::ladder_link;
use crate::leases::{Answer, is_py_space, plain_refusal};
use crate::turns::{EXPECTATION, World, act, definition, links_from, owner, say, who};

const EXTRACTED_FROM: &str = "extracted-from";
const DERIVED_FROM: &str = "derived-from";
const PRODUCED: &str = "produced";
const ESTABLISHES: &str = "establishes";
const DISPUTES: &str = "disputes";
const WITHDRAWS: &str = "withdraws";
const PROPOSES: &str = "proposes";
const DECLINES: &str = "declines";
const NOT_ADOPTABLE: &str = "this Kind does not declare standing_apt true, so its material stays \
     evidence and is not adoptable; to adopt what it says, record a lesson from it";

const LINK_BY_ID: &str = "SELECT link_from, link_to, link_relation, attributed_to \
     FROM entry WHERE id = ?1";
const CHALLENGE_RESOLUTIONS: &str = "SELECT link_relation, body FROM entry \
     WHERE link_to = ?1 AND link_relation IN ('withdraws', 'supports') ORDER BY seq";
const ADOPTION_HOME: &str = "SELECT ref FROM entry_fts \
     WHERE entry_fts MATCH ?1 AND family = 'entry' AND kind = 'conversation' ORDER BY rowid LIMIT 2";

pub(crate) const STATEMENTS: [&str; 3] = [LINK_BY_ID, CHALLENGE_RESOLUTIONS, ADOPTION_HOME];

fn plain_basis(value: Option<&Py>) -> R<Vec<String>> {
    let items = match value {
        None | Some(Py::None) => return Ok(Vec::new()),
        Some(Py::List(items)) => items,
        Some(_) => return fwd("a basis shape Python words"),
    };
    let mut out = Vec::new();
    for item in items {
        let Some(reference) = item.as_str() else {
            return fwd("a basis shape Python words");
        };
        if !out.iter().any(|seen| seen == reference) {
            out.push(reference.to_owned());
        }
    }
    Ok(out)
}

/// A checked basis reference (`ladder_writes.basis_reference`): the base id to link to, whether
/// the link relation is `extracted-from` (vs `derived-from`), and the full byte-range citation
/// string for the link's `cite` body field when a range was given.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CheckedBasis {
    pub(crate) base: String,
    pub(crate) extracted: bool,
    pub(crate) cite: Option<String>,
}

/// Why `ladder_writes.basis_reference` refused a reference.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum BasisRefusal {
    /// Not in the record (`the record holds no such reference: <repr>`).
    Missing(String),
    /// Held in the record, refused by `inert_refusal`.
    Inert(String),
    /// An `adm-<12hex>` whose `describe(verify=True)["state"] != "held"`.
    NotHeld(String),
    /// Byte-range citation digest prefix does not match the held file's SHA-256.
    DigestMismatch,
    /// Byte-range citation `[start:end]` fails `0 <= start < end <= size`.
    RangeOutside,
}

impl BasisRefusal {
    /// Format in Python's exact `ValueError` words (forwarding only where `repr` cannot spell a
    /// non-ASCII string).
    pub(crate) fn into_words(self) -> R<String> {
        Ok(match self {
            BasisRefusal::Missing(base) => {
                let Some(shown) = pyjson::repr(&base) else {
                    return fwd("a reference whose repr Python words");
                };
                missing_words(&shown)
            }
            BasisRefusal::Inert(error) => error,
            BasisRefusal::NotHeld(base) => {
                format!("basis artifact {} is not held", crate::artifacts::repr(&base)?)
            }
            BasisRefusal::DigestMismatch => {
                "the citation digest does not match the held artifact".to_owned()
            }
            BasisRefusal::RangeOutside => {
                "the citation byte range lies outside the held artifact".to_owned()
            }
        })
    }
}

/// `ladder_writes.basis_reference(corpus, ref)`: checks that the base reference is held and usable,
/// and for any `adm-<12hex>` (plain or byte-range cited `adm-<12hex>@<digest>[start:end]`) checks
/// the held artifact through `mentis_ops::window::objects::describe_artifact(..., Verify::Full)`.
///
/// Shared by `record_material`/`propose_material` (which refuse on `Err`) and `contribute` (which
/// skips refused evidence items, matching Python's `_held_basis`).
pub(crate) fn check_basis_reference(
    rec: &mut Rec<'_, '_>,
    window: &mentis_ops::window::Window,
    reference: &str,
) -> R<Result<CheckedBasis, BasisRefusal>> {
    let cited = citation(reference);
    if cited.is_none()
        && reference.starts_with("adm-")
        && reference.contains('@')
        && !reference.is_ascii()
    {
        return fwd("a basis reference Python refuses");
    }
    let base = cited.map_or(reference, |(base, _)| base);
    if !rec.usable_basis(base)? {
        if rec.entry(base)?.is_some() {
            if let Some(refusal) = crate::versions::inert_refusal(rec, &[Some(base)])?
                && let Some(error) = refusal.get("error").and_then(Py::as_str)
            {
                return Ok(Err(BasisRefusal::Inert(error.to_owned())));
            }
            return fwd("a basis reference Python refuses");
        }
        return Ok(Err(BasisRefusal::Missing(base.to_owned())));
    }
    if let Some((base, range)) = cited {
        let described = {
            let mut scope = InTxn { tx: &mut *rec.tx, n: 0 };
            mentis_ops::window::objects::describe_artifact(
                window,
                &mut scope,
                base,
                mentis_ops::window::objects::Verify::Full,
            )
        };
        let Ok(described) = described else {
            return fwd("a basis artifact Rust cannot describe");
        };
        let Some((_, size)) = described.held_ref() else {
            return Ok(Err(BasisRefusal::NotHeld(base.to_owned())));
        };
        if let Some((digest, start, end)) = range {
            if !described.matches_digest_prefix(digest) {
                return Ok(Err(BasisRefusal::DigestMismatch));
            }
            let in_range = match (start.parse::<u64>(), end.parse::<u64>()) {
                (Ok(start), Ok(end)) => start < end && end <= size,
                // ASCII digits that overflow u64 are strictly greater than `size: u64`.
                _ => false,
            };
            if !in_range {
                return Ok(Err(BasisRefusal::RangeOutside));
            }
            return Ok(Ok(CheckedBasis {
                base: base.to_owned(),
                extracted: true,
                cite: Some(reference.to_owned()),
            }));
        }
        return Ok(Ok(CheckedBasis {
            base: base.to_owned(),
            extracted: true,
            cite: None,
        }));
    }
    let extracted = rec
        .entry(base)?
        .and_then(|held| held.def_name)
        .as_deref()
        == Some("contribution");
    Ok(Ok(CheckedBasis {
        base: base.to_owned(),
        extracted,
        cite: None,
    }))
}

pub(crate) fn is_relation(rec: &mut Rec<'_, '_>, name: &str) -> R<bool> {
    Ok(definition(rec, name)?.is_some_and(|(_, body)| body.get("relation").is_some()))
}

/// `ladder_writes.vocabulary_refusal(corpus, relation)`: exact refusal words when this Brain's
/// vocabulary predates a ladder relation.
fn vocabulary_refusal(rec: &mut Rec<'_, '_>, relation: &str) -> R<Option<String>> {
    if is_relation(rec, relation)? {
        return Ok(None);
    }
    Ok(Some(format!(
        "this Brain's vocabulary predates the ladder: it defines no {} relation, so this cannot be recorded. Apply the ladder vocabulary repair first (tools/ladder_vocabulary.py --apply, or the owner's POST /api/ladder/vocabulary); nothing was written",
        crate::artifacts::repr(relation)?
    )))
}

/// `ladder_writes.held(corpus, ref)`: returns the held id and entry, or Python's exact
/// `ValueError` words when the reference is non-string, missing, or inert.
fn held_entry(
    rec: &mut Rec<'_, '_>,
    reference: &Py,
) -> R<Result<(String, crate::artifacts::Entry), String>> {
    let Some(id) = reference.as_str() else {
        let shown = crate::artifacts::py_repr(reference)?;
        return Ok(Err(missing_words(&shown)));
    };
    let Some(entry) = rec.entry(id)? else {
        let shown = crate::artifacts::repr(id)?;
        return Ok(Err(missing_words(&shown)));
    };
    if let Some(refusal) = crate::versions::inert_refusal(rec, &[Some(id)])? {
        let error = refusal
            .get("error")
            .and_then(Py::as_str)
            .unwrap_or_default()
            .to_owned();
        return Ok(Err(error));
    }
    Ok(Ok((id.to_owned(), entry)))
}

/// `ladder_writes.outcome_refs(corpus, kind, body, outcome_of, in_context)`:
/// enforces contextual outcome grounds when `contextual`, and validates any truthy `outcome_of`
/// and/or `in_context` on any Kind (held entry; `in_context` a held Turn or Conversation with
/// `in-context` relation vocabulary), returning the `(relation, ref)` pairs in Python's order.
fn outcome_refs(
    rec: &mut Rec<'_, '_>,
    contextual: bool,
    body: &Py,
    outcome_of: Option<&Py>,
    in_context: Option<&Py>,
) -> R<Result<Vec<(&'static str, String)>, String>> {
    let outcome_of = outcome_of.filter(|v| v.truthy());
    let in_context = in_context.filter(|v| v.truthy());
    if contextual {
        if outcome_of.is_none() || in_context.is_none() {
            return Ok(Err(OUTCOME_NEEDS_BOTH.to_owned()));
        }
        if !body.get("result").is_some_and(Py::truthy)
            || !matches!(body.get("attempted"), Some(Py::Bool(_)))
        {
            return Ok(Err(
                "an outcome needs result and a boolean attempted".to_owned(),
            ));
        }
    }
    let mut pairs = Vec::new();
    if let Some(target) = outcome_of {
        match held_entry(rec, target)? {
            Ok((id, _)) => pairs.push(("outcome-of", id)),
            Err(said) => return Ok(Err(said)),
        }
    }
    if let Some(place) = in_context {
        if let Some(refusal) = vocabulary_refusal(rec, "in-context")? {
            return Ok(Err(refusal));
        }
        match held_entry(rec, place)? {
            Ok((id, entry)) => {
                if !matches!(
                    entry.def_name.as_deref(),
                    Some("contribution" | "conversation")
                ) {
                    return Ok(Err(
                        "in_context must name a held Turn or Conversation".to_owned(),
                    ));
                }
                pairs.push(("in-context", id));
            }
            Err(said) => return Ok(Err(said)),
        }
    }
    Ok(Ok(pairs))
}

/// `Corpus.stands`, read after the challenge is appended in the same transaction.
pub(crate) fn standing(rec: &mut Rec<'_, '_>, entry: &str) -> R<Py> {
    let id = Id(entry.to_owned());
    let mut scope = InTxn { tx: &mut rec.tx, n: 0 };
    let got = rules::standing_many(&mut scope, std::slice::from_ref(&id), None)
        .map_err(|error| Stop::Write(mentis_record::write::WriteError::Refused {
            detail: error.to_string(),
        }))?;
    let Some(row) = got.get(&id) else {
        return fwd("standing Python can read but Rust cannot");
    };
    let incoming = Py::Dict(row.incoming.iter().map(|(relation, ids)| (
        relation.clone(), Py::List(ids.iter().map(|id| Py::str(&id.0)).collect()),
    )).collect());
    Ok(pyjson::dict([
        ("entry", Py::str(entry)),
        ("stands", Py::Bool(row.stands)),
        ("established_by", Py::List(row.established_by.iter()
            .map(|id| Py::str(&id.0)).collect())),
        ("superseded_by", Py::List(row.superseded_by.iter()
            .map(|id| Py::str(&id.0)).collect())),
        ("incoming", incoming),
    ]))
}

fn stands(rec: &mut Rec<'_, '_>, entry: &str) -> R<bool> {
    Ok(matches!(standing(rec, entry)?.get("stands"), Some(Py::Bool(true))))
}

/// `create_and_establish(kind="note", origin="human")`, used by ladder objections. A Brain
/// whose establishing substrate relation has another name remains Python's compatibility case.
pub(crate) fn established_note(rec: &mut Rec<'_, '_>, world: &mut World<'_>, text: &str,
                    actor: &str, written_by: &Option<String>) -> R<String> {
    established_note_at(rec, world.now, world.new_id, text, actor, written_by)
}

/// The shared owner/worker substrate for an established objection note.
pub(crate) fn established_note_at(
    rec: &mut Rec<'_, '_>, now: f64, new_id: &mut dyn FnMut(&str) -> String,
    text: &str, actor: &str, written_by: &Option<String>,
) -> R<String> {
    let Some((note_version, _)) = definition(rec, "note")? else {
        return fwd("a Brain without the note Kind");
    };
    let Some((_, role)) = definition(rec, ESTABLISHES)? else {
        return fwd("a Brain whose establishing relation is Python's");
    };
    if role.get("relation").is_none()
            || role.get("substrate_role").and_then(Py::as_str) != Some(ESTABLISHES) {
        return fwd("a Brain whose establishing relation is Python's");
    }
    let note = new_id("ent");
    rec.tx.append_entry(&EntryRecord {
        id: note.clone(), family: "entry".into(), def_name: Some("note".into()),
        def_version: Some(note_version), body: pyjson::dict([("text", Py::str(text))]),
        attributed_to: actor.into(), written_by: written_by.clone(), recorded_at: now,
        origin: Some("human".into()), link_from: None, link_to: None, link_relation: None,
        link_relation_version: None,
    })?;
    crate::contribute::ladder_link_at(rec, now, new_id, &note, &note, ESTABLISHES,
        pyjson::dict([("reason", Py::str("created directly"))]), actor, written_by)?;
    Ok(note)
}

const OUTCOME_NEEDS_BOTH: &str = "an outcome needs both outcome_of and in_context: what was tried (an `outcome-of` link to a held entry) and where (an `in-context` link to a held Turn or Conversation)";
const REQUIRES_BASIS_TAIL: &str = "declares requires_basis: recording one needs at least one basis reference -- what it was concluded or drawn from (an outcome, a Turn, an entry or an artifact cite) -- given as `basis`, a list of held references";
const BLANK_REASON: &str = "say why in `because`; a blank reason records nothing";
const EVIDENCE_SHAPE: &str = "evidence must be a list of held references";
const REPLACES_SHAPE: &str = "replaces must be a list of held references";
/// `ladder_writes.ADOPTION_PRESENTATION`.
const ADOPTION_PRESENTATION: &str = "presentation is an object of summary (at most 200 \
     characters), group (at most 120) and recommended {answer: \"adopt\" or \"decline\", because \
     (at most 1000)}, each optional and non-blank";

/// `ladder_writes.adoption_presentation(value)`: the presentation as kept, or `None` where Python
/// raises `ValueError(ADOPTION_PRESENTATION)`.
fn adoption_presentation(value: &Py) -> Option<Py> {
    let text = |v: Option<&Py>, limit: usize| -> Option<String> {
        let t = v?.as_str()?.trim_matches(is_py_space);
        (!t.is_empty() && t.chars().count() <= limit).then(|| t.to_owned())
    };
    let Py::Dict(items) = value else { return None };
    if items.iter().any(|(k, _)| !matches!(k.as_str(), "summary" | "group" | "recommended")) {
        return None;
    }
    let mut out = Vec::new();
    for (k, limit) in [("summary", 200), ("group", 120)] {
        if value.get(k).is_some() {
            out.push((k.to_owned(), Py::str(text(value.get(k), limit)?)));
        }
    }
    if let Some(r) = value.get("recommended") {
        let Py::Dict(fields) = r else { return None };
        let mut keys: Vec<&str> = fields.iter().map(|(k, _)| k.as_str()).collect();
        keys.sort_unstable();
        keys.dedup();
        if keys != ["answer", "because"] {
            return None;
        }
        let answer = text(r.get("answer"), 20)?.to_lowercase();
        if !matches!(answer.as_str(), "adopt" | "decline") {
            return None;
        }
        let because = text(r.get("because"), 1000)?;
        out.push((
            "recommended".to_owned(),
            pyjson::dict([("answer", Py::str(answer)), ("because", Py::str(because))]),
        ));
    }
    Some(Py::Dict(out))
}
const NAME_THE_DISPUTE: &str = "name the challenge to withdraw: a `disputes` link id";
const NAME_THE_LINK: &str = "name the challenge: a `disputes` link recorded against this entry";

fn missing_words(shown: &str) -> String {
    format!("the record holds no such reference: {shown}")
}

/// The worker door's answer to a `ValueError` of the ladder: a validation refusal, said in the
/// ladder's own words.
/// `ladder_writes.SCOPE_KEYS`: what an adoption scope may say (delivery-fix F2).
const SCOPE_KEYS: &[&str] = &["whole_brain", "where", "conversation", "delivery", "when"];

/// `ladder_writes.scope_refusal`: why this adoption scope cannot be honoured, or `None`. Asked
/// when adoption is requested and again when it is adopted, so a scope that would place nothing,
/// or place at a level nobody can read, is refused where it is said instead of being stored and
/// then silently ignored. The level is validated as the owner's place door validates it.
pub(crate) fn scope_refusal(rec: &mut Rec<'_, '_>, kind: &str, scope: &Py) -> R<Option<String>> {
    let fields = match scope {
        Py::None => return Ok(None),
        Py::Dict(fields) => fields,
        _ => return Ok(Some("scope must be an object".into())),
    };
    for (key, _) in fields {
        if !SCOPE_KEYS.contains(&key.as_str()) {
            return Ok(Some(format!(
                "scope says \"{key}\", which an adoption does not read: a scope names whole_brain (true) or where (a held reference), and may say delivery and when"
            )));
        }
    }
    if scope.get("whole_brain").is_some_and(|v| *v != Py::Bool(true)) {
        return Ok(Some("scope whole_brain, when given, is true".into()));
    }
    for key in ["where", "conversation"] {
        if let Some(value) = scope.get(key)
            && value
                .as_str()
                .is_none_or(|text| text.trim_matches(is_py_space).is_empty())
        {
            return Ok(Some(format!("scope {key}, when given, is a held reference")));
        }
    }
    if scope.get("where").is_some() && scope.get("conversation").is_some() {
        return Ok(Some("scope names where or conversation, not both".into()));
    }
    let whole = scope.get("whole_brain").is_some();
    let place = scope.get("where").or_else(|| scope.get("conversation")).is_some();
    if whole && place {
        return Ok(Some("scope names where or whole_brain, not both".into()));
    }
    if !whole && !place {
        return Ok(Some(
            "scope places nothing: it names whole_brain (true) or where (a held reference)".into(),
        ));
    }
    let knowing = definition(rec, kind)?
        .and_then(|(_, declared)| declared.get("knowing").and_then(Py::as_str).map(str::to_owned));
    if knowing.as_deref() != Some("how") {
        return Ok(Some(
            "scope places nothing: this Kind's material does not direct how work is done, so adopting it places it nowhere; adopt it without a scope"
                .into(),
        ));
    }
    let given = |name: &str| scope.get(name).filter(|v| !matches!(v, Py::None));
    let (delivery, when) = (given("delivery"), given("when"));
    let Some(delivery) = delivery else {
        return Ok(when.map(|_| {
            "a placement's `when` belongs to its `delivery`; name the delivery it conditions"
                .to_owned()
        }));
    };
    let Some(level @ ("full" | "conditional" | "reference")) = delivery.as_str() else {
        return Ok(Some(
            "a placement's `delivery` is one of \"full\", \"conditional\" or \"reference\""
                .into(),
        ));
    };
    let when = match when {
        None => None,
        Some(Py::Str(text)) => Some(text.as_str()),
        Some(_) => {
            return Ok(Some(
                "a placement's `when` is words: the condition the material applies under".into(),
            ));
        }
    };
    if level == "conditional" && when.is_none_or(|text| text.trim_matches(is_py_space).is_empty())
    {
        return Ok(Some(
            "a conditional placement needs the condition it applies under, in `when`".into(),
        ));
    }
    let limit = mentis_ops::compose::CONDITION_LIMIT;
    if when.is_some_and(|text| text.chars().count() > limit) {
        return Ok(Some(format!(
            "a placement's `when` is at most {limit} characters: a conditional delivery states its condition complete on one line, so a longer one is refused; say it shorter, or place the material by reference"
        )));
    }
    Ok(None)
}

fn ladder_value_error(op: &str, said: String) -> Answer {
    let recovery = if said.contains("requires_basis") {
        vec![
            format!("{op}(..., basis=[<a held reference: a Turn, an entry, an outcome or an artifact cite>])"),
            "contribute(kind=\"observation\", text, evidence) needs no basis".to_owned(),
        ]
    } else {
        vec![format!("call {op} again with what the reason names")]
    };
    crate::leases::structured_with_message(op, "validation", said.clone(), recovery, None, said)
}

/// `ladder_writes.held` for a reference the record does not hold. A reference that exists but is
/// not usable (deleted, a deletion record, an anchor) is still Python's to word.
fn held_or_said(rec: &mut Rec<'_, '_>, op: &str, reference: &str) -> R<Option<Answer>> {
    if rec.usable_basis(reference)? {
        return Ok(None);
    }
    if rec.entry(reference)?.is_some() {
        return fwd("a reference Python refuses");
    }
    let Some(shown) = pyjson::repr(reference) else {
        return fwd("a reference whose repr Python words");
    };
    Ok(Some(ladder_value_error(op, missing_words(&shown))))
}

/// `ladder_writes.challenge`: an objection note, the dispute carrying its evidence, and the act.
/// It revokes nothing.
pub(crate) fn challenge(rec: &mut Rec<'_, '_>, grant: &Grant, args: &Py,
                        world: &mut World<'_>) -> R<Answer> {
    // WHAT A LATER RECORD REGARDS: checked before anything is written, linked once the record
    // exists.
    let carried = who(grant)?;
    if let Some(parent) = carried.parent.as_deref()
        && rec.expectation(Some(parent))?.is_none()
    {
        return fwd("an expectation Python diagnoses");
    }
    let regarding = match crate::regarding::check_regarding(rec, args.get("regarding"))? {
        Ok(ids) => ids,
        Err(why) => return Ok(plain_refusal(why)),
    };
    let target = match args.get("target") {
        None | Some(Py::None) => return Ok(ladder_value_error("challenge", missing_words("None"))),
        Some(Py::Str(target)) => target.as_str(),
        Some(_) => return fwd("a challenge target Python diagnoses"),
    };
    if let Some(answer) = held_or_said(rec, "challenge", target)? {
        return Ok(answer);
    }
    let because = match args.get("because").and_then(Py::as_str).map(|b| b.trim_matches(is_py_space)) {
        Some(because) if !because.is_empty() => because,
        _ => return Ok(ladder_value_error("challenge", BLANK_REASON.into())),
    };
    let cited: Vec<&str> = match args.get("evidence") {
        None | Some(Py::None) => Vec::new(),
        Some(Py::List(items)) => {
            let mut refs = Vec::new();
            for item in items {
                match item.as_str() {
                    Some(reference) => refs.push(reference),
                    None => return Ok(ladder_value_error("challenge", EVIDENCE_SHAPE.into())),
                }
            }
            refs
        }
        // `evidence or []`: a falsy value of another shape is no evidence.
        Some(other) if !other.truthy() => Vec::new(),
        Some(_) => return Ok(ladder_value_error("challenge", EVIDENCE_SHAPE.into())),
    };
    let mut evidence: Vec<String> = Vec::new();
    for reference in cited {
        if let Some(answer) = held_or_said(rec, "challenge", reference)? {
            return Ok(answer);
        }
        if !evidence.iter().any(|seen| seen == reference) {
            evidence.push(reference.to_owned());
        }
    }
    if !is_relation(rec, DISPUTES)? {
        return fwd("a Brain whose ladder vocabulary Python diagnoses");
    }
    let w = who(grant)?;
    let note = established_note(rec, world, because, &w.actor, &w.wrote)?;
    let mut dispute_body = pyjson::dict([("reason", Py::str(because))]);
    if !evidence.is_empty() {
        dispute_body.set("evidence", Py::List(evidence.iter().map(Py::str).collect()));
    }
    let disputed = ladder_link(rec, world, &note, target, DISPUTES, dispute_body,
                               &w.actor, &w.wrote)?;
    let turn = match w.parent.as_deref() {
        Some(parent) => rec.expectation(Some(parent))?.and_then(|expectation| expectation.turn),
        None => None,
    };
    let challenged = act(rec, world, &w.actor, "material-disputed", w.here.as_deref(),
        turn.as_deref(), Some((&grant.execution, &grant.runtime)), Py::str(because),
        w.parent.as_deref(), vec![Py::str(target)], pyjson::dict([
            ("link", Py::str(&disputed)), ("objection", Py::str(&note)),
            ("persona", Py::opt_str(grant.persona.as_deref())),
        ]))?;
    rec.forget();
    let mut body = pyjson::dict([
        ("entry", Py::str(target)), ("disputed", Py::str(&disputed)),
        ("objection", Py::str(&note)), ("act", Py::str(challenged)),
        ("evidence", Py::List(evidence.iter().map(Py::str).collect())),
        ("revokes", Py::str("nothing")), ("standing", standing(rec, target)?),
    ]);
    let regards = crate::regarding::link_regarding(
        rec, world, &disputed, &regarding, &w.actor, &w.wrote)?;
    if !regards.is_empty() {
        body.set("regards", Py::List(regards.iter().map(Py::str).collect()));
    }
    Ok(Answer { status: 200, body })
}

/// `ladder_writes.withdraw`: only the challenger may close their still-open objection. The
/// dispute and withdrawal remain readable; no standing is changed.
pub(crate) fn withdraw(rec: &mut Rec<'_, '_>, grant: &Grant, args: &Py,
                       world: &mut World<'_>) -> R<Answer> {
    withdraw_as(rec, grant, args, world, None, None)
}

/// The same challenge-withdrawal writer for the owner-authenticated entry route.
pub(crate) fn withdraw_owner(
    rec: &mut Rec<'_, '_>,
    target: &str,
    actor: &str,
    args: &Py,
    conversation: Option<String>,
    world: &mut World<'_>,
) -> R<Answer> {
    let grant = Grant {
        scope: "manual-session".into(),
        participant: Some(actor.to_owned()),
        conversation,
        ..Grant::default()
    };
    withdraw_as(
        rec,
        &grant,
        args,
        world,
        Some(Some(crate::versions::UNATTRIBUTED.to_owned())),
        Some(target),
    )
}

fn withdraw_as(
    rec: &mut Rec<'_, '_>,
    grant: &Grant,
    args: &Py,
    world: &mut World<'_>,
    wrote: Option<Option<String>>,
    expected_target: Option<&str>,
) -> R<Answer> {
    let Some(dispute) = args.get("dispute").and_then(Py::as_str).filter(|d| !d.is_empty()) else {
        return Ok(ladder_value_error("withdraw_challenge", NAME_THE_DISPUTE.into()));
    };
    if !rec.usable_basis(dispute)? {
        if rec.entry(dispute)?.is_some() {
            return fwd("a challenge withdrawal Python diagnoses");
        }
        return Ok(ladder_value_error("withdraw_challenge", NAME_THE_DISPUTE.into()));
    }
    let mut link: Option<(String, String, String)> = None;
    let mut odd = false;
    rec.tx.query(LINK_BY_ID, &[Param::Text(dispute)], &mut |row| {
        match (text_col(row, 0)?, text_col(row, 1)?, text_col(row, 2)?, text_col(row, 3)?) {
            (Some(from), Some(to), Some(relation), Some(actor)) => {
                link = Some((from, to, actor));
                if relation != DISPUTES { odd = true; }
            }
            _ => odd = true,
        }
        Ok(Flow::Stop)
    })?;
    let Some((_, target, challenger)) = link else {
        // Not a link at all: `challenge_link` names the same thing.
        return Ok(ladder_value_error("withdraw_challenge", NAME_THE_LINK.into()));
    };
    if odd {
        return Ok(ladder_value_error("withdraw_challenge", NAME_THE_LINK.into()));
    }
    if expected_target.is_some_and(|expected| expected != target) {
        return Ok(ladder_value_error("withdraw_challenge", NAME_THE_LINK.into()));
    }
    // `reason(because)` is said before the challenger is compared.
    let Some(because) = args.get("because").and_then(Py::as_str) else {
        return Ok(ladder_value_error("withdraw_challenge", BLANK_REASON.into()));
    };
    let because = because.trim_matches(is_py_space);
    if because.is_empty() {
        return Ok(ladder_value_error("withdraw_challenge", BLANK_REASON.into()));
    }
    let mut w = who(grant)?;
    if let Some(wrote) = wrote {
        w.wrote = wrote;
    }
    if challenger != w.actor {
        let Some(shown) = pyjson::repr(&challenger) else {
            return fwd("a challenger whose repr Python words");
        };
        return Ok(ladder_value_error("withdraw_challenge", format!(
            "only the participant who made a challenge may withdraw it; this one is attributed to {shown}. Setting aside another participant's challenge is the owner's act")));
    }
    let mut resolved = false;
    rec.tx.query(CHALLENGE_RESOLUTIONS, &[Param::Text(&target)], &mut |row| {
        let relation = text_col(row, 0)?;
        let body = json_col(row, 1)?;
        if let (Some(relation), Some(body)) = (relation, body) {
            let names = match relation.as_str() {
                WITHDRAWS => body.get("dispute"),
                "supports" => body.get("sets_aside"),
                _ => None,
            };
            if names.and_then(Py::as_str) == Some(dispute) {
                resolved = true;
                return Ok(Flow::Stop);
            }
        }
        Ok(Flow::Continue)
    })?;
    if resolved {
        return fwd("a challenge already withdrawn or set aside");
    }
    if !is_relation(rec, WITHDRAWS)? {
        return fwd("a Brain whose ladder vocabulary Python diagnoses");
    }
    let note = established_note(rec, world, because, &w.actor, &w.wrote)?;
    let withdrawn = ladder_link(rec, world, &note, &target, WITHDRAWS,
        pyjson::dict([("dispute", Py::str(dispute))]), &w.actor, &w.wrote)?;
    let turn = match w.parent.as_deref() {
        Some(parent) => rec.expectation(Some(parent))?.and_then(|expectation| expectation.turn),
        None => None,
    };
    let act_id = act(rec, world, &w.actor, "challenge-withdrawn", w.here.as_deref(),
        turn.as_deref(), Some((&grant.execution, &grant.runtime)), Py::str(because),
        w.parent.as_deref(), vec![Py::str(&target)], pyjson::dict([
            ("dispute", Py::str(dispute)), ("link", Py::str(&withdrawn)),
            ("note", Py::str(&note)), ("persona", Py::opt_str(grant.persona.as_deref())),
        ]))?;
    rec.forget();
    Ok(Answer { status: 200, body: pyjson::dict([
        ("entry", Py::str(&target)), ("withdrawn", Py::str(&withdrawn)),
        ("dispute", Py::str(dispute)), ("note", Py::str(&note)),
        ("act", Py::str(act_id)), ("standing", standing(rec, &target)?),
    ]) })
}

/// `ladder_writes.record`, for the deliberately narrow body/grounds shape described above.
pub(crate) fn record_material(
    rec: &mut Rec<'_, '_>,
    grant: &Grant,
    args: &Py,
    world: &mut World<'_>,
) -> R<Answer> {
    record_material_as(Some("record_material"), rec, grant, args, world)
}

fn declared_form(declared: &Py) -> &[(String, Py)] {
    match declared.get("form") {
        Some(Py::Dict(items)) => items,
        _ => &[],
    }
}

/// A `body_refusal` answer: `{error, field}`, as Python's checks begin theirs.
fn refused_field(error: String, field: &str) -> Py {
    dict([("error", Py::Str(error)), ("field", Py::str(field))])
}

fn and(mut refusal: Py, name: &str, value: Py) -> Py {
    refusal.set(name, value);
    refusal
}

/// `conversation.body_refusal` for the inputs a Kind's `form` declares
/// (conversation/__init__.py:572): the whole refusal, whose `error` is its words.
fn form_refusal(
    rec: &mut Rec<'_, '_>,
    kind: &str,
    form: &[(String, Py)],
    body: &Py,
) -> R<Option<Py>> {
    let carried = |name: &str| match body.get(name) {
        None | Some(Py::None) => None,
        Some(Py::Str(text)) if text.is_empty() => None,
        Some(Py::List(items)) if items.is_empty() => None,
        Some(value) => Some(value),
    };
    // `capability_refusal` runs first, over every `capabilities` field, against `types.Capability`'s
    // values (`mentis_ops::capabilities::NAMES`, held to `api.capability_names()` by agent_reads).
    for (name, declaration) in form {
        if declaration.get("input").and_then(Py::as_str) != Some("capabilities") {
            continue;
        }
        let said = match body.get(name) {
            None | Some(Py::None) => continue,
            Some(Py::Str(text)) if text.is_empty() => continue,
            Some(value) => value,
        };
        let mut known = mentis_ops::capabilities::NAMES.to_vec();
        known.sort_unstable();
        let known_list = Py::List(known.iter().map(|x| Py::str(*x)).collect());
        let names: Option<Vec<&str>> = match said {
            Py::List(items) => items.iter().map(Py::as_str).collect(),
            _ => None,
        };
        let refusal = |error: String| {
            dict([
                ("error", Py::Str(error)),
                ("kind", Py::str(kind)),
                ("field", Py::str(name)),
            ])
        };
        let Some(names) = names else {
            let answer = refusal(format!("`{name}` is a list of capability names"));
            return Ok(Some(and(and(answer, "given", said.clone()), "known", known_list)));
        };
        let unknown: Vec<&str> = names
            .into_iter()
            .filter(|x| !mentis_ops::capabilities::NAMES.contains(x))
            .collect();
        if !unknown.is_empty() {
            let answer = refusal(format!(
                "{} name no capability any runtime can declare, so nothing could ever satisfy them. Known: {}",
                spell_list(&unknown)?,
                spell_list(&known)?
            ));
            let unknown = Py::List(unknown.into_iter().map(Py::str).collect());
            return Ok(Some(and(and(answer, "unknown", unknown), "known", known_list)));
        }
    }
    // `reference_refusal`: one loop over the form in order, by input.
    for (name, declaration) in form {
        let Some(value) = carried(name) else { continue };
        match declaration.get("input").and_then(Py::as_str) {
            Some("participant") => {
                if let Some(said) = entry_of_kind_refusal(rec, value, name, Want::Participant)? {
                    return Ok(Some(said));
                }
            }
            Some("persona") => {
                if let Some(said) = entry_of_kind_refusal(rec, value, name, Want::Persona)? {
                    return Ok(Some(said));
                }
            }
            Some("list") => {
                if !matches!(value, Py::List(items) if items.iter().all(|x| matches!(x, Py::Str(_)))) {
                    let answer = refused_field(format!("`{name}` is a list of lines"), name);
                    return Ok(Some(and(answer, "given", value.clone())));
                }
            }
            Some("activities") => {
                if let Some(said) = rows_refusal(rec, name, value)? {
                    return Ok(Some(said));
                }
            }
            _ => {}
        }
    }
    Ok(None)
}

/// `conversation.body_refusal(corpus, kind, body, capability_names())`, for the generic owner
/// writers. A Kind the record doesn't define declares nothing to check.
pub(crate) fn body_refusal(rec: &mut Rec<'_, '_>, kind: &str, body: &Py) -> R<Option<Py>> {
    let Some((_, declared)) = definition(rec, kind)? else {
        return Ok(None);
    };
    form_refusal(rec, kind, declared_form(&declared), body)
}

/// The Kind's own refusal of a body's field names (`spine.seam.write`), with the Kind version the
/// entry is written against.
pub(crate) fn validate_kind_fields(
    rec: &mut Rec<'_, '_>, kind: &str, body: &Py,
) -> R<Option<Result<(i64, Py), String>>> {
    let Some((version, declared)) = definition(rec, kind)? else { return Ok(None); };
    if let Some(Py::List(allowed)) = declared.get("fields") {
        let mut names = Vec::new();
        for name in allowed {
            let Some(name) = name.as_str() else {
                return fwd("a Kind whose declared fields aren't all words");
            };
            names.push(name.to_owned());
        }
        let Py::Dict(fields) = body else {
            return Ok(Some(Err("an entry body is an object".to_owned())));
        };
        if fields.iter().any(|(given, _)| !names.contains(given)) {
            names.sort();
            let mut given: Vec<&str> = fields.iter().map(|(name, _)| name.as_str()).collect();
            given.sort();
            let allowed = names.iter().map(String::as_str).collect::<Vec<_>>();
            return Ok(Some(Err(format!("{kind} allows {}, got {}",
                spell_list(&allowed)?, spell_list(&given)?))));
        }
    }
    Ok(Some(Ok((version, declared))))
}

#[derive(Clone, Copy)]
enum Want {
    Participant,
    Persona,
    /// Procedural material a child is given (a `how` Kind, not a Persona, no activities of its own).
    Procedural,
}

fn spell_list(items: &[&str]) -> R<String> {
    let parts = items.iter().map(|x| crate::artifacts::repr(x)).collect::<R<Vec<_>>>()?;
    Ok(format!("[{}]", parts.join(", ")))
}

const ACTIVITY_KEYS: [&str; 8] = [
    "key", "what", "who", "disciplines", "done_when", "coordinates", "default_tier",
    "authority_sensitive",
];
const WHO_KEYS: [&str; 3] = ["persona", "participant", "role"];
const TIERS: [&str; 3] = ["economy", "coding", "frontier"];

/// `_entry_of_kind_refusal`.
fn entry_of_kind_refusal(
    rec: &mut Rec<'_, '_>,
    reference: &Py,
    field: &str,
    want: Want,
) -> R<Option<Py>> {
    let Some(id) = reference
        .as_str()
        .filter(|x| !x.trim_matches(is_py_space).is_empty())
    else {
        let answer = refused_field(format!("`{field}` is an entry reference"), field);
        return Ok(Some(and(answer, "given", reference.clone())));
    };
    let ref_repr = crate::artifacts::repr(id)?;
    let Some(row) = crate::versions::entry_row(rec, id)? else {
        let answer = refused_field(
            format!("{ref_repr} is not something this record holds, so `{field}` cannot name it"),
            field,
        );
        return Ok(Some(and(answer, "names", Py::str(id))));
    };
    let kind = row.def_name.clone();
    let ok_kind = match want {
        Want::Participant => kind.as_deref() == Some("participant"),
        Want::Persona => kind.as_deref() == Some("persona"),
        Want::Procedural => match kind.as_deref() {
            Some(k) if k != "persona" => match definition(rec, k)? {
                Some((_, declared)) => {
                    declared.get("knowing").and_then(Py::as_str) == Some("how")
                        && !declared_form(&declared)
                            .iter()
                            .any(|(_, d)| d.get("input").and_then(Py::as_str) == Some("activities"))
                }
                None => false,
            },
            _ => false,
        },
    };
    if row.family.as_deref() != Some("entry") || row.link_from.is_some() || !ok_kind {
        let kind_repr = match &kind {
            Some(k) => crate::artifacts::repr(k)?,
            None => "None".to_owned(),
        };
        let why = match want {
            Want::Participant => "a Participant",
            Want::Persona => "a Persona",
            Want::Procedural => {
                "procedural material a child is given -- a Kind that directs how work is done, not a Persona and not material that carries activities of its own"
            }
        };
        let answer = refused_field(
            format!("{ref_repr} is {kind_repr} material; `{field}` names {why}"),
            field,
        );
        return Ok(Some(and(and(answer, "names", Py::str(id)), "kind", Py::opt_str(kind.as_deref()))));
    }
    if let Some(refusal) = crate::versions::inert_refusal(rec, &[Some(id)])? {
        let error = refusal.get("error").and_then(Py::as_str).unwrap_or_default().to_owned();
        let answer = refused_field(format!("{ref_repr} cannot be named in `{field}`: {error}"), field);
        return Ok(Some(and(answer, "names", Py::str(id))));
    }
    Ok(None)
}

/// `_rows_refusal` for one `activities` value.
fn rows_refusal(rec: &mut Rec<'_, '_>, name: &str, value: &Py) -> R<Option<Py>> {
    let Py::List(rows) = value else {
        let answer = refused_field(format!("`{name}` is a list of activities"), name);
        return Ok(Some(and(answer, "given", value.clone())));
    };
    let keys = spell_list(&ACTIVITY_KEYS)?;
    let mut seen: Vec<&str> = Vec::new();
    for (i, row) in rows.iter().enumerate() {
        let at = format!("{name}[{i}]");
        let Py::Dict(fields) = row else {
            return Ok(Some(refused_field(format!("`{at}` is an activity: an object holding {keys}"), &at)));
        };
        let mut extra: Vec<&str> = fields
            .iter()
            .map(|(k, _)| k.as_str())
            .filter(|k| !ACTIVITY_KEYS.contains(k))
            .collect();
        extra.sort_unstable();
        if !extra.is_empty() {
            return Ok(Some(refused_field(format!(
                "`{at}` says {}, which an activity does not hold; it holds {keys}",
                spell_list(&extra)?
            ), &at)));
        }
        let key = row.get("key");
        let key_ok = match key {
            Some(Py::Str(k)) => {
                let n = k.chars().count();
                (1..=40).contains(&n)
                    && k.chars().enumerate().all(|(j, c)| {
                        c.is_ascii_alphanumeric() || (j > 0 && matches!(c, '_' | '.' | '-'))
                    })
            }
            _ => false,
        };
        if !key_ok {
            return Ok(Some(and(refused_field(format!(
                "`{at}.key` names the activity: letters, digits, `_`, `.` or `-`, up to 40, starting with a letter or digit"
            ), &at), "given", row.get("key").cloned().unwrap_or(Py::None))));
        }
        let key = key.and_then(Py::as_str).unwrap_or_default();
        if seen.contains(&key) {
            return Ok(Some(refused_field(format!(
                "two activities are keyed {}; a key names one activity",
                crate::artifacts::repr(key)?
            ), &at)));
        }
        seen.push(key);
        if !matches!(row.get("what"), Some(Py::Str(w)) if !w.trim_matches(is_py_space).is_empty()) {
            return Ok(Some(refused_field(format!("`{at}.what` says what the activity is"), &at)));
        }
        let words = |v: Option<&Py>| match v {
            None => true,
            Some(x) => !x.truthy() || matches!(x, Py::Str(_)),
        };
        if !words(row.get("done_when")) {
            return Ok(Some(refused_field(format!("`{at}.done_when` is words"), &at)));
        }
        for flag in ["coordinates", "authority_sensitive"] {
            if !matches!(row.get(flag), None | Some(Py::Bool(_))) {
                return Ok(Some(refused_field(format!("`{at}.{flag}` is true or false"), &at)));
            }
        }
        let tier_ok = match row.get("default_tier") {
            None | Some(Py::None) => true,
            Some(Py::Str(t)) => t.is_empty() || TIERS.contains(&t.as_str()),
            _ => false,
        };
        if !tier_ok {
            return Ok(Some(and(refused_field(format!("`{at}.default_tier` is one of {}", spell_list(&TIERS)?), &at), "given", row.get("default_tier").cloned().unwrap_or(Py::None))));
        }
        let empty = Py::Dict(Vec::new());
        let who = match row.get("who") {
            Some(w) if w.truthy() => w,
            _ => &empty,
        };
        let who_ok = matches!(who, Py::Dict(items) if items.iter().all(|(k, _)| WHO_KEYS.contains(&k.as_str())));
        if !who_ok {
            return Ok(Some(and(refused_field(format!("`{at}.who` holds {}", spell_list(&WHO_KEYS)?), &at), "given", who.clone())));
        }
        for (k, want) in [("persona", Want::Persona), ("participant", Want::Participant)] {
            if let Some(v) = who.get(k).filter(|v| v.truthy())
                && let Some(said) = entry_of_kind_refusal(rec, v, &format!("{at}.who.{k}"), want)?
            {
                return Ok(Some(said));
            }
        }
        if !words(who.get("role")) {
            return Ok(Some(refused_field(format!("`{at}.who.role` is words"), &at)));
        }
        let none = Py::List(Vec::new());
        let ds = match row.get("disciplines") {
            Some(d) if d.truthy() => d,
            _ => &none,
        };
        let Py::List(ds) = ds else {
            return Ok(Some(refused_field(format!("`{at}.disciplines` is a list of references"), &at)));
        };
        for d in ds {
            if let Some(said) =
                entry_of_kind_refusal(rec, d, &format!("{at}.disciplines"), Want::Procedural)?
            {
                return Ok(Some(said));
            }
        }
    }
    Ok(None)
}

fn record_material_as(
    op: Option<&str>,
    rec: &mut Rec<'_, '_>,
    grant: &Grant,
    args: &Py,
    world: &mut World<'_>,
) -> R<Answer> {
    // AN OUTCOME OF THE WORK THIS RUN CARRIES IS RECORDED AGAINST POSTS OF THAT WORK'S THREAD
    // (`_outcome_misplaced`), checked before anything is written.
    let carried = who(grant)?;
    if let Some(parent) = carried.parent.as_deref()
        && rec.expectation(Some(parent))?.is_none()
    {
        return fwd("an expectation Python diagnoses");
    }
    let regarding = match crate::regarding::check_regarding(rec, args.get("regarding"))? {
        Ok(ids) => ids,
        Err(why) => return Ok(plain_refusal(why)),
    };
    if let Some(parent) = carried.parent.as_deref()
        && text_arg(args, "kind")? == "outcome"
            && let Some(misplaced) =
                crate::thread_placement::outcome_misplaced(rec, args, parent, &carried.actor)?
        {
            return Ok(plain_refusal(misplaced));
        }
    let Some(Py::Str(kind)) = args.get("kind") else {
        return fwd("a material Kind Python words");
    };
    // The revision path's internal record call has no op to word a refusal under: Python's.
    let say = |said: String| match op {
        Some(op) => Ok(ladder_value_error(op, said)),
        None => fwd("a material Kind or body Python words"),
    };
    if matches!(
        kind.as_str(),
        "response-set" | "answer" | "marked-ready" | "own-words" | "interpretation"
            | "interpretation-reply" | "timer-mark"
    ) {
        let said = format!(
            "a {kind} is written only by its own operation (filling in the block it belongs to), never by a generic door"
        );
        return say(said);
    }
    let defined = definition(rec, kind)?;
    let Some((version, declared)) = defined.filter(|(_, declared)| {
        matches!(declared.get("knowing").and_then(Py::as_str), Some("that" | "how"))
    }) else {
        let said = format!(
            "{} is not material this surface can record: its current definition declares no usable `knowing`, so nothing says whether its material states something ('that') or directs how work is done ('how')",
            crate::artifacts::repr(kind)?
        );
        return say(said);
    };
    let (body, fields) = match args.get("body") {
        Some(body @ Py::Dict(fields)) if !fields.is_empty() => (body, fields),
        _ => {
            return say("recorded material needs a body".to_owned());
        }
    };
    let contextual = matches!(declared.get("fields"), Some(Py::List(names))
        if names.iter().any(|field| field.as_str() == Some("result"))
            && names.iter().any(|field| field.as_str() == Some("attempted")));
    // THE KIND'S OWN INPUTS (`body_refusal`): capabilities, participant/persona references, line
    // lists, and activity row groups.
    if let Some(refusal) = form_refusal(rec, kind, declared_form(&declared), body)? {
        return say(refusal.get("error").and_then(Py::as_str).unwrap_or_default().to_owned());
    }
    let basis = plain_basis(args.get("basis"))?;
    if declared.get("requires_basis") == Some(&Py::Bool(true)) && basis.is_empty() {
        let Some(op) = op else {
            return fwd("a required-basis refusal Python words");
        };
        let said = format!("{} {}", crate::artifacts::repr(kind)?, REQUIRES_BASIS_TAIL);
        return Ok(ladder_value_error(op, said));
    }
    // `basis_reference`: a held base, and for any `adm-<12hex>` (plain or byte-range citation)
    // checked against the held file via `describe_artifact(..., Verify::Full)`.
    let mut checked_basis: Vec<CheckedBasis> = Vec::with_capacity(basis.len());
    for reference in &basis {
        match check_basis_reference(rec, world.window, reference)? {
            Ok(checked) => checked_basis.push(checked),
            Err(refusal) => {
                let Some(op) = op else {
                    return fwd("a basis citation Python refuses");
                };
                return Ok(ladder_value_error(op, refusal.into_words()?));
            }
        }
    }
    // `outcome_refs`: contextual requirements when `contextual`, and `outcome_of` / `in_context`
    // on any Kind, checked in Python's order after `basis_refs`.
    let context = match outcome_refs(
        rec,
        contextual,
        body,
        args.get("outcome_of"),
        args.get("in_context"),
    )? {
        Ok(pairs) => pairs,
        Err(said) => return say(said),
    };
    // A Conversation is the container in which work happened, not the material whose efficacy
    // ordinary work may evaluate. An explicitly organising run can still use the generic ladder.
    let mut evaluates_conversation = false;
    for (relation, reference) in &context {
        if *relation == "outcome-of"
            && rec
                .entry(reference)?
                .is_some_and(|entry| entry.def_name.as_deref() == Some("conversation"))
        {
            evaluates_conversation = true;
            break;
        }
    }
    if evaluates_conversation && !crate::turns::admitted(rec, grant, "coordinate")? {
        return say(
            "recording an outcome of a Conversation is organising: ordinary work records the Conversation as in_context and names the adopted material in outcome_of"
                .to_owned(),
        );
    }
    // `corpus.write`: a body may carry only the fields its Kind declares. Written after the
    // basis and outcome checks, before any link is.
    if let Some(Py::List(allowed)) = declared.get("fields") {
        let mut names = Vec::new();
        for name in allowed {
            let Some(name) = name.as_str() else {
                return fwd("a Kind whose declared fields aren't all words");
            };
            names.push(name.to_owned());
        }
        if fields.iter().any(|(given, _)| !names.contains(given)) {
            let Some(op) = op else {
                return fwd("a material body Python words");
            };
            names.sort();
            let mut given: Vec<&str> = fields.iter().map(|(name, _)| name.as_str()).collect();
            given.sort();
            let spell = |items: &[&str]| -> R<String> {
                let said: Vec<String> = items
                    .iter()
                    .map(|item| crate::artifacts::repr(item))
                    .collect::<R<_>>()?;
                Ok(format!("[{}]", said.join(", ")))
            };
            let allowed_said = spell(&names.iter().map(String::as_str).collect::<Vec<_>>())?;
            let said = format!("{kind} allows {allowed_said}, got {}", spell(&given)?);
            return Ok(ladder_value_error(op, said));
        }
    }
    for item in &checked_basis {
        let relation = if item.extracted {
            EXTRACTED_FROM
        } else {
            DERIVED_FROM
        };
        if let Some(refusal) = vocabulary_refusal(rec, relation)? {
            return say(refusal);
        }
    }
    for (relation, _) in &context {
        if let Some(refusal) = vocabulary_refusal(rec, relation)? {
            return say(refusal);
        }
    }

    let w = who(grant)?;
    let turn = match w.parent.as_deref() {
        Some(parent) => Some(
            rec.expectation(Some(parent))?
                .ok_or(crate::artifacts::Stop::Forward(
                    "an expectation Python diagnoses",
                ))?
                .turn,
        ),
        None => None,
    }
    .flatten();
    let entry = (world.new_id)("ent");
    rec.tx.append_entry(&EntryRecord {
        id: entry.clone(),
        family: "entry".into(),
        def_name: Some(kind.clone()),
        def_version: Some(version),
        body: body.clone(),
        attributed_to: w.actor.clone(),
        written_by: w.wrote.clone(),
        recorded_at: world.now,
        origin: None,
        link_from: None,
        link_to: None,
        link_relation: None,
        link_relation_version: None,
    })?;
    let mut links = Vec::new();
    for item in checked_basis {
        links.push(ladder_link(
            rec,
            world,
            &entry,
            &item.base,
            if item.extracted {
                EXTRACTED_FROM
            } else {
                DERIVED_FROM
            },
            pyjson::dict([("cite", item.cite.map_or(Py::None, Py::Str))]),
            &w.actor,
            &w.wrote,
        )?);
    }
    for (relation, reference) in context {
        links.push(ladder_link(rec, world, &entry, &reference, relation,
            Py::Dict(Vec::new()), &w.actor, &w.wrote)?);
    }
    let recorded = act(
        rec,
        world,
        &w.actor,
        "material-recorded",
        w.here.as_deref(),
        turn.as_deref(),
        Some((&grant.execution, &grant.runtime)),
        Py::None,
        w.parent.as_deref(),
        vec![Py::str(&entry)],
        pyjson::dict([
            ("kind", Py::str(kind)),
            ("links", Py::List(links.iter().map(Py::str).collect())),
            ("persona", Py::opt_str(grant.persona.as_deref())),
        ]),
    )?;
    let produced = is_relation(rec, PRODUCED)?;
    if produced {
        ladder_link(
            rec,
            world,
            &recorded,
            &entry,
            PRODUCED,
            Py::Dict(Vec::new()),
            &w.actor,
            &w.wrote,
        )?;
    }
    let mut answer = pyjson::dict([
        ("ok", Py::Bool(true)),
        ("entry", Py::str(&entry)),
        ("kind", Py::str(kind)),
        ("links", Py::List(links.iter().map(Py::str).collect())),
        ("act", Py::str(&recorded)),
        ("status", Py::str("recorded")),
        ("stands", Py::Bool(false)),
        ("production_recorded", Py::Bool(produced)),
    ]);
    if !produced {
        answer.set(
            "why_not",
            Py::str("this Brain does not define 'produced' as a Relation; it defines it as something else, or not at all"),
        );
    }
    let regards =
        crate::regarding::link_regarding(rec, world, &entry, &regarding, &w.actor, &w.wrote)?;
    if !regards.is_empty() {
        answer.set("regards", Py::List(regards.iter().map(Py::str).collect()));
    }
    Ok(Answer {
        status: 200,
        body: answer,
    })
}

/// The compatibility alias's common form. Adoptable material opens its owner request in this same
/// transaction, including an explicitly named replacement set.
pub(crate) fn propose_material(
    rec: &mut Rec<'_, '_>,
    grant: &Grant,
    args: &Py,
    world: &mut World<'_>,
) -> R<Answer> {
    // AN ORGANISING OP, HELD TO THE AUTHORITY IN FORCE (`_authority_now`), not to the operations
    // the grant was minted with: the owner may have narrowed the work since (secverify area 2).
    if !crate::turns::admitted(rec, grant, "propose_material")? {
        return fwd("propose_material not admitted by the authority in force");
    }
    let Some(kind) = args.get("kind").and_then(Py::as_str) else {
        return fwd("a material Kind Python words");
    };
    let Some((_, declared)) = definition(rec, kind)? else {
        return fwd("a material Kind the record doesn't define");
    };
    let adoptable = matches!(
        declared.get("knowing").and_then(Py::as_str),
        Some("that" | "how")
    ) && declared.get("standing_apt") == Some(&Py::Bool(true));
    let mut answer = record_material_as(Some("propose_material"), rec, grant, args, world)?;
    if answer.status != 200 {
        return Ok(answer);
    }
    if adoptable {
        let entry = answer.body.get("entry").and_then(Py::as_str)
            .ok_or(Stop::Forward("a recorded material answer without its entry"))?
            .to_owned();
        let mut adoption_args = args.clone();
        if !adoption_args.get("because").is_some_and(Py::truthy) {
            adoption_args.set("because", Py::str("proposed for owner adoption"));
        }
        match adoption_args.get("because") {
            Some(Py::Str(because)) if !because.trim_matches(is_py_space).is_empty() => {}
            _ => {
                rec.refused = true;
                return Ok(ladder_value_error("propose_material", BLANK_REASON.into()));
            }
        }
        let asked = adoption(rec, grant, &adoption_args, world, &entry, None)?;
        if let Py::Dict(fields) = asked.body {
            for (key, value) in fields {
                if key != "entry" {
                    answer.body.set(&key, value);
                }
            }
        }
        return Ok(answer);
    }
    answer.body.set("request", Py::None);
    answer.body.set(
        "request_why_not",
        Py::str(format!("recorded as evidence; {NOT_ADOPTABLE}")),
    );
    Ok(answer)
}

/// The common adoption door: an already-recorded, adoptable entry, optionally put forward to
/// replace an explicit set of held predecessors, or a common text-bodied revision of held
/// material. Richer revision bodies and revision evidence remain Python's.
pub(crate) fn request_adoption(
    rec: &mut Rec<'_, '_>,
    grant: &Grant,
    args: &Py,
    world: &mut World<'_>,
) -> R<Answer> {
    request_adoption_as(rec, grant, args, world, None)
}

/// The same adoption writer for the owner-authenticated entry route. Its attribution is supplied
/// by the request and its observed writer is the owner door, not a worker runtime.
pub(crate) fn request_adoption_owner(
    rec: &mut Rec<'_, '_>,
    entry: &str,
    actor: &str,
    args: &Py,
    conversation: Option<String>,
    world: &mut World<'_>,
) -> R<Answer> {
    let mut args = args.clone();
    args.set("entry", Py::str(entry));
    let grant = Grant {
        scope: "manual-session".into(),
        participant: Some(actor.to_owned()),
        conversation,
        ..Grant::default()
    };
    let mut answer = request_adoption_as(
        rec,
        &grant,
        &args,
        world,
        Some(Some(crate::versions::UNATTRIBUTED.to_owned())),
    )?;
    if let Py::Dict(fields) = &mut answer.body {
        fields.retain(|(name, _)| name != "evidence");
    }
    Ok(answer)
}

fn request_adoption_as(
    rec: &mut Rec<'_, '_>,
    grant: &Grant,
    args: &Py,
    world: &mut World<'_>,
    wrote: Option<Option<String>>,
) -> R<Answer> {
    if args.get("of").is_some_and(Py::truthy) || args.get("body").is_some_and(Py::truthy) {
        return revision_adoption(rec, grant, args, world, wrote);
    }
    let Some(entry) = args.get("entry").and_then(Py::as_str).filter(|s| !s.is_empty()) else {
        return fwd("an adoption target Python diagnoses");
    };
    if let Some(answer) = adoption_diagnosed(rec, grant, args, entry)? {
        return Ok(answer);
    }
    let mut answer = adoption(rec, grant, args, world, entry, wrote)?;
    answer.body.set("evidence", Py::List(Vec::new()));
    Ok(answer)
}

/// The ladder's own diagnostics for the plain adoption request, said natively in Python's order
/// (the worker's delivery gate, then `ladder_writes.request`): a validation refusal, nothing
/// written. Anything this does not word is left to `adoption`, which forwards it.
fn adoption_diagnosed(
    rec: &mut Rec<'_, '_>,
    grant: &Grant,
    args: &Py,
    entry: &str,
) -> R<Option<Answer>> {
    adoption_or_revision_diagnosed(rec, grant, args, Some(entry), None)
}

/// The shared diagnostics: `entry` for the plain request, `of` for a revision (exactly one).
fn adoption_or_revision_diagnosed(
    rec: &mut Rec<'_, '_>,
    grant: &Grant,
    args: &Py,
    entry_opt: Option<&str>,
    of: Option<&str>,
) -> R<Option<Answer>> {
    const OP: &str = "request_adoption";
    let entry = entry_opt.unwrap_or("");
    // The worker's gate: a dispatched run proposes successors only to what it was delivered.
    if grant.scope != "manual-session" {
        // A string `replaces` is iterated by character, as Python does.
        let letters: Vec<String>;
        let named: Vec<&str> = match args.get("replaces") {
            Some(Py::List(items)) => items.iter().filter_map(Py::as_str).collect(),
            Some(Py::Str(text)) => {
                letters = text.chars().map(String::from).collect();
                letters.iter().map(String::as_str).collect()
            }
            Some(other) if other.truthy() => return fwd("a replacement set Python diagnoses"),
            _ => Vec::new(),
        };
        let delivered = grant.delivered.as_deref().unwrap_or_default();
        let named: Vec<&str> = of.into_iter().chain(named).collect();
        if let Some(first) = named.iter().find(|r| !delivered.iter().any(|held| held == *r)) {
            let Some(shown) = pyjson::repr(first) else {
                return fwd("a reference whose repr Python words");
            };
            return Ok(Some(ladder_value_error(OP, format!(
                "{shown} was not delivered to this run; a dispatched run proposes successors \
                 to material it was delivered"))));
        }
    }
    match args.get("because") {
        Some(Py::Str(because)) if !because.trim_matches(is_py_space).is_empty() => {}
        _ => return Ok(Some(ladder_value_error(OP, BLANK_REASON.into()))),
    }
    let subject = of.unwrap_or(entry);
    if let Some(answer) = held_or_said(rec, OP, subject)? {
        return Ok(Some(answer));
    }
    let Some(material) = rec.entry(subject)? else {
        return Ok(None);
    };
    let Some(kind) = material.def_name.as_deref() else {
        return Ok(None);
    };
    let Some((_, declared)) = definition(rec, kind)? else {
        return Ok(None);
    };
    let adoptable = matches!(declared.get("knowing").and_then(Py::as_str), Some("that" | "how"))
        && declared.get("standing_apt") == Some(&Py::Bool(true));
    if !adoptable {
        return Ok(Some(ladder_value_error(OP, NOT_ADOPTABLE.into())));
    }
    if of.is_none() && stands(rec, entry)? {
        return Ok(Some(ladder_value_error(OP, "this material already stands".into())));
    }
    if of.is_some() && !matches!(args.get("body"), Some(Py::Dict(map)) if !map.is_empty()) {
        return Ok(Some(ladder_value_error(OP, "a revision needs its whole new body".into())));
    }
    if let Some(scope) = args.get("scope")
        && let Some(problem) = scope_refusal(rec, kind, scope)?
    {
        return Ok(Some(ladder_value_error(OP, problem)));
    }
    if let Some(shown) = args.get("presentation").filter(|v| !matches!(v, Py::None))
        && adoption_presentation(shown).is_none()
    {
        return Ok(Some(ladder_value_error(OP, ADOPTION_PRESENTATION.into())));
    }
    match args.get("replaces") {
        None | Some(Py::None) => {}
        Some(Py::List(items)) => {
            if !items.iter().all(|item| item.as_str().is_some()) {
                return Ok(Some(ladder_value_error(OP, REPLACES_SHAPE.into())));
            }
            let mut named: Vec<&str> = Vec::new();
            for reference in items.iter().filter_map(Py::as_str) {
                if !named.contains(&reference) {
                    named.push(reference);
                }
            }
            for reference in &named {
                if let Some(answer) = held_or_said(rec, OP, reference)? {
                    return Ok(Some(answer));
                }
            }
            if of.is_none() && named.contains(&entry) {
                return Ok(Some(ladder_value_error(OP, "material cannot replace itself".into())));
            }
        }
        Some(_) => return Ok(Some(ladder_value_error(OP, REPLACES_SHAPE.into()))),
    }
    Ok(None)
}

/// `ladder_writes.request(of=..., body=...)`, for the same deliberately narrow material form as
/// [`record_material`]. Python records the candidate with the predecessor as its basis, then opens
/// the adoption request; both writes and the key are one transaction here too.
fn revision_adoption(
    rec: &mut Rec<'_, '_>,
    grant: &Grant,
    args: &Py,
    world: &mut World<'_>,
    wrote: Option<Option<String>>,
) -> R<Answer> {
    if args.get("entry").is_some_and(Py::truthy)
        || args.get("supports_with").is_some_and(Py::truthy)
    {
        return fwd("a revision shape or evidence Python diagnoses");
    }
    let Some(predecessor) = args.get("of").and_then(Py::as_str).filter(|s| !s.is_empty()) else {
        return fwd("a revision target Python diagnoses");
    };
    if let Some(answer) =
        adoption_or_revision_diagnosed(rec, grant, args, None, Some(predecessor))?
    {
        return Ok(answer);
    }
    let Some(body @ Py::Dict(_)) = args.get("body") else {
        return fwd("a revision body Python diagnoses");
    };
    let Some(original) = rec.entry(predecessor)? else {
        return fwd("a revision target Python diagnoses");
    };
    let Some(kind) = original.def_name.as_deref() else {
        return fwd("a revision target Python diagnoses");
    };
    let Some((_, declared)) = definition(rec, kind)? else {
        return fwd("a revision target Python diagnoses");
    };
    let adoptable = matches!(declared.get("knowing").and_then(Py::as_str), Some("that" | "how"))
        && declared.get("standing_apt") == Some(&Py::Bool(true));
    if !adoptable {
        return fwd("non-adoptable revision material's exact validation words");
    }
    if grant.scope != "manual-session"
        && !grant.delivered.as_deref().unwrap_or_default().iter().any(|id| id == predecessor)
    {
        return fwd("a revision predecessor not delivered to this run");
    }
    let of_stands = stands(rec, predecessor)?;
    let recorded_args = pyjson::dict([
        ("kind", Py::str(kind)),
        ("body", body.clone()),
        ("basis", Py::List(vec![Py::str(predecessor)])),
    ]);
    let recorded = record_material_as(None, rec, grant, &recorded_args, world)?;
    let candidate = recorded
        .body
        .get("entry")
        .and_then(Py::as_str)
        .ok_or(Stop::Forward("a recorded revision answer without its entry"))?
        .to_owned();
    let replacements = args.get("replaces").cloned().unwrap_or_else(|| {
        Py::List(vec![Py::str(predecessor)])
    });
    let adoption_args = pyjson::dict([
        ("entry", Py::str(&candidate)),
        ("because", args.get("because").cloned().unwrap_or(Py::None)),
        ("scope", args.get("scope").cloned().unwrap_or(Py::None)),
        ("replaces", replacements),
        ("wording", body.clone()),
    ]);
    let mut answer = adoption(rec, grant, &adoption_args, world, &candidate, wrote)?;
    answer.body.set("revision_of", Py::str(predecessor));
    answer.body.set("of_stands", Py::Bool(of_stands));
    answer.body.set("evidence", Py::List(Vec::new()));
    Ok(answer)
}

fn adoption_words(kind: &str, body: &Py, entry: &str, because: &str) -> String {
    let mut text = body
        .get("text")
        .or_else(|| body.get("name"))
        .and_then(Py::as_str)
        .unwrap_or("")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if text.chars().count() > 500 {
        let prefix: String = text.chars().take(500).collect();
        text = prefix.rsplit_once(' ').map_or(prefix.clone(), |(head, _)| head.to_owned());
        text.push('…');
    }
    let mut lines = vec![format!(
        "Adoption requested: this {kind} would stand as governing material if you adopt it, and stays a proposal if you do not."
    )];
    if !text.is_empty() {
        lines.extend([String::new(), text]);
    }
    lines.extend([
        String::new(),
        format!("Why it is put to you: {because}"),
        String::new(),
        format!("Exact reference: {entry}"),
    ]);
    lines.join("\n")
}

fn adoption_home(rec: &mut Rec<'_, '_>, world: &mut World<'_>, actor: &str,
                 written_by: &Option<String>) -> R<String> {
    let mut candidates = Vec::new();
    rec.tx.query(ADOPTION_HOME, &[Param::Text("text:\"explicit ladder adoption requests\"")],
        &mut |row| {
            if let Some(id) = text_col(row, 0)? {
                candidates.push(id);
            }
            Ok(Flow::Continue)
        })?;
    for id in candidates {
        let exact = rec.entry(&id)?.is_some_and(|entry| {
            entry.def_name.as_deref() == Some("conversation")
                && entry.body.get("about").and_then(Py::as_str)
                    == Some("explicit ladder adoption requests")
        });
        if exact && stands(rec, &id)? {
            return Ok(id);
        }
    }
    let Some((version, _)) = definition(rec, "conversation")? else {
        return fwd("a Brain without the Conversation Kind");
    };
    if !is_relation(rec, ESTABLISHES)? {
        return fwd("a Brain whose establishing relation is Python's");
    }
    let id = (world.new_id)("ent");
    rec.tx.append_entry(&EntryRecord {
        id: id.clone(), family: "entry".into(), def_name: Some("conversation".into()),
        def_version: Some(version), body: pyjson::dict([
            ("name", Py::str("Adoption requests")),
            ("about", Py::str("explicit ladder adoption requests")),
        ]), attributed_to: actor.into(), written_by: written_by.clone(),
        recorded_at: world.now, origin: Some("human".into()), link_from: None, link_to: None,
        link_relation: None, link_relation_version: None,
    })?;
    ladder_link(rec, world, &id, &id, ESTABLISHES,
        pyjson::dict([("reason", Py::str("created directly"))]), actor, written_by)?;
    Ok(id)
}

fn adoption(
    rec: &mut Rec<'_, '_>,
    grant: &Grant,
    args: &Py,
    world: &mut World<'_>,
    entry: &str,
    wrote: Option<Option<String>>,
) -> R<Answer> {
    let Some(because) = args.get("because").and_then(Py::as_str) else {
        return fwd("an adoption reason Python diagnoses");
    };
    let because = because.trim_matches(is_py_space);
    if because.is_empty() {
        return fwd("an adoption reason Python diagnoses");
    }
    let Some(material) = rec.entry(entry)? else {
        return fwd("an adoption target Python diagnoses");
    };
    let Some(kind) = material.def_name.as_deref() else {
        return fwd("an adoption target without a Kind");
    };
    let Some((_, declared)) = definition(rec, kind)? else {
        return fwd("an adoption target whose Kind is no longer defined");
    };
    let adoptable = matches!(declared.get("knowing").and_then(Py::as_str), Some("that" | "how"))
        && declared.get("standing_apt") == Some(&Py::Bool(true));
    if !adoptable {
        return fwd("non-adoptable material's exact validation words");
    }
    if stands(rec, entry)? {
        return fwd("material that already stands");
    }
    if let Some(scope) = args.get("scope")
        && scope_refusal(rec, kind, scope)?.is_some()
    {
        return fwd("an adoption scope Python diagnoses");
    }
    let Some((_, proposal_definition)) = definition(rec, "proposes-to-supersede")? else {
        return fwd("a Brain whose proposal vocabulary Python diagnoses");
    };
    if proposal_definition.get("proposes_role").and_then(Py::as_str) != Some("supersedes") {
        return fwd("a Brain whose proposal vocabulary Python diagnoses");
    }
    let proposed = links_from(rec, entry, "proposes-to-supersede")?;
    let replacements = match args.get("replaces") {
        None | Some(Py::None) => {
            // `proposed_predecessors`: the targets of proposal links nothing supersedes.
            let mut inferred: Vec<String> = Vec::new();
            for (link, target) in &proposed {
                let live = matches!(standing(rec, link)?.get("superseded_by"),
                    Some(Py::List(by)) if by.is_empty());
                if !live {
                    continue;
                }
                if target == entry {
                    return fwd("material proposed to replace itself");
                }
                if rec.entry(target)?.is_none() {
                    return fwd("an unheld replacement predecessor");
                }
                if !inferred.iter().any(|seen| seen == target) {
                    inferred.push(target.clone());
                }
            }
            inferred
        }
        Some(Py::List(items)) => {
            let mut named = Vec::new();
            for item in items {
                let Some(reference) = item.as_str() else {
                    return fwd("a replacement set Python diagnoses");
                };
                if reference == entry {
                    return fwd("material proposed to replace itself");
                }
                if rec.entry(reference)?.is_none() {
                    return fwd("an unheld replacement predecessor");
                }
                if !named.iter().any(|seen| seen == reference) {
                    named.push(reference.to_owned());
                }
            }
            named
        }
        Some(_) => return fwd("a replacement set Python diagnoses"),
    };
    if grant.scope != "manual-session" {
        let delivered = grant.delivered.as_deref().unwrap_or_default();
        if replacements
            .iter()
            .any(|reference| !delivered.iter().any(|held| held == reference))
        {
            return fwd("a replacement predecessor not delivered to this run");
        }
    }
    if !is_relation(rec, PROPOSES)? || !is_relation(rec, DECLINES)? {
        return fwd("a Brain whose adoption vocabulary Python diagnoses");
    }
    let mut w = who(grant)?;
    if let Some(wrote) = wrote {
        w.wrote = wrote;
    }
    for predecessor in &replacements {
        if !proposed.iter().any(|(_, target)| target == predecessor) {
            ladder_link(rec, world, entry, predecessor, "proposes-to-supersede",
                pyjson::dict([("reason", Py::str(because))]), &w.actor, &w.wrote)?;
        }
    }
    let conversation = match w.here.clone() {
        Some(conversation) => {
            let Some(destination) = rec.entry(&conversation)? else {
                return fwd("an adoption request Conversation Python diagnoses");
            };
            if destination.def_name.as_deref() != Some("conversation") {
                return fwd("an adoption request Conversation Python diagnoses");
            }
            conversation
        }
        None => adoption_home(rec, world, &w.actor, &w.wrote)?,
    };
    let Some(owner) = owner(rec)? else {
        return fwd("a record with no owner to ask");
    };

    let mut declined = Vec::new();
    for (id, _) in rec.links_to(entry, DECLINES)? {
        if let Some(request) = rec.entry(&id)?
            .and_then(|link| link.body.get("request").and_then(Py::as_str).map(str::to_owned))
        {
            declined.push(request);
        }
    }
    let open = rec.links_to(entry, PROPOSES)?.into_iter()
        .filter(|(id, _)| !declined.iter().any(|closed| closed == id))
        .map(|(id, _)| id)
        .next_back();
    if let Some(request) = open {
        return Ok(Answer { status: 200, body: pyjson::dict([
            ("entry", Py::str(entry)), ("request", Py::str(request)),
            ("already_requested", Py::Bool(true)),
        ]) });
    }

    let note = established_note(rec, world, because, &w.actor, &w.wrote)?;
    let mut proposes = pyjson::dict([
        ("scope", args.get("scope").cloned().unwrap_or(Py::None)),
        ("replaces", Py::List(replacements.iter().map(Py::str).collect())),
        ("wording", args.get("wording").cloned().unwrap_or(Py::None)),
        ("requested_by", Py::str(&w.actor)),
    ]);
    // `**({"presentation": shown} if shown else {})`: kept only where something was given.
    if let Some(shown) = args.get("presentation").filter(|v| !matches!(v, Py::None)) {
        let Some(shown) = adoption_presentation(shown) else {
            return fwd("a presentation Python diagnoses");
        };
        if shown.truthy() {
            proposes.set("presentation", shown);
        }
    }
    let request = ladder_link(rec, world, &note, entry, PROPOSES, proposes, &w.actor, &w.wrote)?;
    let words = adoption_words(kind, &material.body, entry, because);
    let turn = say(rec, world, &conversation, &w.actor, vec![pyjson::dict([
        ("type", Py::str("text")), ("text", Py::str(words)),
    ])], None, &w.wrote, vec![Py::str(&owner)])?;
    let ask = act(rec, world, &w.actor, EXPECTATION, Some(&conversation), Some(&turn), None,
        Py::str(because), w.parent.as_deref(), vec![Py::str(&owner)], pyjson::dict([
            ("adoption_request", Py::str(&request)),
            ("expects", Py::str("decision")),
            ("material", Py::List(vec![Py::str(entry)])),
        ]))?;
    let parent_turn = match w.parent.as_deref() {
        Some(parent) => rec.expectation(Some(parent))?.and_then(|expectation| expectation.turn),
        None => None,
    };
    let requested = act(rec, world, &w.actor, "adoption-requested", Some(&conversation),
        parent_turn.as_deref(),
        Some((&grant.execution, &grant.runtime)), Py::str(because), w.parent.as_deref(),
        vec![Py::str(entry)], pyjson::dict([
            ("request", Py::str(&request)), ("ask", Py::str(&ask)),
            ("persona", Py::opt_str(grant.persona.as_deref())),
            ("requested_by", Py::str(&w.actor)),
        ]))?;
    Ok(Answer { status: 200, body: pyjson::dict([
        ("ok", Py::Bool(true)), ("entry", Py::str(entry)),
        ("request", Py::str(request)), ("ask", Py::str(ask)),
        ("act", Py::str(requested)), ("stands", Py::Bool(false)),
        ("status", Py::str("adoption_requested")),
    ]) })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// As `ladder_writes.adoption_presentation` keeps it, or refuses it with one sentence.
    #[test]
    fn adoption_presentation_as_python_keeps_it() {
        let kept = adoption_presentation(&pyjson::loads(
            r#"{"summary":" Rust-first ","group":"Adopt standing requirements","recommended":{"answer":"Adopt","because":" You called it standing. "}}"#,
        ).unwrap())
        .unwrap();
        assert_eq!(
            kept.dumps(),
            r#"{"summary": "Rust-first", "group": "Adopt standing requirements", "recommended": {"answer": "adopt", "because": "You called it standing."}}"#
        );
        for bad in [
            r#"{"x":1}"#,
            r#"{"summary":""}"#,
            r#"{"recommended":{"answer":"maybe","because":"x"}}"#,
            r#"{"recommended":{"answer":"adopt"}}"#,
            r#"[]"#,
            r#"{"summary":"s","group":7}"#,
        ] {
            assert!(adoption_presentation(&pyjson::loads(bad).unwrap()).is_none(), "{bad}");
        }
        let long = format!(r#"{{"group":"{}"}}"#, "g".repeat(121));
        assert!(adoption_presentation(&pyjson::loads(&long).unwrap()).is_none());
    }
}
