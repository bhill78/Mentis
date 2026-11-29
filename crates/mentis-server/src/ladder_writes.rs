//! The common material-ladder writes on the M2 writer.
//!
//! This owns material whose current Kind declares `knowing: that|how`, whose body is exactly one
//! non-blank `text` field, and whose grounds are plain held references. Contextual outcomes,
//! artifact byte-range citations, `regarding`, and richer Kind fields still forward before any
//! write. The entry, grounds, operational act, and optional `produced` edge share the op-key
//! transaction.

use mentis_ops::rules;
use mentis_record::Id;
use mentis_record::pyjson::{self, Py};
use mentis_record::write::EntryRecord;
use mentis_record::{Flow, Param};

use crate::artifacts::{Grant, InTxn, R, Rec, Stop, fwd, json_col, text_col};
use crate::contribute::ladder_link;
use crate::leases::{Answer, is_py_space};
use crate::turns::{World, act, definition, who};

const EXTRACTED_FROM: &str = "extracted-from";
const DERIVED_FROM: &str = "derived-from";
const PRODUCED: &str = "produced";
const ESTABLISHES: &str = "establishes";
const DISPUTES: &str = "disputes";
const WITHDRAWS: &str = "withdraws";
const NOT_ADOPTABLE: &str = "this Kind does not declare standing_apt true, so its material stays \
     evidence and is not adoptable; to adopt what it says, record a lesson from it";

const LINK_BY_ID: &str = "SELECT link_from, link_to, link_relation, attributed_to \
     FROM entry WHERE id = ?1";
const CHALLENGE_RESOLUTIONS: &str = "SELECT link_relation, body FROM entry \
     WHERE link_to = ?1 AND link_relation IN ('withdraws', 'supports') ORDER BY seq";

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
        if reference.starts_with("adm-") && reference.contains('@') {
            return fwd("an artifact byte-range basis citation");
        }
        if !out.iter().any(|seen| seen == reference) {
            out.push(reference.to_owned());
        }
    }
    Ok(out)
}

fn is_relation(rec: &mut Rec<'_, '_>, name: &str) -> R<bool> {
    Ok(definition(rec, name)?.is_some_and(|(_, body)| body.get("relation").is_some()))
}

/// `Corpus.stands`, read after the challenge is appended in the same transaction.
fn standing(rec: &mut Rec<'_, '_>, entry: &str) -> R<Py> {
    let id = Id(entry.to_owned());
    let mut scope = InTxn { tx: &mut *rec.tx, n: 0 };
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

/// `create_and_establish(kind="note", origin="human")`, used by ladder objections. A Brain
/// whose establishing substrate relation has another name remains Python's compatibility case.
fn established_note(rec: &mut Rec<'_, '_>, world: &mut World<'_>, text: &str,
                    actor: &str, written_by: &Option<String>) -> R<String> {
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
    let note = (world.new_id)("ent");
    rec.tx.append_entry(&EntryRecord {
        id: note.clone(), family: "entry".into(), def_name: Some("note".into()),
        def_version: Some(note_version), body: pyjson::dict([("text", Py::str(text))]),
        attributed_to: actor.into(), written_by: written_by.clone(), recorded_at: world.now,
        origin: Some("human".into()), link_from: None, link_to: None, link_relation: None,
        link_relation_version: None,
    })?;
    ladder_link(rec, world, &note, &note, ESTABLISHES,
                pyjson::dict([("reason", Py::str("created directly"))]), actor, written_by)?;
    Ok(note)
}

/// `ladder_writes.challenge`: an objection note, the dispute carrying its evidence, and the act.
/// It revokes nothing. `regarding` stays with Python until completion links move together.
pub(crate) fn challenge(rec: &mut Rec<'_, '_>, grant: &Grant, args: &Py,
                        world: &mut World<'_>) -> R<Answer> {
    if args.get("regarding").is_some_and(Py::truthy) {
        return fwd("a challenge with `regarding`");
    }
    let Some(target) = args.get("target").and_then(Py::as_str) else {
        return fwd("a challenge target Python diagnoses");
    };
    if !rec.usable_basis(target)? {
        return fwd("a challenge target Python diagnoses");
    }
    let Some(because) = args.get("because").and_then(Py::as_str) else {
        return fwd("a challenge reason Python diagnoses");
    };
    let because = because.trim_matches(is_py_space);
    if because.is_empty() {
        return fwd("a challenge reason Python diagnoses");
    }
    let evidence = match args.get("evidence") {
        None | Some(Py::None) => Vec::new(),
        Some(Py::List(items)) => {
            let mut out = Vec::new();
            for item in items {
                let Some(reference) = item.as_str() else {
                    return fwd("challenge evidence Python diagnoses");
                };
                if !rec.usable_basis(reference)? {
                    return fwd("challenge evidence Python diagnoses");
                }
                if !out.iter().any(|seen| seen == reference) {
                    out.push(reference.to_owned());
                }
            }
            out
        }
        Some(_) => return fwd("challenge evidence Python diagnoses"),
    };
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
    Ok(Answer { status: 200, body: pyjson::dict([
        ("entry", Py::str(target)), ("disputed", Py::str(&disputed)),
        ("objection", Py::str(&note)), ("act", Py::str(challenged)),
        ("evidence", Py::List(evidence.iter().map(Py::str).collect())),
        ("revokes", Py::str("nothing")), ("standing", standing(rec, target)?),
    ]) })
}

/// `ladder_writes.withdraw`: only the challenger may close their still-open objection. The
/// dispute and withdrawal remain readable; no standing is changed.
pub(crate) fn withdraw(rec: &mut Rec<'_, '_>, grant: &Grant, args: &Py,
                       world: &mut World<'_>) -> R<Answer> {
    let Some(dispute) = args.get("dispute").and_then(Py::as_str).filter(|d| !d.is_empty()) else {
        return fwd("a challenge withdrawal Python diagnoses");
    };
    if !rec.usable_basis(dispute)? {
        return fwd("a challenge withdrawal Python diagnoses");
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
        return fwd("a challenge withdrawal Python diagnoses");
    };
    if odd {
        return fwd("a challenge withdrawal Python diagnoses");
    }
    let w = who(grant)?;
    if challenger != w.actor {
        return fwd("a challenge made by another participant");
    }
    let Some(because) = args.get("because").and_then(Py::as_str) else {
        return fwd("a withdrawal reason Python diagnoses");
    };
    let because = because.trim_matches(is_py_space);
    if because.is_empty() {
        return fwd("a withdrawal reason Python diagnoses");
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
    if args.get("regarding").is_some_and(Py::truthy) {
        return fwd("material with `regarding`");
    }
    let Some(Py::Str(kind)) = args.get("kind") else {
        return fwd("a material Kind Python words");
    };
    let Some(body @ Py::Dict(fields)) = args.get("body") else {
        return fwd("a material body Python validates");
    };
    let Some((version, declared)) = definition(rec, kind)? else {
        return fwd("a material Kind the record doesn't define");
    };
    if !matches!(
        declared.get("knowing").and_then(Py::as_str),
        Some("that" | "how")
    ) {
        return fwd("a Kind outside the material ladder");
    }
    let contextual = matches!(declared.get("fields"), Some(Py::List(names))
        if names.iter().any(|field| field.as_str() == Some("result"))
            && names.iter().any(|field| field.as_str() == Some("attempted")));
    let mut context = Vec::new();
    if contextual {
        let valid_body = fields.len() == 3
            && matches!(body.get("text"), Some(Py::Str(text))
                if !text.trim_matches(is_py_space).is_empty())
            && matches!(body.get("result"), Some(Py::Str(result))
                if !result.trim_matches(is_py_space).is_empty())
            && matches!(body.get("attempted"), Some(Py::Bool(_)));
        let (Some(outcome_of), Some(in_context)) = (
            args.get("outcome_of").and_then(Py::as_str).filter(|r| !r.is_empty()),
            args.get("in_context").and_then(Py::as_str).filter(|r| !r.is_empty()),
        ) else {
            return fwd("a contextual outcome Python diagnoses");
        };
        if !valid_body || !rec.usable_basis(outcome_of)? || !rec.usable_basis(in_context)? {
            return fwd("a contextual outcome Python diagnoses");
        }
        let Some(place) = rec.entry(in_context)? else {
            return fwd("a contextual outcome Python diagnoses");
        };
        if !matches!(place.def_name.as_deref(), Some("contribution" | "conversation")) {
            return fwd("a contextual outcome Python diagnoses");
        }
        context.push(("outcome-of", outcome_of.to_owned()));
        context.push(("in-context", in_context.to_owned()));
    } else {
        match fields.as_slice() {
            [(name, Py::Str(text))]
                if name == "text" && !text.trim_matches(is_py_space).is_empty() => {}
            _ => return fwd("a material body beyond the common text form"),
        }
        if args.get("outcome_of").is_some_and(Py::truthy)
                || args.get("in_context").is_some_and(Py::truthy) {
            return fwd("context links on non-contextual material");
        }
    }
    let text_declared = matches!(declared.get("fields"), Some(Py::List(fields))
        if fields.iter().any(|field| field.as_str() == Some("text")));
    let text_has_special_input = declared
        .get("form")
        .and_then(|form| form.get("text"))
        .and_then(|field| field.get("input"))
        .and_then(Py::as_str)
        .is_some_and(|input| {
            matches!(
                input,
                "capabilities" | "participant" | "persona" | "list" | "activities"
            )
        });
    if !text_declared || text_has_special_input {
        return fwd("a material Kind whose fields need Python validation");
    }
    let basis = plain_basis(args.get("basis"))?;
    if declared.get("requires_basis") == Some(&Py::Bool(true)) && basis.is_empty() {
        return fwd("a required-basis refusal Python words");
    }
    for reference in &basis {
        if !rec.usable_basis(reference)? {
            return fwd("a basis reference Python refuses");
        }
    }
    for relation in [EXTRACTED_FROM, DERIVED_FROM] {
        if !is_relation(rec, relation)? {
            return fwd("a Brain whose ladder vocabulary Python diagnoses");
        }
    }
    for (relation, _) in &context {
        if !is_relation(rec, relation)? {
            return fwd("a Brain whose ladder vocabulary Python diagnoses");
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
    for reference in basis {
        let target = rec.entry(&reference)?;
        let extracted = reference.starts_with("adm-")
            || target.as_ref().and_then(|held| held.def_name.as_deref()) == Some("contribution");
        links.push(ladder_link(
            rec,
            world,
            &entry,
            &reference,
            if extracted {
                EXTRACTED_FROM
            } else {
                DERIVED_FROM
            },
            pyjson::dict([("cite", Py::None)]),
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
    Ok(Answer {
        status: 200,
        body: answer,
    })
}

/// The compatibility alias's complete non-adoptable form. Adoptable material would have to open
/// its owner request in this same transaction, so it forwards before recording until adoption is
/// native too.
pub(crate) fn propose_material(
    rec: &mut Rec<'_, '_>,
    grant: &Grant,
    args: &Py,
    world: &mut World<'_>,
) -> R<Answer> {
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
    if adoptable {
        return fwd("adoptable `propose_material` until request_adoption moves");
    }
    let mut answer = record_material(rec, grant, args, world)?;
    answer.body.set("request", Py::None);
    answer.body.set(
        "request_why_not",
        Py::str(format!("recorded as evidence; {NOT_ADOPTABLE}")),
    );
    Ok(answer)
}
