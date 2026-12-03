//! Owner-authenticated generic entry authoring.
//!
//! This module is the native transaction behind `POST /api/entries`. The HTTP owner door is kept
//! in front of it. Establishment is deliberately supplied by the governance-owned helper rather
//! than reimplemented here; until that helper lands, only the independent explicit-proposal shape
//! is admitted by [`asked`].

use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};

use mentis_ops::window::Window;
use mentis_record::pyjson::{Py, dict};
use mentis_record::write::{EntryRecord, Txn, WriteError, Writer};
use mentis_record::{Flow, Param};

use crate::artifacts::{R, Rec, Stop, fwd};
use crate::contribute::ladder_link_at;
pub use crate::governance_writes::Decision;
use crate::leases::is_py_space;

pub const FAMILY: &str = "entry_writes";
pub const UNATTRIBUTED: &str = "unattributed-local-request";

#[derive(Clone, Debug)]
pub struct Create {
    kind: String,
    body: Py,
    attributed_to: Py,
    basis: Option<Py>,
    links: Option<Py>,
    report: Option<Py>,
}

#[derive(Clone, Debug)]
pub enum Asked {
    Create(Create),
    Edit {
        entry: String,
        attributed_to: Py,
        text: Option<Py>,
        because: Option<Py>,
    },
    Delete {
        entry: String,
        attributed_to: Py,
        because: Option<Py>,
    },
    DeriveFrom {
        entry: String,
        attributed_to: Py,
        from: Option<Py>,
        because: Option<Py>,
    },
    DrawOn {
        entry: String,
        attributed_to: Py,
        draws_on: Option<Py>,
        role: Option<Py>,
        label: Option<Py>,
        because: Option<Py>,
    },
    Support {
        entry: String,
        attributed_to: Py,
        supports: Option<Py>,
        because: Option<Py>,
    },
}

/// Parse only the independent proposal form for now. Leaving `establish` out can establish
/// evidence Kinds, and `true` always establishes, so both wait for npgov's shared transaction
/// helper. Extra top-level fields belong to the full route and are not silently ignored here.
pub fn asked(path: &str, body: &Py) -> Option<Asked> {
    let Py::Dict(_) = body else {
        return None;
    };
    if let Some(entry) = path
        .strip_prefix("/api/entries/")
        .and_then(|rest| rest.strip_suffix("/edit"))
        .filter(|entry| !entry.is_empty() && !entry.contains('/'))
    {
        return Some(Asked::Edit {
            entry: entry.to_owned(),
            attributed_to: body.get("attributed_to").cloned().unwrap_or(Py::None),
            text: body.get("text").cloned(),
            because: body.get("because").cloned(),
        });
    }
    if let Some(entry) = path
        .strip_prefix("/api/entries/")
        .and_then(|rest| rest.strip_suffix("/delete"))
        .filter(|entry| !entry.is_empty() && !entry.contains('/'))
    {
        return Some(Asked::Delete {
            entry: entry.to_owned(),
            attributed_to: body.get("attributed_to").cloned().unwrap_or(Py::None),
            because: body.get("because").cloned(),
        });
    }
    if let Some(entry) = path
        .strip_prefix("/api/entries/")
        .and_then(|rest| rest.strip_suffix("/derive-from"))
        .filter(|entry| !entry.is_empty() && !entry.contains('/'))
    {
        return Some(Asked::DeriveFrom {
            entry: entry.to_owned(),
            attributed_to: body.get("attributed_to").cloned().unwrap_or(Py::None),
            from: body.get("from").cloned(),
            because: body.get("because").cloned(),
        });
    }
    if let Some(entry) = path
        .strip_prefix("/api/entries/")
        .and_then(|rest| rest.strip_suffix("/draw-on"))
        .filter(|entry| !entry.is_empty() && !entry.contains('/'))
    {
        return Some(Asked::DrawOn {
            entry: entry.to_owned(),
            attributed_to: body.get("attributed_to").cloned().unwrap_or(Py::None),
            draws_on: body.get("draws_on").cloned(),
            role: body.get("role").cloned(),
            label: body.get("label").cloned(),
            because: body.get("because").cloned(),
        });
    }
    if let Some(entry) = path
        .strip_prefix("/api/entries/")
        .and_then(|rest| rest.strip_suffix("/support"))
        .filter(|entry| !entry.is_empty() && !entry.contains('/'))
    {
        return Some(Asked::Support {
            entry: entry.to_owned(),
            attributed_to: body.get("attributed_to").cloned().unwrap_or(Py::None),
            supports: body.get("supports").cloned(),
            because: body.get("because").cloned(),
        });
    }
    if path != "/api/entries" {
        return None;
    }
    // The independent checkpoint is an explicitly non-standing write. Omission may establish
    // evidence Kinds, and `true` always establishes, so both wait for npgov's shared helper.
    if body.get("establish") != Some(&Py::Bool(false)) {
        return None;
    }
    Some(Asked::Create(Create {
        kind: body.get("kind").and_then(Py::as_str)?.to_owned(),
        body: body.get("body")?.clone(),
        attributed_to: body.get("attributed_to").cloned().unwrap_or(Py::None),
        basis: body.get("basis").cloned(),
        links: body.get("links").cloned(),
        report: body.get("report").cloned(),
    }))
}

#[derive(Clone, Debug)]
struct Link {
    relation: String,
    to: String,
    body: Py,
}

fn entry_links(rec: &mut Rec<'_, '_>, said: Option<&Py>) -> R<Result<Vec<Link>, Py>> {
    let items = match said {
        None | Some(Py::None) => return Ok(Ok(Vec::new())),
        Some(Py::List(items)) => items,
        Some(given) => {
            return Ok(Err(dict([
                ("error", Py::str("`links` is a list of {relation, to}")),
                ("given", given.clone()),
            ])));
        }
    };
    let mut links: Vec<Link> = Vec::new();
    for item in items {
        let relation = item.get("relation").and_then(Py::as_str);
        let to = item.get("to").and_then(Py::as_str);
        if !matches!(relation, Some("in-context" | "outcome-of" | "draws-on")) {
            return Ok(Err(dict([
                (
                    "error",
                    Py::str(
                        "this door writes only links that need nothing but two held ends; every other relation has a door of its own",
                    ),
                ),
                ("relation", Py::opt_str(relation)),
                (
                    "writes",
                    Py::List(
                        ["in-context", "outcome-of", "draws-on"]
                            .into_iter()
                            .map(Py::str)
                            .collect(),
                    ),
                ),
            ])));
        }
        let Some(to) = to.map(|value| value.trim_matches(is_py_space)) else {
            return Ok(Err(dict([
                (
                    "error",
                    Py::str("the record holds no such entry, so nothing can be linked to it"),
                ),
                ("relation", Py::opt_str(relation)),
                ("to", item.get("to").cloned().unwrap_or(Py::None)),
            ])));
        };
        if to.is_empty() || rec.entry(to)?.is_none() {
            return Ok(Err(dict([
                (
                    "error",
                    Py::str("the record holds no such entry, so nothing can be linked to it"),
                ),
                ("relation", Py::opt_str(relation)),
                ("to", item.get("to").cloned().unwrap_or(Py::None)),
            ])));
        }
        if let Some(mut refusal) = crate::versions::inert_refusal(rec, &[Some(to)])? {
            refusal.set("relation", Py::str(relation.unwrap_or_default()));
            return Ok(Err(refusal));
        }
        let relation = relation.unwrap_or_default();
        let link_body = if relation == "draws-on" {
            let role = item.get("role").and_then(Py::as_str);
            if !matches!(role, Some("example" | "reference" | "check")) {
                return Ok(Err(dict([
                    (
                        "error",
                        Py::str("a `draws-on` link says what its target is for, in `role`"),
                    ),
                    ("role", item.get("role").cloned().unwrap_or(Py::None)),
                    (
                        "roles",
                        Py::List(
                            ["example", "reference", "check"]
                                .into_iter()
                                .map(Py::str)
                                .collect(),
                        ),
                    ),
                    ("relation", Py::str(relation)),
                    ("to", Py::str(to)),
                ])));
            }
            let label = item.get("label");
            if label.is_some_and(|label| {
                !matches!(label, Py::None | Py::Str(_))
                    || label
                        .as_str()
                        .is_some_and(|label| label.chars().count() > 200)
            }) {
                return Ok(Err(dict([
                    (
                        "error",
                        Py::str("a `draws-on` label is a short name, at most 200 characters"),
                    ),
                    ("label", label.cloned().unwrap_or(Py::None)),
                    ("relation", Py::str(relation)),
                    ("to", Py::str(to)),
                ])));
            }
            dict([
                ("role", Py::str(role.unwrap_or_default())),
                (
                    "label",
                    Py::str(
                        label
                            .and_then(Py::as_str)
                            .unwrap_or("")
                            .trim_matches(is_py_space),
                    ),
                ),
            ])
        } else {
            dict([])
        };
        if !links
            .iter()
            .any(|seen| seen.relation == relation && seen.to == to)
        {
            links.push(Link {
                relation: relation.to_owned(),
                to: to.to_owned(),
                body: link_body,
            });
        }
    }
    Ok(Ok(links))
}

fn basis_refs(
    rec: &mut Rec<'_, '_>,
    window: &Window,
    kind: &str,
    declared: &Py,
    said: Option<&Py>,
) -> R<Result<Vec<crate::ladder_writes::CheckedBasis>, String>> {
    let items: &[Py] = match said {
        None | Some(Py::None) => &[],
        Some(Py::List(items)) => items.as_slice(),
        Some(_) => return Ok(Err("basis must be a list of references".to_owned())),
    };
    let mut refs = Vec::new();
    for item in items {
        let Some(reference) = item.as_str() else {
            return Ok(Err("basis must be a list of references".to_owned()));
        };
        if refs
            .iter()
            .any(|seen: &crate::ladder_writes::CheckedBasis| {
                seen.cite.as_deref().unwrap_or(&seen.base) == reference
            })
        {
            continue;
        }
        match crate::ladder_writes::check_basis_reference(rec, window, reference)? {
            Ok(checked) => refs.push(checked),
            Err(refusal) => return Ok(Err(refusal.into_words()?)),
        }
    }
    if declared.get("requires_basis") == Some(&Py::Bool(true)) && refs.is_empty() {
        let shown = crate::artifacts::py_repr(&Py::str(kind))?;
        return Ok(Err(format!(
            "{shown} declares requires_basis: recording one needs at least one basis reference -- what it was concluded or drawn from (an outcome, a Turn, an entry or an artifact cite) -- given as `basis`, a list of held references"
        )));
    }
    Ok(Ok(refs))
}

fn contextual_refusal(
    rec: &mut Rec<'_, '_>,
    declared: &Py,
    body: &Py,
    links: &[Link],
) -> R<Option<String>> {
    let fields = match declared.get("fields") {
        Some(Py::List(fields)) => fields,
        _ => return Ok(None),
    };
    let contextual = ["result", "attempted"].into_iter().all(|name| {
        fields
            .iter()
            .any(|field| field.as_str().is_some_and(|field| field == name))
    });
    if !contextual {
        return Ok(None);
    }
    let outcome = links.iter().find(|link| link.relation == "outcome-of");
    let context = links.iter().find(|link| link.relation == "in-context");
    if outcome.is_none() || context.is_none() {
        return Ok(Some("an outcome needs both outcome_of and in_context: what was tried (an `outcome-of` link to a held entry) and where (an `in-context` link to a held Turn or Conversation)".to_owned()));
    }
    if !body.get("result").is_some_and(Py::truthy)
        || !matches!(body.get("attempted"), Some(Py::Bool(_)))
    {
        return Ok(Some(
            "an outcome needs result and a boolean attempted".to_owned(),
        ));
    }
    let in_context = context.map(|link| link.to.as_str()).unwrap_or_default();
    let context_kind = rec
        .entry(in_context)?
        .and_then(|entry| entry.def_name)
        .unwrap_or_default();
    if !matches!(context_kind.as_str(), "contribution" | "conversation") {
        return Ok(Some(
            "in_context must name a held Turn or Conversation".to_owned(),
        ));
    }
    Ok(None)
}

fn attributed(rec: &mut Rec<'_, '_>, given: &Py) -> R<Result<String, Py>> {
    let Some(raw) = given.as_str() else {
        return Ok(Err(dict([
            (
                "error",
                Py::str(
                    "this writes to the record, so it needs to say who it is by. Name the Participant in `attributed_to`: there is no honest default for who did something.",
                ),
            ),
            ("field", Py::str("attributed_to")),
            ("given", given.clone()),
        ])));
    };
    let who = raw.trim_matches(is_py_space);
    if who.is_empty() {
        return Ok(Err(dict([
            (
                "error",
                Py::str(
                    "this writes to the record, so it needs to say who it is by. Name the Participant in `attributed_to`: there is no honest default for who did something.",
                ),
            ),
            ("field", Py::str("attributed_to")),
            ("given", Py::str(raw)),
        ])));
    }
    if rec.entry(who)?.is_none() {
        return Ok(Err(dict([
            (
                "error",
                Py::str(
                    "the record holds nothing by that id, so it cannot say who this act is by. An attribution it cannot resolve is traceable to nobody.",
                ),
            ),
            ("field", Py::str("attributed_to")),
            ("given", Py::str(who)),
        ])));
    }
    Ok(Ok(who.to_owned()))
}

fn job(
    tx: &mut Txn<'_>,
    root: &std::path::Path,
    asked: &Create,
    window: &Window,
    now: f64,
    new_id: &mut dyn FnMut(&str) -> String,
) -> R<Result<Decision, Decision>> {
    let rec = &mut Rec::new(tx, root);
    let kind = asked.kind.trim_matches(is_py_space);
    let Py::Dict(_) = &asked.body else {
        return Ok(Err(Decision::Answered(dict([(
            "error",
            Py::str("an entry needs a kind and a body"),
        )]))));
    };
    if kind.is_empty() {
        return Ok(Err(Decision::Answered(dict([(
            "error",
            Py::str("an entry needs a kind and a body"),
        )]))));
    }
    if let Some(refusal) = crate::versions::generic_write_refusal(kind) {
        return Ok(Err(Decision::Answered(refusal)));
    }
    let Some(checked) = crate::ladder_writes::validate_kind_body(rec, kind, &asked.body)? else {
        return Ok(Err(Decision::Answered(dict([
            ("error", Py::str(format!("no Kind is defined as {kind:?}"))),
            ("hint", Py::str("ask /api/kinds what this record declares")),
        ]))));
    };
    let (version, declared) = match checked {
        Ok(checked) => checked,
        Err(error) => {
            return Ok(Err(Decision::Answered(dict([
                ("error", Py::Str(error)),
                ("kind", Py::str(kind)),
            ]))));
        }
    };
    let links = match entry_links(rec, asked.links.as_ref())? {
        Ok(links) => links,
        Err(refusal) => return Ok(Err(Decision::Answered(refusal))),
    };
    if links.iter().any(|link| link.relation == "draws-on")
        && declared.get("knowing").and_then(Py::as_str) != Some("how")
    {
        return Ok(Err(Decision::Answered(dict([
            (
                "error",
                Py::str(
                    "only material whose Kind directs how work is done draws on examples, references or checks",
                ),
            ),
            ("kind", Py::str(kind)),
            ("relation", Py::str("draws-on")),
        ]))));
    }
    if let Some(error) = contextual_refusal(rec, &declared, &asked.body, &links)? {
        return Ok(Err(Decision::Answered(dict([
            ("error", Py::Str(error)),
            ("kind", Py::str(kind)),
        ]))));
    }
    let basis = match basis_refs(rec, window, kind, &declared, asked.basis.as_ref())? {
        Ok(refs) => refs,
        Err(error) => {
            return Ok(Err(Decision::Answered(dict([
                ("error", Py::Str(error)),
                ("kind", Py::str(kind)),
            ]))));
        }
    };
    if asked.report.is_some() && asked.report != Some(Py::None) {
        return fwd("an entry report until its owner act helper is shared");
    }
    let by = match attributed(rec, &asked.attributed_to)? {
        Ok(by) => by,
        Err(refusal) => return Ok(Err(Decision::Answered(refusal))),
    };
    let entry = new_id("ent");
    rec.tx.append_entry(&EntryRecord {
        id: entry.clone(),
        family: "entry".into(),
        def_name: Some(kind.to_owned()),
        def_version: Some(version),
        body: asked.body.clone(),
        attributed_to: by.clone(),
        written_by: Some(UNATTRIBUTED.into()),
        recorded_at: now,
        origin: None,
        link_from: None,
        link_to: None,
        link_relation: None,
        link_relation_version: None,
    })?;
    let written_by = Some(UNATTRIBUTED.to_owned());
    let mut written_links = Vec::new();
    for link in links {
        let id = ladder_link_at(
            rec,
            now,
            new_id,
            &entry,
            &link.to,
            &link.relation,
            link.body,
            &by,
            &written_by,
        )?;
        written_links.push(dict([
            ("relation", Py::Str(link.relation)),
            ("to", Py::Str(link.to)),
            ("link", Py::Str(id)),
        ]));
    }
    let mut based = Vec::new();
    for ground in basis {
        let relation = if ground.extracted {
            "extracted-from"
        } else {
            "derived-from"
        };
        let id = ladder_link_at(
            rec,
            now,
            new_id,
            &entry,
            &ground.base,
            relation,
            dict([("cite", ground.cite.map_or(Py::None, Py::Str))]),
            &by,
            &written_by,
        )?;
        based.push(Py::Str(id));
    }
    rec.forget();
    let standing = crate::versions::standing_py(rec, &entry)?;
    let mut answer = dict([
        ("entry", Py::Str(entry)),
        ("kind", Py::str(kind)),
        ("standing", standing),
        ("written_by", Py::str(UNATTRIBUTED)),
    ]);
    if !written_links.is_empty() {
        answer.set("links", Py::List(written_links));
    }
    if !based.is_empty() {
        answer.set("basis", Py::List(based));
    }
    Ok(Ok(Decision::Answered(answer)))
}

fn delete_job(
    tx: &mut Txn<'_>,
    root: &std::path::Path,
    entry: &str,
    attributed_to: &Py,
    because: Option<&Py>,
    now: f64,
    new_id: &mut dyn FnMut(&str) -> String,
) -> R<Result<Decision, Decision>> {
    let rec = &mut Rec::new(tx, root);
    if crate::versions::entry_row(rec, entry)?.is_none() {
        return Ok(Err(Decision::Answered(dict([
            ("error", Py::str("the record holds no such entry")),
            ("entry", Py::str(entry)),
        ]))));
    }
    let by = match attributed(rec, attributed_to)? {
        Ok(by) => by,
        Err(refusal) => return Ok(Err(Decision::Answered(refusal))),
    };
    let because = because
        .and_then(Py::as_str)
        .map(|said| said.trim_matches(is_py_space))
        .filter(|said| !said.is_empty());
    let mut world = crate::agent_post::World {
        root,
        now,
        new_id,
        offers: None,
    };
    match crate::versions::delete(rec, &mut world, entry, &by, because)? {
        Ok(answer) => Ok(Ok(Decision::Answered(answer))),
        Err(refusal) => Ok(Err(Decision::Answered(refusal))),
    }
}

const BASIS_REACH: &str = "WITH RECURSIVE reach(id) AS (\
    VALUES (?1) UNION SELECT e.link_to FROM entry e JOIN reach r ON e.link_from = r.id \
    WHERE e.link_relation IN ('derived-from','extracted-from')) \
    SELECT 1 FROM reach WHERE id = ?2 LIMIT 1";

pub const STATEMENTS: [&str; 1] = [BASIS_REACH];

fn closes_basis_cycle(rec: &mut Rec<'_, '_>, source: &str, target: &str) -> R<bool> {
    let mut closes = false;
    rec.tx.query(
        BASIS_REACH,
        &[Param::Text(target), Param::Text(source)],
        &mut |_| {
            closes = true;
            Ok(Flow::Stop)
        },
    )?;
    Ok(closes)
}

fn derive_job(
    tx: &mut Txn<'_>,
    root: &std::path::Path,
    entry: &str,
    attributed_to: &Py,
    from: Option<&Py>,
    because: Option<&Py>,
    now: f64,
    new_id: &mut dyn FnMut(&str) -> String,
) -> R<Result<Decision, Decision>> {
    let rec = &mut Rec::new(tx, root);
    if crate::versions::entry_row(rec, entry)?.is_none() {
        return Ok(Err(Decision::Answered(dict([
            ("error", Py::str("the record holds no such entry")),
            ("entry", Py::str(entry)),
        ]))));
    }
    let by = match attributed(rec, attributed_to)? {
        Ok(by) => by,
        Err(refusal) => return Ok(Err(Decision::Answered(refusal))),
    };
    let source_values: Vec<&Py> = match from {
        Some(source @ Py::Str(_)) => vec![source],
        Some(Py::List(items)) => items.iter().collect(),
        _ => Vec::new(),
    };
    let inert_sources = source_values
        .iter()
        .filter_map(|source| source.as_str())
        .map(Some)
        .collect::<Vec<_>>();
    let mut inert = Vec::with_capacity(inert_sources.len() + 1);
    inert.push(Some(entry));
    inert.extend(inert_sources);
    if let Some(mut refusal) = crate::versions::inert_refusal(rec, &inert)? {
        refusal.set("act", Py::str("derive-from"));
        return Ok(Err(Decision::Answered(refusal)));
    }
    let because_given = because.cloned().unwrap_or(Py::None);
    let Some(reason) = because
        .and_then(Py::as_str)
        .map(|s| s.trim_matches(is_py_space))
        .filter(|s| !s.is_empty())
    else {
        return Ok(Err(Decision::Answered(dict([
            (
                "error",
                Py::str(
                    "derive-from changes what this brain durably knows, so it records why. A change to what this brain durably knows, with no recorded reason, is a change nobody can weigh or overturn later. Say it in `because`.",
                ),
            ),
            ("field", Py::str("because")),
            ("given", because_given),
            ("act", Py::str("derive-from")),
        ]))));
    };
    if source_values.is_empty() || source_values.iter().any(|source| source.as_str().is_none()) {
        return Ok(Err(Decision::Answered(dict([
            (
                "error",
                Py::str(
                    "a derivation names what it was derived from: an entry id, or a list of them, in `from`",
                ),
            ),
            ("entry", Py::str(entry)),
            ("needs", Py::str("from")),
        ]))));
    }
    let mut sources = Vec::<String>::new();
    for source in source_values.into_iter().filter_map(Py::as_str) {
        if !sources.iter().any(|seen| seen == source) {
            sources.push(source.to_owned());
        }
    }
    for source in &sources {
        if crate::versions::entry_row(rec, source)?.is_none() {
            return Ok(Err(Decision::Answered(dict([
                (
                    "error",
                    Py::str("the record holds no such entry, so nothing can be derived from it"),
                ),
                ("entry", Py::str(entry)),
                ("from", Py::str(source)),
            ]))));
        }
    }
    if sources.iter().any(|source| source == entry) {
        return Ok(Err(Decision::Answered(dict([
            ("error", Py::str("nothing is derived from itself")),
            ("entry", Py::str(entry)),
            ("from", Py::str(entry)),
        ]))));
    }
    for source in &sources {
        if closes_basis_cycle(rec, entry, source)? {
            return Ok(Err(Decision::Answered(dict([
                (
                    "error",
                    Py::str("this basis would close a derived-from/extracted-from cycle"),
                ),
                ("entry", Py::str(entry)),
            ]))));
        }
    }
    let written_by = Some(UNATTRIBUTED.to_owned());
    let mut links = Vec::new();
    let mut about = vec![Py::str(entry)];
    for source in &sources {
        let link = ladder_link_at(
            rec,
            now,
            new_id,
            entry,
            source,
            "derived-from",
            dict([("reason", Py::str(reason))]),
            &by,
            &written_by,
        )?;
        links.push((source.clone(), Py::Str(link)));
        about.push(Py::str(source));
    }
    let mut world = crate::agent_post::World {
        root,
        now,
        new_id,
        offers: None,
    };
    let act = crate::versions::append_act(
        rec,
        &mut world,
        &by,
        "material-derived",
        None,
        None,
        Some(reason),
        None,
        about,
        Some(dict([
            ("derived", Py::str(entry)),
            ("from", Py::List(sources.iter().map(Py::str).collect())),
            ("links", Py::Dict(links.clone())),
        ])),
    )?;
    rec.forget();
    Ok(Ok(Decision::Answered(dict([
        ("entry", Py::str(entry)),
        ("from", Py::List(sources.iter().map(Py::str).collect())),
        ("links", Py::Dict(links)),
        ("act", Py::Str(act)),
        ("standing", crate::versions::standing_py(rec, entry)?),
        (
            "changes",
            Py::str(
                "nothing about standing. What stood before stands now; what was a candidate is still a candidate, and now says what it was concluded from.",
            ),
        ),
    ]))))
}

#[allow(clippy::too_many_arguments)]
fn draw_on_job(
    tx: &mut Txn<'_>, root: &std::path::Path, entry: &str,
    attributed_to: &Py, draws_on: Option<&Py>, role: Option<&Py>,
    label: Option<&Py>, because: Option<&Py>, now: f64,
    new_id: &mut dyn FnMut(&str) -> String,
) -> R<Result<Decision, Decision>> {
    let rec = &mut Rec::new(tx, root);
    let Some(source) = crate::versions::entry_row(rec, entry)? else {
        return Ok(Err(Decision::Answered(dict([
            ("error", Py::str("the record holds no such entry")),
            ("entry", Py::str(entry)),
        ]))));
    };
    let by = match attributed(rec, attributed_to)? {
        Ok(by) => by,
        Err(refusal) => return Ok(Err(Decision::Answered(refusal))),
    };
    let target = draws_on.and_then(Py::as_str)
        .map(|value| value.trim_matches(is_py_space));
    let inert_target = target.filter(|value| !value.is_empty());
    if let Some(mut refusal) = crate::versions::inert_refusal(rec, &[Some(entry), inert_target])? {
        refusal.set("act", Py::str("draw-on"));
        return Ok(Err(Decision::Answered(refusal)));
    }
    let because_given = because.cloned().unwrap_or(Py::None);
    let Some(reason) = because.and_then(Py::as_str)
        .map(|said| said.trim_matches(is_py_space)).filter(|said| !said.is_empty())
    else {
        return Ok(Err(Decision::Answered(dict([
            ("error", Py::str("draw-on changes what this brain durably knows, so it records why. A change to what this brain durably knows, with no recorded reason, is a change nobody can weigh or overturn later. Say it in `because`.")),
            ("field", Py::str("because")), ("given", because_given),
            ("act", Py::str("draw-on")),
        ]))));
    };
    let Some(target) = inert_target else {
        return Ok(Err(Decision::Answered(dict([
            ("error", Py::str("a `draw-on` names what it draws on, in `draws_on`")),
            ("entry", Py::str(entry)), ("needs", Py::str("draws_on")),
        ]))));
    };
    if crate::versions::entry_row(rec, target)?.is_none() {
        return Ok(Err(Decision::Answered(dict([
            ("error", Py::str("the record holds no such entry or artifact, so nothing can be drawn on")),
            ("entry", Py::str(entry)), ("draws_on", Py::str(target)),
        ]))));
    }
    if target == entry {
        return Ok(Err(Decision::Answered(dict([
            ("error", Py::str("nothing draws on itself")),
            ("entry", Py::str(entry)), ("draws_on", Py::str(entry)),
        ]))));
    }
    let role_given = role.cloned().unwrap_or(Py::None);
    let Some(role) = role.and_then(Py::as_str)
        .filter(|role| matches!(*role, "example" | "reference" | "check"))
    else {
        return Ok(Err(Decision::Answered(dict([
            ("error", Py::str("a `draws-on` link says what its target is for, in `role`")),
            ("role", role_given),
            ("roles", Py::List(["example", "reference", "check"].into_iter().map(Py::str).collect())),
            ("entry", Py::str(entry)),
        ]))));
    };
    if label.is_some_and(|value| !matches!(value, Py::None | Py::Str(_))
        || value.as_str().is_some_and(|text| text.chars().count() > 200))
    {
        return Ok(Err(Decision::Answered(dict([
            ("error", Py::str("a `draws-on` label is a short name, at most 200 characters")),
            ("label", label.cloned().unwrap_or(Py::None)), ("entry", Py::str(entry)),
        ]))));
    }
    let kind = source.def_name.as_deref();
    let knowing = match kind {
        Some(kind) => crate::turns::definition(rec, kind)?
            .and_then(|(_, declared)| declared.get("knowing").and_then(Py::as_str).map(str::to_owned)),
        None => None,
    };
    if knowing.as_deref() != Some("how") {
        return Ok(Err(Decision::Answered(dict([
            ("error", Py::str("only material whose Kind directs how work is done draws on examples, references or checks")),
            ("kind", Py::opt_str(kind)), ("relation", Py::str("draws-on")),
            ("entry", Py::str(entry)),
        ]))));
    }
    let label = label.and_then(Py::as_str).unwrap_or("").trim_matches(is_py_space);
    let written_by = Some(UNATTRIBUTED.to_owned());
    let link = ladder_link_at(rec, now, new_id, entry, target, "draws-on", dict([
        ("role", Py::str(role)), ("label", Py::str(label)), ("reason", Py::str(reason)),
    ]), &by, &written_by)?;
    let mut world = crate::agent_post::World { root, now, new_id, offers: None };
    let act = crate::versions::append_act(rec, &mut world, &by, "material-drawn-on",
        None, None, Some(reason), None, vec![Py::str(entry), Py::str(target)], Some(dict([
            ("entry", Py::str(entry)), ("draws_on", Py::str(target)),
            ("role", Py::str(role)), ("label", Py::str(label)), ("link", Py::str(&link)),
        ])))?;
    rec.forget();
    Ok(Ok(Decision::Answered(dict([
        ("entry", Py::str(entry)), ("draws_on", Py::str(target)),
        ("link", Py::Str(link)), ("act", Py::Str(act)), ("role", Py::str(role)),
        ("label", Py::str(label)), ("standing", crate::versions::standing_py(rec, entry)?),
        ("changes", Py::str("nothing about standing. The target is listed by reference where this material is delivered, and read only on demand.")),
    ]))))
}

fn support_job(
    tx: &mut Txn<'_>, root: &std::path::Path, entry: &str,
    attributed_to: &Py, supports: Option<&Py>, because: Option<&Py>, now: f64,
    new_id: &mut dyn FnMut(&str) -> String,
) -> R<Result<Decision, Decision>> {
    let rec = &mut Rec::new(tx, root);
    if crate::versions::entry_row(rec, entry)?.is_none() {
        return Ok(Err(Decision::Answered(dict([
            ("error", Py::str("the record holds no such entry")),
            ("entry", Py::str(entry)),
        ]))));
    }
    let by = match attributed(rec, attributed_to)? {
        Ok(by) => by,
        Err(refusal) => return Ok(Err(Decision::Answered(refusal))),
    };
    let supported = supports.and_then(Py::as_str)
        .map(|value| value.trim_matches(is_py_space));
    let inert_supported = supported.filter(|value| !value.is_empty());
    if let Some(mut refusal) = crate::versions::inert_refusal(rec, &[Some(entry), inert_supported])? {
        refusal.set("act", Py::str("support"));
        return Ok(Err(Decision::Answered(refusal)));
    }
    let because_given = because.cloned().unwrap_or(Py::None);
    let Some(reason) = because.and_then(Py::as_str)
        .map(|said| said.trim_matches(is_py_space)).filter(|said| !said.is_empty())
    else {
        return Ok(Err(Decision::Answered(dict([
            ("error", Py::str("support changes what this brain durably knows, so it records why. A change to what this brain durably knows, with no recorded reason, is a change nobody can weigh or overturn later. Say it in `because`.")),
            ("field", Py::str("because")), ("given", because_given),
            ("act", Py::str("support")),
        ]))));
    };
    let Some(supported) = inert_supported else {
        return Ok(Err(Decision::Answered(dict([
            ("error", Py::str("a support names what it supports, in `supports`")),
            ("entry", Py::str(entry)), ("needs", Py::str("supports")),
        ]))));
    };
    if crate::versions::entry_row(rec, supported)?.is_none() {
        return Ok(Err(Decision::Answered(dict([
            ("error", Py::str("the record holds no such entry, so nothing can be supported")),
            ("entry", Py::str(entry)), ("supports", Py::str(supported)),
        ]))));
    }
    if supported == entry {
        return Ok(Err(Decision::Answered(dict([
            ("error", Py::str("nothing supports itself")),
            ("entry", Py::str(entry)), ("supports", Py::str(entry)),
        ]))));
    }
    let written_by = Some(UNATTRIBUTED.to_owned());
    let link = ladder_link_at(rec, now, new_id, entry, supported, "supports",
        dict([("reason", Py::str(reason))]), &by, &written_by)?;
    let mut world = crate::agent_post::World { root, now, new_id, offers: None };
    let act = crate::versions::append_act(rec, &mut world, &by, "material-supported",
        None, None, Some(reason), None, vec![Py::str(entry), Py::str(supported)], Some(dict([
            ("supporter", Py::str(entry)), ("supported", Py::str(supported)),
            ("link", Py::str(&link)),
        ])))?;
    rec.forget();
    let standing = crate::versions::standing_py(rec, supported)?;
    let disputes = {
        let mut scope = rec.scope();
        match mentis_ops::governance::disputes_of(&mut scope, supported) {
            Ok(rows) => rows,
            Err(_) => return fwd("a dispute view Python words"),
        }
    };
    Ok(Ok(Decision::Answered(dict([
        ("entry", Py::str(entry)), ("supports", Py::str(supported)),
        ("link", Py::Str(link)), ("act", Py::Str(act)), ("standing", standing),
        ("sets_aside", Py::None), ("disputes", Py::List(disputes)),
        ("changes", Py::str("nothing about standing, and no dispute. A support is an argument, not an adjudication of one.")),
    ]))))
}

fn edit_job(
    tx: &mut Txn<'_>,
    root: &std::path::Path,
    entry: &str,
    attributed_to: &Py,
    text: Option<&Py>,
    because: Option<&Py>,
    now: f64,
    new_id: &mut dyn FnMut(&str) -> String,
) -> R<Result<Decision, Decision>> {
    let rec = &mut Rec::new(tx, root);
    let Some(row) = crate::versions::entry_row(rec, entry)? else {
        return Ok(Err(Decision::Answered(dict([
            ("error", Py::str("the record holds no such entry")),
            ("entry", Py::str(entry)),
        ]))));
    };
    let by = match attributed(rec, attributed_to)? {
        Ok(by) => by,
        Err(refusal) => return Ok(Err(Decision::Answered(refusal))),
    };
    if let Some(kind) = row.def_name.as_deref()
        && let Some(mut refusal) = crate::versions::generic_write_refusal(kind)
    {
        refusal.set("entry", Py::str(entry));
        refusal.set("act", Py::str("edit"));
        return Ok(Err(Decision::Answered(refusal)));
    }
    // The existing shared writer currently owns the Turn form. Other Kinds stay outside this
    // door until its generic version path (grounds, placement and gated proposals) is shared.
    if row.def_name.as_deref() != Some("contribution") {
        return fwd("a non-Turn edit until the shared generic version writer is complete");
    }
    let because = because
        .and_then(Py::as_str)
        .map(|said| said.trim_matches(is_py_space))
        .filter(|said| !said.is_empty());
    let mut world = crate::agent_post::World {
        root,
        now,
        new_id,
        offers: None,
    };
    match crate::versions::edit(
        rec,
        &mut world,
        entry,
        &by,
        text.and_then(Py::as_str),
        because,
    )? {
        Ok(answer) => Ok(Ok(Decision::Answered(answer))),
        Err(refusal) => Ok(Err(Decision::Answered(refusal))),
    }
}

pub fn run(
    writer: &Writer,
    asked: Asked,
    root: PathBuf,
    window: Arc<Window>,
    now: f64,
    mut new_id: Box<dyn FnMut(&str) -> String + Send>,
) -> Result<Decision, WriteError> {
    let rolled_back: Arc<Mutex<Option<Decision>>> = Arc::default();
    let said = rolled_back.clone();
    let ran = writer.run(move |tx| {
        let result = match &asked {
            Asked::Create(create) => job(tx, &root, create, &window, now, &mut *new_id),
            Asked::Edit {
                entry,
                attributed_to,
                text,
                because,
            } => edit_job(
                tx,
                &root,
                entry,
                attributed_to,
                text.as_ref(),
                because.as_ref(),
                now,
                &mut *new_id,
            ),
            Asked::Delete {
                entry,
                attributed_to,
                because,
            } => delete_job(
                tx,
                &root,
                entry,
                attributed_to,
                because.as_ref(),
                now,
                &mut *new_id,
            ),
            Asked::DeriveFrom {
                entry,
                attributed_to,
                from,
                because,
            } => derive_job(
                tx,
                &root,
                entry,
                attributed_to,
                from.as_ref(),
                because.as_ref(),
                now,
                &mut *new_id,
            ),
            Asked::DrawOn {
                entry, attributed_to, draws_on, role, label, because,
            } => draw_on_job(tx, &root, entry, attributed_to, draws_on.as_ref(),
                role.as_ref(), label.as_ref(), because.as_ref(), now, &mut *new_id),
            Asked::Support { entry, attributed_to, supports, because } => support_job(
                tx, &root, entry, attributed_to, supports.as_ref(), because.as_ref(),
                now, &mut *new_id),
        };
        let undone = match result {
            Ok(Ok(done)) => return Ok(done),
            Ok(Err(refused)) => refused,
            Err(Stop::Forward(why)) => Decision::Forward(why),
            Err(Stop::Write(error)) => return Err(error),
        };
        *said.lock().unwrap_or_else(PoisonError::into_inner) = Some(undone);
        Err(WriteError::Refused {
            detail: "entry write: nothing to write".into(),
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
