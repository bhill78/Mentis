//! The common, text-bodied `record_material` path on the M2 writer.
//!
//! This owns material whose current Kind declares `knowing: that|how`, whose body is exactly one
//! non-blank `text` field, and whose grounds are plain held references. Contextual outcomes,
//! artifact byte-range citations, `regarding`, and richer Kind fields still forward before any
//! write. The entry, grounds, operational act, and optional `produced` edge share the op-key
//! transaction.

use mentis_record::pyjson::{self, Py};
use mentis_record::write::EntryRecord;

use crate::artifacts::{Grant, R, Rec, fwd};
use crate::contribute::ladder_link;
use crate::leases::{Answer, is_py_space};
use crate::turns::{World, act, definition, who};

const EXTRACTED_FROM: &str = "extracted-from";
const DERIVED_FROM: &str = "derived-from";
const PRODUCED: &str = "produced";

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

/// `ladder_writes.record`, for the deliberately narrow body/grounds shape described above.
pub(crate) fn record_material(
    rec: &mut Rec<'_, '_>,
    grant: &Grant,
    args: &Py,
    world: &mut World<'_>,
) -> R<Answer> {
    if args.get("regarding").is_some_and(Py::truthy)
        || args.get("outcome_of").is_some_and(Py::truthy)
        || args.get("in_context").is_some_and(Py::truthy)
    {
        return fwd("contextual material or `regarding`");
    }
    let Some(Py::Str(kind)) = args.get("kind") else {
        return fwd("a material Kind Python words");
    };
    let Some(body @ Py::Dict(fields)) = args.get("body") else {
        return fwd("a material body Python validates");
    };
    match fields.as_slice() {
        [(name, Py::Str(text))] if name == "text" && !text.trim_matches(is_py_space).is_empty() => {
        }
        _ => return fwd("a material body beyond the common text form"),
    }
    let Some((version, declared)) = definition(rec, kind)? else {
        return fwd("a material Kind the record doesn't define");
    };
    if !matches!(
        declared.get("knowing").and_then(Py::as_str),
        Some("that" | "how")
    ) {
        return fwd("a Kind outside the material ladder");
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
