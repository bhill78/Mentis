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

use crate::artifacts::{R, Rec, Stop, fwd, json_col, text_col};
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
    establish: Option<Py>,
    falsifier: Option<Py>,
}

#[derive(Clone, Debug)]
pub enum Asked {
    Create(Create),
    /// `POST /api/entries/<id>/<act>`: every act this module owns, and the unknown ones Python
    /// answers by naming the acts.
    Act {
        entry: String,
        act: String,
        body: Py,
    },
}

/// The standing acts [`crate::entry_governance_writes`] records.
const GOVERNANCE_ACTS: [&str; 6] = [
    "establish",
    "supersede",
    "establish-replacement",
    "adopt",
    "decline",
    "set-aside",
];

/// Python's list of acts, in its order.
const ACTS: [&str; 18] = [
    "establish",
    "supersede",
    "dispute",
    "set-aside",
    "withdraw-challenge",
    "request-adoption",
    "adopt",
    "decline",
    "revise",
    "propose-supersession",
    "establish-replacement",
    "derive-from",
    "support",
    "draw-on",
    "place",
    "unplace",
    "edit",
    "delete",
];

/// Parse the generic authoring route and this module's independently owned entry acts.
pub fn asked(path: &str, body: &Py) -> Option<Asked> {
    let empty = Py::Dict(Vec::new());
    let body = match body {
        Py::Dict(_) => body,
        body if !body.truthy() => &empty,
        _ => return None,
    };
    if let Some(rest) = path.strip_prefix("/api/entries/") {
        let (entry, act) = rest.split_once('/').unwrap_or((rest, ""));
        if entry.is_empty() || GOVERNANCE_ACTS.contains(&act) {
            return None;
        }
        return Some(Asked::Act {
            entry: entry.to_owned(),
            act: act.to_owned(),
            body: body.clone(),
        });
    }
    if path != "/api/entries" {
        return None;
    }
    let kind = match body.get("kind") {
        Some(Py::Str(kind)) => kind.clone(),
        Some(given) if given.truthy() => return None,
        _ => String::new(),
    };
    Some(Asked::Create(Create {
        kind,
        body: body.get("body").cloned().unwrap_or(Py::None),
        attributed_to: body.get("attributed_to").cloned().unwrap_or(Py::None),
        basis: body.get("basis").cloned(),
        links: body.get("links").cloned(),
        report: body.get("report").cloned(),
        establish: body.get("establish").cloned(),
        falsifier: body.get("falsifier").cloned(),
    }))
}

struct Link {
    relation: String,
    to: String,
    body: Py,
}

struct Report {
    name: String,
    detail: Py,
}

fn entry_report(said: Option<&Py>) -> Result<Option<Report>, Py> {
    let Some(said) = said.filter(|said| !matches!(said, Py::None)) else {
        return Ok(None);
    };
    let name = said.get("name").and_then(Py::as_str);
    if name
        .is_none_or(|name| name.trim_matches(is_py_space).is_empty() || name.chars().count() > 80)
    {
        return Err(dict([
            (
                "error",
                Py::str("a report names what it reports in `name`, in at most 80 characters"),
            ),
            ("given", name.map_or(Py::None, Py::str)),
        ]));
    }
    let detail = said.get("detail").cloned().unwrap_or(Py::None);
    if !detail.is_dict() {
        return Err(dict([
            (
                "error",
                Py::str("a report carries its record in `detail`, an object"),
            ),
            ("given", detail),
        ]));
    }
    let size = detail.dumps().len();
    if size > 256 * 1024 {
        return Err(dict([
            (
                "error",
                Py::str(format!(
                    "a report's detail is {size} bytes, over the 262144 this door holds"
                )),
            ),
            ("bytes", Py::int(size)),
        ]));
    }
    Ok(Some(Report {
        name: name
            .unwrap_or_default()
            .trim_matches(is_py_space)
            .to_owned(),
        detail,
    }))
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

/// `web._attributed`: who the record will say did this, or why it can't.
pub(crate) fn attributed(rec: &mut Rec<'_, '_>, given: &Py) -> R<Result<String, Py>> {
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
    let Some((current_version, current_declared)) = crate::turns::definition(rec, kind)? else {
        return Ok(Err(Decision::Answered(no_such_kind(kind)?)));
    };
    let by = match attributed(rec, &asked.attributed_to)? {
        Ok(by) => by,
        Err(refusal) => return Ok(Err(Decision::Answered(refusal))),
    };
    let establish = match asked.establish.as_ref() {
        Some(Py::Bool(value)) => *value,
        Some(given) => {
            let shown = crate::artifacts::py_repr(given)?;
            return Ok(Err(Decision::Answered(dict([
                (
                    "error",
                    Py::str(format!(
                        "`establish` is true or false; {shown} is neither, so nothing was written. Leave it out to record a proposal"
                    )),
                ),
                ("field", Py::str("establish")),
                ("given", given.clone()),
                ("kind", Py::str(kind)),
            ]))));
        }
        None => {
            current_declared.get("knowing").and_then(Py::as_str) != Some("how")
                && current_declared.get("standing_apt") != Some(&Py::Bool(true))
        }
    };
    if establish
        && let Some(refusal) = crate::entry_governance_writes::create_falsifier_refusal(
            kind,
            current_version,
            &current_declared,
            asked.falsifier.as_ref(),
            None,
        )?
    {
        return Ok(Err(Decision::Answered(refusal)));
    }
    if let Some(refusal) = crate::ladder_writes::body_refusal(rec, kind, &asked.body)? {
        return Ok(Err(Decision::Answered(refusal)));
    }
    let links = match entry_links(rec, asked.links.as_ref())? {
        Ok(links) => links,
        Err(refusal) => return Ok(Err(Decision::Answered(refusal))),
    };
    if links.iter().any(|link| link.relation == "draws-on")
        && current_declared.get("knowing").and_then(Py::as_str) != Some("how")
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
    let report = match entry_report(asked.report.as_ref()) {
        Ok(report) => report,
        Err(refusal) => return Ok(Err(Decision::Answered(refusal))),
    };
    let refused = |error: String| {
        Decision::Answered(dict([("error", Py::Str(error)), ("kind", Py::str(kind))]))
    };
    let basis = match basis_refs(rec, window, kind, &current_declared, asked.basis.as_ref())? {
        Ok(refs) => refs,
        Err(error) => return Ok(Err(refused(error))),
    };
    if let Some(error) = contextual_refusal(rec, &current_declared, &asked.body, &links)? {
        return Ok(Err(refused(error)));
    }
    let version = match crate::ladder_writes::validate_kind_fields(rec, kind, &asked.body)? {
        Some(Ok((version, _))) => version,
        Some(Err(error)) => return Ok(Err(refused(error))),
        None => return Ok(Err(Decision::Answered(no_such_kind(kind)?))),
    };
    let falsifier = establish
        .then(|| asked.falsifier.as_ref())
        .flatten()
        .and_then(Py::as_str)
        .map(|said| said.trim_matches(is_py_space))
        .filter(|said| !said.is_empty())
        .map(str::to_owned);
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
        origin: establish.then(|| "human".into()),
        link_from: None,
        link_to: None,
        link_relation: None,
        link_relation_version: None,
    })?;
    if establish {
        crate::entry_governance_writes::establish_created(rec, now, new_id, &entry, &by)?;
    }
    let written_by = Some(UNATTRIBUTED.to_owned());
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
    let mut written_links = Vec::new();
    let mut link_targets = Vec::new();
    let mut report_conversation = None;
    for link in links {
        if link.relation == "in-context"
            && crate::versions::entry_row(rec, &link.to)?
                .is_some_and(|row| row.def_name.as_deref() == Some("conversation"))
        {
            report_conversation = Some(link.to.clone());
        }
        link_targets.push(link.to.clone());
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
    let reported = if let Some(report) = report {
        Some(crate::turns::act_at(
            rec,
            now,
            new_id,
            &by,
            "entry-reported",
            report_conversation.as_deref(),
            None,
            None,
            Py::None,
            None,
            std::iter::once(Py::str(&entry))
                .chain(link_targets.iter().map(Py::str))
                .collect(),
            dict([
                ("reported", Py::Str(report.name)),
                ("written_by", Py::str(UNATTRIBUTED)),
                ("links", Py::List(written_links.clone())),
                ("detail", report.detail),
            ]),
        )?)
    } else {
        None
    };
    crate::entry_governance_writes::record_created_falsifier(
        rec,
        now,
        new_id,
        &entry,
        &by,
        falsifier.as_deref(),
    )?;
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
    if let Some(reported) = reported {
        answer.set("report", Py::Str(reported));
    }
    if let Some(falsifier) = falsifier {
        answer.set("falsifier", Py::Str(falsifier));
    }
    Ok(Ok(Decision::Answered(answer)))
}

fn no_such_kind(kind: &str) -> R<Py> {
    Ok(dict([
        (
            "error",
            Py::str(format!(
                "no Kind is defined as {}",
                crate::artifacts::repr(kind)?
            )),
        ),
        ("hint", Py::str("ask /api/kinds what this record declares")),
    ]))
}

/// `versions.confers_standing`: does a new, established version of this entry give it standing?
fn confers_standing(rec: &mut Rec<'_, '_>, kind: Option<&str>) -> R<bool> {
    let Some(kind) = kind.filter(|kind| !kind.is_empty()) else {
        return Ok(true);
    };
    let declared = crate::turns::definition(rec, kind)?
        .map_or_else(|| Py::Dict(Vec::new()), |(_, declared)| declared);
    Ok(gated(&declared, kind))
}

/// `body.get("also_replaces") or ()`, a string being one of them.
fn also_replaces(body: &Py) -> R<Vec<&str>> {
    Ok(
        match body.get("also_replaces").filter(|also| also.truthy()) {
            None => Vec::new(),
            Some(Py::Str(id)) => vec![id.as_str()],
            Some(Py::List(ids)) => ids.iter().filter_map(Py::as_str).collect(),
            Some(Py::Dict(ids)) => ids.iter().map(|(id, _)| id.as_str()).collect(),
            Some(_) => return fwd("an also_replaces shape Python diagnoses"),
        },
    )
}

/// What Python's `/api/entries/<id>/<act>` door asks of every act before the act itself, in its
/// order: the Kinds only their own operations write, the deleted lines, a Conversation's or a
/// Participant's line, the stated reason, the owner, and the new words' references.
fn act_refusal(
    rec: &mut Rec<'_, '_>,
    entry: &str,
    kind: Option<&str>,
    act: &str,
    by: &str,
    body: &Py,
) -> R<Option<Py>> {
    if matches!(act, "revise" | "edit")
        && let Some(mut refusal) = kind.and_then(crate::versions::generic_write_refusal)
    {
        refusal.set("entry", Py::str(entry));
        refusal.set("act", Py::str(act));
        return Ok(Some(refusal));
    }
    let named = |name: &str| body.get(name).and_then(Py::as_str);
    if matches!(
        act,
        "propose-supersession"
            | "dispute"
            | "revise"
            | "derive-from"
            | "support"
            | "place"
            | "draw-on"
    ) {
        let mut ids = vec![Some(entry), named("replacement")];
        match body.get("from") {
            Some(Py::List(sources)) => ids.extend(sources.iter().map(Py::as_str)),
            source => ids.push(source.and_then(Py::as_str)),
        }
        // Stripped as the acts strip them, so padding an id cannot carry it past.
        let supported = body
            .get("supports")
            .filter(|given| given.truthy())
            .or_else(|| body.get("draws_on"));
        for stripped in [supported, body.get("where")] {
            ids.push(
                stripped
                    .and_then(Py::as_str)
                    .map(|id| id.trim_matches(is_py_space)),
            );
        }
        ids.extend(also_replaces(body)?.into_iter().map(Some));
        if let Some(mut refusal) = crate::versions::inert_refusal(rec, &ids)? {
            refusal.set("act", Py::str(act));
            return Ok(Some(refusal));
        }
    }
    if matches!(act, "propose-supersession" | "revise") {
        let mut ids = vec![Some(entry), named("replacement")];
        ids.extend(also_replaces(body)?.into_iter().map(Some));
        if let Some(mut refusal) = crate::versions::conversation_line_refusal(rec, &ids)? {
            refusal.set("act", Py::str(act));
            return Ok(Some(refusal));
        }
    }
    if act == "revise"
        && let Err(refusal) = stated_reason(body.get("because"), act)
    {
        return Ok(Some(refusal));
    }
    if (act == "place" || (act == "revise" && confers_standing(rec, kind)?))
        && let Some(owner) = crate::turns::owner(rec)?.filter(|owner| !owner.is_empty())
        && by != owner
    {
        return Ok(Some(dict([
            (
                "error",
                Py::str(format!(
                    "only the owner may {act}: it confers standing, and this act names {}, who is not the owner. Ask for adoption instead (request-adoption)",
                    crate::artifacts::repr(by)?
                )),
            ),
            ("entry", Py::str(entry)),
            ("act", Py::str(act)),
            ("attributed_to", Py::str(by)),
            ("owner", Py::str(owner)),
        ])));
    }
    if matches!(act, "edit" | "propose-supersession" | "revise")
        && let Some(words @ Py::Dict(_)) = body.get("body")
        && let Some(kind) = kind
        && let Some(mut refusal) = crate::ladder_writes::body_refusal(rec, kind, words)?
    {
        refusal.set("entry", Py::str(entry));
        refusal.set("act", Py::str(act));
        return Ok(Some(refusal));
    }
    Ok(None)
}

#[allow(clippy::too_many_arguments)]
fn act_job(
    tx: &mut Txn<'_>,
    root: &std::path::Path,
    window: &Window,
    entry: &str,
    act: &str,
    body: &Py,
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
    let given = body.get("attributed_to").cloned().unwrap_or(Py::None);
    let by = match attributed(rec, &given)? {
        Ok(by) => by,
        Err(refusal) => return Ok(Err(Decision::Answered(refusal))),
    };
    let kind = row.def_name.as_deref();
    if let Some(refusal) = act_refusal(rec, entry, kind, act, &by, body)? {
        return Ok(Err(Decision::Answered(refusal)));
    }
    match act {
        "edit" => edit_job(rec, root, window, entry, &row, &by, body, now, new_id),
        "revise" => revise_job(rec, root, window, entry, kind, &by, body, now, new_id),
        "propose-supersession" => {
            propose_supersession_job(rec, root, window, entry, kind, &by, body, now, new_id)
        }
        "delete" => delete_job(rec, root, entry, &by, body.get("because"), now, new_id),
        "dispute" => dispute_job(rec, root, entry, &by, body, now, new_id),
        "derive-from" => derive_job(
            rec,
            root,
            entry,
            &by,
            body.get("from"),
            body.get("because"),
            now,
            new_id,
        ),
        "draw-on" => draw_on_job(
            rec,
            root,
            entry,
            kind,
            &by,
            body.get("draws_on"),
            body.get("role"),
            body.get("label"),
            body.get("because"),
            now,
            new_id,
        ),
        "support" => support_job(
            rec,
            root,
            entry,
            &by,
            body.get("supports"),
            body.get("because"),
            now,
            new_id,
        ),
        "place" => place_job(rec, root, entry, &by, body, now, new_id),
        "unplace" => unplace_job(rec, root, entry, &by, body, now, new_id),
        "withdraw-challenge" => owner_ladder_job(
            rec,
            window,
            entry,
            &by,
            body,
            OwnerLadderAct::WithdrawChallenge,
            now,
            new_id,
        ),
        "request-adoption" => owner_ladder_job(
            rec,
            window,
            entry,
            &by,
            body,
            OwnerLadderAct::RequestAdoption,
            now,
            new_id,
        ),
        unknown => Ok(Err(Decision::Answered(dict([
            (
                "error",
                Py::str(format!("no such act {}", crate::artifacts::repr(unknown)?)),
            ),
            ("acts", Py::List(ACTS.into_iter().map(Py::str).collect())),
        ])))),
    }
}

#[derive(Clone, Copy)]
enum OwnerLadderAct {
    WithdrawChallenge,
    RequestAdoption,
}

fn owner_ladder_job(
    rec: &mut Rec<'_, '_>,
    window: &Window,
    entry: &str,
    by: &str,
    body: &Py,
    action: OwnerLadderAct,
    now: f64,
    new_id: &mut dyn FnMut(&str) -> String,
) -> R<Result<Decision, Decision>> {
    let context = crate::entry_governance_writes::decision_context_for(rec, entry, body)?;
    let bundle = mentis_extract::Bundle::of_source("owner-entry-route", "");
    let token = || None;
    let mut world = crate::turns::World {
        now,
        new_id,
        window,
        bundle: &bundle,
        report_at: None,
        token: &token,
        offers: None,
        exact: None,
        job_nodes: None,
    };
    let answer = match action {
        OwnerLadderAct::WithdrawChallenge => {
            crate::ladder_writes::withdraw_owner(rec, entry, by, body, context, &mut world)?
        }
        OwnerLadderAct::RequestAdoption => {
            crate::ladder_writes::request_adoption_owner(rec, entry, by, body, context, &mut world)?
        }
    };
    if answer.status == 200 {
        Ok(Ok(Decision::Answered(answer.body)))
    } else {
        let act = match action {
            OwnerLadderAct::WithdrawChallenge => "withdraw-challenge",
            OwnerLadderAct::RequestAdoption => "request-adoption",
        };
        Ok(Err(Decision::Answered(dict([
            (
                "error",
                answer
                    .body
                    .get("error")
                    .cloned()
                    .unwrap_or_else(|| Py::str("the ladder act was refused")),
            ),
            ("entry", Py::str(entry)),
            ("act", Py::str(act)),
        ]))))
    }
}

fn delete_job(
    rec: &mut Rec<'_, '_>,
    root: &std::path::Path,
    entry: &str,
    by: &str,
    because: Option<&Py>,
    now: f64,
    new_id: &mut dyn FnMut(&str) -> String,
) -> R<Result<Decision, Decision>> {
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
    match crate::versions::delete(rec, &mut world, entry, by, because)? {
        Ok(answer) => Ok(Ok(Decision::Answered(answer))),
        Err(refusal) => Ok(Err(Decision::Answered(refusal))),
    }
}

fn dispute_job(
    rec: &mut Rec<'_, '_>,
    root: &std::path::Path,
    entry: &str,
    by: &str,
    body: &Py,
    now: f64,
    new_id: &mut dyn FnMut(&str) -> String,
) -> R<Result<Decision, Decision>> {
    let objection = body.get("from");
    let evidence = body.get("evidence").filter(|given| given.truthy());
    let said = body
        .get("because")
        .and_then(Py::as_str)
        .unwrap_or("")
        .trim_matches(is_py_space);
    let held_objection = match objection.and_then(Py::as_str) {
        Some(id) if crate::versions::entry_row(rec, id)?.is_some() => Some(id),
        _ => None,
    };
    if said.is_empty() && held_objection.is_none() {
        return Ok(Err(Decision::Answered(dict([
            (
                "error",
                Py::str(
                    "a dispute says why: a challenge carries its evidence, and an empty challenge records that somebody objected while losing what they said",
                ),
            ),
            ("entry", Py::str(entry)),
            ("needs", Py::str("because")),
        ]))));
    }
    let evidence = match evidence {
        None => Vec::new(),
        Some(Py::List(items)) if items.iter().all(|item| item.as_str().is_some()) => {
            items.iter().filter_map(Py::as_str).collect::<Vec<_>>()
        }
        _ => {
            return Ok(Err(Decision::Answered(dict([
                (
                    "error",
                    Py::str("evidence must be a list of held references"),
                ),
                ("entry", Py::str(entry)),
            ]))));
        }
    };
    let mut missing = Vec::new();
    for id in &evidence {
        if crate::versions::entry_row(rec, id)?.is_none() {
            missing.push(Py::str(*id));
        }
    }
    if !missing.is_empty() {
        return Ok(Err(Decision::Answered(dict([
            ("error", Py::str("the record holds no such evidence")),
            ("entry", Py::str(entry)),
            ("evidence", Py::List(missing)),
        ]))));
    }
    if !crate::ladder_writes::is_relation(rec, "disputes")? {
        return fwd("a Brain whose ladder vocabulary Python diagnoses");
    }
    // Python's owner dispute branch deliberately does not call `_observed_writer`:
    // the objection, establishment and dispute carry no `written_by` value.
    let written_by = None;
    let objection = match held_objection {
        Some(id) => id.to_owned(),
        None => crate::ladder_writes::established_note_at(rec, now, new_id, said, by, &written_by)?,
    };
    let mut cited = Vec::<String>::new();
    for reference in evidence {
        if !cited.iter().any(|seen| seen == reference) {
            cited.push(reference.to_owned());
        }
    }
    let mut link_body = dict([(
        "reason",
        Py::str(if said.is_empty() { "disputed" } else { said }),
    )]);
    if !cited.is_empty() {
        link_body.set("evidence", Py::List(cited.iter().map(Py::str).collect()));
    }
    let disputed = ladder_link_at(
        rec,
        now,
        new_id,
        &objection,
        entry,
        "disputes",
        link_body,
        by,
        &written_by,
    )?;
    let mut world = crate::agent_post::World {
        root,
        now,
        new_id,
        offers: None,
    };
    let act = crate::versions::append_act(
        rec,
        &mut world,
        by,
        "material-disputed",
        None,
        None,
        (!said.is_empty()).then_some(said),
        None,
        vec![Py::str(entry)],
        Some(dict([
            ("link", Py::str(&disputed)),
            ("objection", Py::str(&objection)),
        ])),
    )?;
    rec.forget();
    let answer = dict([
        ("entry", Py::str(entry)),
        ("disputed", Py::Str(disputed)),
        ("objection", Py::Str(objection)),
        ("act", Py::Str(act)),
        ("standing", crate::ladder_writes::standing(rec, entry)?),
        (
            "revokes",
            Py::str("nothing. The material is where it was and says what it said."),
        ),
    ]);
    let mut asks = crate::artifacts::World { now, root, new_id };
    let answered =
        crate::entry_governance_writes::answered_asks(rec, &mut asks, entry, by, "disputed")?;
    Ok(Ok(Decision::Answered(merge_answered(answer, answered))))
}

const BASIS_REACH: &str = "WITH RECURSIVE reach(id) AS (\
    VALUES (?1) UNION SELECT e.link_to FROM entry e JOIN reach r ON e.link_from = r.id \
    WHERE e.link_relation IN ('derived-from','extracted-from')) \
    SELECT 1 FROM reach WHERE id = ?2 LIMIT 1";

const VERSION_GROUNDS: &str = "SELECT link_to, link_relation, body FROM entry WHERE link_from = ?1 \
    AND link_relation IN ('derived-from', 'extracted-from', 'outcome-of', 'in-context') ORDER BY seq";

pub const STATEMENTS: [&str; 2] = [BASIS_REACH, VERSION_GROUNDS];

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

#[allow(clippy::too_many_arguments)]
fn derive_job(
    rec: &mut Rec<'_, '_>,
    root: &std::path::Path,
    entry: &str,
    by: &str,
    from: Option<&Py>,
    because: Option<&Py>,
    now: f64,
    new_id: &mut dyn FnMut(&str) -> String,
) -> R<Result<Decision, Decision>> {
    let source_values: Vec<&Py> = match from {
        Some(source @ Py::Str(_)) => vec![source],
        Some(Py::List(items)) => items.iter().collect(),
        _ => Vec::new(),
    };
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
            by,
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
        by,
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
    rec: &mut Rec<'_, '_>,
    root: &std::path::Path,
    entry: &str,
    kind: Option<&str>,
    by: &str,
    draws_on: Option<&Py>,
    role: Option<&Py>,
    label: Option<&Py>,
    because: Option<&Py>,
    now: f64,
    new_id: &mut dyn FnMut(&str) -> String,
) -> R<Result<Decision, Decision>> {
    let target = draws_on
        .and_then(Py::as_str)
        .map(|value| value.trim_matches(is_py_space));
    let because_given = because.cloned().unwrap_or(Py::None);
    let Some(reason) = because
        .and_then(Py::as_str)
        .map(|said| said.trim_matches(is_py_space))
        .filter(|said| !said.is_empty())
    else {
        return Ok(Err(Decision::Answered(dict([
            (
                "error",
                Py::str(
                    "draw-on changes what this brain durably knows, so it records why. A change to what this brain durably knows, with no recorded reason, is a change nobody can weigh or overturn later. Say it in `because`.",
                ),
            ),
            ("field", Py::str("because")),
            ("given", because_given),
            ("act", Py::str("draw-on")),
        ]))));
    };
    let Some(target) = target.filter(|value| !value.is_empty()) else {
        return Ok(Err(Decision::Answered(dict([
            (
                "error",
                Py::str("a `draw-on` names what it draws on, in `draws_on`"),
            ),
            ("entry", Py::str(entry)),
            ("needs", Py::str("draws_on")),
        ]))));
    };
    if crate::versions::entry_row(rec, target)?.is_none() {
        return Ok(Err(Decision::Answered(dict([
            (
                "error",
                Py::str("the record holds no such entry or artifact, so nothing can be drawn on"),
            ),
            ("entry", Py::str(entry)),
            ("draws_on", Py::str(target)),
        ]))));
    }
    if target == entry {
        return Ok(Err(Decision::Answered(dict([
            ("error", Py::str("nothing draws on itself")),
            ("entry", Py::str(entry)),
            ("draws_on", Py::str(entry)),
        ]))));
    }
    let role_given = role.cloned().unwrap_or(Py::None);
    let Some(role) = role
        .and_then(Py::as_str)
        .filter(|role| matches!(*role, "example" | "reference" | "check"))
    else {
        return Ok(Err(Decision::Answered(dict([
            (
                "error",
                Py::str("a `draws-on` link says what its target is for, in `role`"),
            ),
            ("role", role_given),
            (
                "roles",
                Py::List(
                    ["example", "reference", "check"]
                        .into_iter()
                        .map(Py::str)
                        .collect(),
                ),
            ),
            ("entry", Py::str(entry)),
        ]))));
    };
    if label.is_some_and(|value| {
        !matches!(value, Py::None | Py::Str(_))
            || value
                .as_str()
                .is_some_and(|text| text.chars().count() > 200)
    }) {
        return Ok(Err(Decision::Answered(dict([
            (
                "error",
                Py::str("a `draws-on` label is a short name, at most 200 characters"),
            ),
            ("label", label.cloned().unwrap_or(Py::None)),
            ("entry", Py::str(entry)),
        ]))));
    }
    let knowing = match kind {
        Some(kind) => crate::turns::definition(rec, kind)?.and_then(|(_, declared)| {
            declared
                .get("knowing")
                .and_then(Py::as_str)
                .map(str::to_owned)
        }),
        None => None,
    };
    if knowing.as_deref() != Some("how") {
        return Ok(Err(Decision::Answered(dict([
            (
                "error",
                Py::str(
                    "only material whose Kind directs how work is done draws on examples, references or checks",
                ),
            ),
            ("kind", Py::opt_str(kind)),
            ("relation", Py::str("draws-on")),
            ("entry", Py::str(entry)),
        ]))));
    }
    let label = label
        .and_then(Py::as_str)
        .unwrap_or("")
        .trim_matches(is_py_space);
    let written_by = Some(UNATTRIBUTED.to_owned());
    let link = ladder_link_at(
        rec,
        now,
        new_id,
        entry,
        target,
        "draws-on",
        dict([
            ("role", Py::str(role)),
            ("label", Py::str(label)),
            ("reason", Py::str(reason)),
        ]),
        by,
        &written_by,
    )?;
    let mut world = crate::agent_post::World {
        root,
        now,
        new_id,
        offers: None,
    };
    let act = crate::versions::append_act(
        rec,
        &mut world,
        by,
        "material-drawn-on",
        None,
        None,
        Some(reason),
        None,
        vec![Py::str(entry), Py::str(target)],
        Some(dict([
            ("entry", Py::str(entry)),
            ("draws_on", Py::str(target)),
            ("role", Py::str(role)),
            ("label", Py::str(label)),
            ("link", Py::str(&link)),
        ])),
    )?;
    rec.forget();
    Ok(Ok(Decision::Answered(dict([
        ("entry", Py::str(entry)),
        ("draws_on", Py::str(target)),
        ("link", Py::Str(link)),
        ("act", Py::Str(act)),
        ("role", Py::str(role)),
        ("label", Py::str(label)),
        ("standing", crate::versions::standing_py(rec, entry)?),
        (
            "changes",
            Py::str(
                "nothing about standing. The target is listed by reference where this material is delivered, and read only on demand.",
            ),
        ),
    ]))))
}

#[allow(clippy::too_many_arguments)]
fn support_job(
    rec: &mut Rec<'_, '_>,
    root: &std::path::Path,
    entry: &str,
    by: &str,
    supports: Option<&Py>,
    because: Option<&Py>,
    now: f64,
    new_id: &mut dyn FnMut(&str) -> String,
) -> R<Result<Decision, Decision>> {
    let supported = supports
        .and_then(Py::as_str)
        .map(|value| value.trim_matches(is_py_space));
    let because_given = because.cloned().unwrap_or(Py::None);
    let Some(reason) = because
        .and_then(Py::as_str)
        .map(|said| said.trim_matches(is_py_space))
        .filter(|said| !said.is_empty())
    else {
        return Ok(Err(Decision::Answered(dict([
            (
                "error",
                Py::str(
                    "support changes what this brain durably knows, so it records why. A change to what this brain durably knows, with no recorded reason, is a change nobody can weigh or overturn later. Say it in `because`.",
                ),
            ),
            ("field", Py::str("because")),
            ("given", because_given),
            ("act", Py::str("support")),
        ]))));
    };
    let Some(supported) = supported.filter(|value| !value.is_empty()) else {
        return Ok(Err(Decision::Answered(dict([
            (
                "error",
                Py::str("a support names what it supports, in `supports`"),
            ),
            ("entry", Py::str(entry)),
            ("needs", Py::str("supports")),
        ]))));
    };
    if crate::versions::entry_row(rec, supported)?.is_none() {
        return Ok(Err(Decision::Answered(dict([
            (
                "error",
                Py::str("the record holds no such entry, so nothing can be supported"),
            ),
            ("entry", Py::str(entry)),
            ("supports", Py::str(supported)),
        ]))));
    }
    if supported == entry {
        return Ok(Err(Decision::Answered(dict([
            ("error", Py::str("nothing supports itself")),
            ("entry", Py::str(entry)),
            ("supports", Py::str(entry)),
        ]))));
    }
    let written_by = Some(UNATTRIBUTED.to_owned());
    let link = ladder_link_at(
        rec,
        now,
        new_id,
        entry,
        supported,
        "supports",
        dict([("reason", Py::str(reason))]),
        by,
        &written_by,
    )?;
    let mut world = crate::agent_post::World {
        root,
        now,
        new_id,
        offers: None,
    };
    let act = crate::versions::append_act(
        rec,
        &mut world,
        by,
        "material-supported",
        None,
        None,
        Some(reason),
        None,
        vec![Py::str(entry), Py::str(supported)],
        Some(dict([
            ("supporter", Py::str(entry)),
            ("supported", Py::str(supported)),
            ("link", Py::str(&link)),
        ])),
    )?;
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
        ("entry", Py::str(entry)),
        ("supports", Py::str(supported)),
        ("link", Py::Str(link)),
        ("act", Py::Str(act)),
        ("standing", standing),
        ("sets_aside", Py::None),
        ("disputes", Py::List(disputes)),
        (
            "changes",
            Py::str(
                "nothing about standing, and no dispute. A support is an argument, not an adjudication of one.",
            ),
        ),
    ]))))
}

/// `web._stated_reason`: why the record changed, or a refusal saying nobody said.
pub(crate) fn stated_reason<'a>(given: Option<&'a Py>, act: &str) -> Result<&'a str, Py> {
    let shown = given.cloned().unwrap_or(Py::None);
    given
        .and_then(Py::as_str)
        .map(|said| said.trim_matches(is_py_space))
        .filter(|said| !said.is_empty())
        .ok_or_else(|| dict([
            ("error", Py::str(format!("{act} changes what this brain durably knows, so it records why. A change to what this brain durably knows, with no recorded reason, is a change nobody can weigh or overturn later. Say it in `because`."))),
            ("field", Py::str("because")),
            ("given", shown),
            ("act", Py::str(act)),
        ]))
}

fn is_whole_brain(rec: &mut Rec<'_, '_>, entry: &str) -> R<bool> {
    Ok(crate::agent_post::whole_brain_destinations(rec)?
        .iter()
        .any(|held| held == entry))
}

fn live_placements(rec: &mut Rec<'_, '_>, entry: &str, where_: &str) -> R<Vec<String>> {
    let links: Vec<(String, String)> = crate::turns::links_from(rec, entry, "scoped-to")?;
    let ids: Vec<String> = links.iter().map(|(id, _)| id.clone()).collect();
    let standing = crate::artifacts::standings(rec, &ids)?;
    Ok(links
        .into_iter()
        .filter(|(id, to)| to == where_ && !standing.get(id).is_some_and(|state| state.1))
        .map(|(id, _)| id)
        .collect())
}

pub(crate) fn placement_declaration_refusal(
    rec: &mut Rec<'_, '_>,
    entry: &str,
    where_: Option<&str>,
    delivery: Option<&Py>,
) -> R<Option<Py>> {
    let level = delivery.and_then(Py::as_str);
    let Some(row) = crate::versions::entry_row(rec, entry)? else {
        return Ok(None);
    };
    let Some(kind) = row.def_name.as_deref() else {
        return Ok(None);
    };
    let Some((_, declared)) = crate::turns::definition(rec, kind)? else {
        return Ok(None);
    };
    let Some(authoring @ Py::Dict(_)) = declared.get("authoring") else {
        return Ok(None);
    };
    let shown = crate::artifacts::repr(kind)?;
    let target_kind = match where_ {
        Some(where_) => crate::versions::entry_row(rec, where_)?.and_then(|row| row.def_name),
        None => None,
    };
    if target_kind.as_deref() == Some("persona") {
        if authoring.get("persona_placeable") == Some(&Py::Bool(false)) {
            return Ok(Some(dict([
                (
                    "error",
                    Py::str(format!(
                        "{shown} material is not placed on a Persona: its Kind declares persona_placeable false"
                    )),
                ),
                ("entry", Py::str(entry)),
                ("where", Py::opt_str(where_)),
                ("kind", Py::str(kind)),
            ])));
        }
        return Ok(None);
    }
    match authoring.get("placeable") {
        Some(Py::Bool(false)) => Ok(Some(dict([
            (
                "error",
                Py::str(format!(
                    "{shown} material is not placed: its Kind declares placeable false, so it reaches work only by being named for it"
                )),
            ),
            ("entry", Py::str(entry)),
            ("where", Py::opt_str(where_)),
            ("kind", Py::str(kind)),
        ]))),
        Some(Py::Str(value))
            if value == "reference" && !matches!(level, Some("conditional" | "reference")) =>
        {
            Ok(Some(dict([
                (
                    "error",
                    Py::str(format!(
                        "{shown} material is placed only by reference: its Kind declares placeable \"reference\", so a placement says delivery conditional or reference, and the whole of it reaches work only by being named for it"
                    )),
                ),
                ("entry", Py::str(entry)),
                ("where", Py::opt_str(where_)),
                ("kind", Py::str(kind)),
                ("delivery", delivery.cloned().unwrap_or(Py::None)),
            ])))
        }
        _ => Ok(None),
    }
}

pub(crate) fn whole_brain_refusal(rec: &mut Rec<'_, '_>, entry: &str) -> R<Option<Py>> {
    let Some(row) = crate::versions::entry_row(rec, entry)? else {
        return Ok(Some(dict([
            (
                "error",
                Py::str("the record holds no such entry, so nothing can be placed at it"),
            ),
            ("entry", Py::str(entry)),
        ])));
    };
    let kind = row.def_name.as_deref();
    let knowing = match kind {
        Some(kind) => crate::turns::definition(rec, kind)?
            .and_then(|(_, body)| body.get("knowing").and_then(Py::as_str).map(str::to_owned)),
        None => None,
    };
    if !row.is_node() || knowing.as_deref() != Some("how") {
        return Ok(Some(dict([
            (
                "error",
                Py::str(
                    "only material whose Kind directs how work is done can be placed on the whole Brain",
                ),
            ),
            ("entry", Py::str(entry)),
            ("kind", Py::opt_str(kind)),
        ])));
    }
    let standing = crate::versions::standing_py(rec, entry)?;
    if standing.get("stands") != Some(&Py::Bool(true)) {
        let superseded = standing
            .get("superseded_by")
            .cloned()
            .unwrap_or_else(|| Py::List(Vec::new()));
        let ended = matches!(&superseded, Py::List(items) if !items.is_empty());
        return Ok(Some(dict([
            (
                "error",
                Py::str(format!(
                    "this material {}, so it cannot be placed on the whole Brain; only standing material is",
                    if ended {
                        "has been superseded"
                    } else {
                        "is not established"
                    }
                )),
            ),
            ("entry", Py::str(entry)),
            ("superseded_by", superseded),
        ])));
    }
    Ok(None)
}

/// The longest condition a new placement may store: condense's (`CONDITION_LIMIT`), as Python's door.
const CONDITION_LIMIT: usize = mentis_ops::compose::CONDITION_LIMIT;

fn validate_delivery<'a>(
    delivery: Option<&'a Py>,
    when: Option<&'a Py>,
) -> Result<(Option<&'a str>, Option<&'a str>), String> {
    let delivery = delivery.filter(|value| value.truthy());
    let when = when.filter(|value| value.truthy());
    if delivery.is_none() && when.is_none() {
        return Ok((None, None));
    }
    let Some(level) = delivery.and_then(Py::as_str) else {
        return Err(
            "a placement's `when` belongs to its `delivery`; name the delivery it conditions"
                .into(),
        );
    };
    if !matches!(level, "full" | "conditional" | "reference") {
        return Err(
            "a placement's `delivery` is one of \"full\", \"conditional\" or \"reference\"".into(),
        );
    }
    let condition = match when {
        None if level == "conditional" => return Err("a conditional placement needs the condition it applies under, in `when`".into()),
        None => None,
        Some(Py::Str(text)) if text.trim_matches(is_py_space).is_empty() && level == "conditional" => return Err("a conditional placement needs the condition it applies under, in `when`".into()),
        Some(Py::Str(text)) if text.chars().count() > CONDITION_LIMIT => return Err(format!("a placement's `when` is at most {CONDITION_LIMIT} characters: a conditional delivery states its condition complete on one line, so a longer one is refused; say it shorter, or place the material by reference")),
        Some(Py::Str(text)) => Some(text.as_str()),
        Some(_) => return Err("a placement's `when` is words: the condition the material applies under".into()),
    };
    Ok((Some(level), condition))
}

#[allow(clippy::too_many_arguments)]
fn place_job(
    rec: &mut Rec<'_, '_>,
    root: &std::path::Path,
    entry: &str,
    by: &str,
    body: &Py,
    now: f64,
    new_id: &mut dyn FnMut(&str) -> String,
) -> R<Result<Decision, Decision>> {
    let because = body.get("because");
    let where_given = body.get("where");
    let whole_brain = body.get("whole_brain");
    let delivery = body.get("delivery").filter(|given| given.truthy());
    let when = body.get("when").filter(|given| given.truthy());
    let reason = match stated_reason(because, "place") {
        Ok(reason) => reason,
        Err(answer) => return Ok(Err(Decision::Answered(answer))),
    };
    let asked_everywhere = whole_brain == Some(&Py::Bool(true));
    let where_text = where_given
        .and_then(Py::as_str)
        .map(|s| s.trim_matches(is_py_space));
    if asked_everywhere && where_given.is_some_and(Py::truthy) {
        return Ok(Err(Decision::Answered(dict([
            (
                "error",
                Py::str("a placement names one destination: a `where`, or `whole_brain`, not both"),
            ),
            ("entry", Py::str(entry)),
        ]))));
    }
    if !asked_everywhere && where_text.is_none_or(str::is_empty) {
        return Ok(Err(Decision::Answered(dict([
            (
                "error",
                Py::str(
                    "a placement names where it applies, in `where`, or `whole_brain: true` for every Conversation and Brain-scope work",
                ),
            ),
            ("entry", Py::str(entry)),
            ("needs", Py::str("where")),
        ]))));
    }
    let where_text = where_text.filter(|_| !asked_everywhere);
    if let Some(where_) = where_text
        && crate::versions::entry_row(rec, where_)?.is_none()
    {
        return Ok(Err(Decision::Answered(dict([
            (
                "error",
                Py::str("the record holds no such entry, so nothing can be placed at it"),
            ),
            ("entry", Py::str(entry)),
            ("where", Py::str(where_)),
        ]))));
    }
    // A `where` that names the whole-Brain destination is the whole Brain.
    let brain_wide = asked_everywhere
        || match where_text {
            Some(where_) => is_whole_brain(rec, where_)?,
            None => false,
        };
    if let Some(refusal) = placement_declaration_refusal(rec, entry, where_text, delivery)? {
        return Ok(Err(Decision::Answered(refusal)));
    }
    if brain_wide && let Some(refusal) = whole_brain_refusal(rec, entry)? {
        return Ok(Err(Decision::Answered(refusal)));
    }
    let (delivery, when) = match validate_delivery(delivery, when) {
        Ok(values) => values,
        Err(error) => {
            return Ok(Err(Decision::Answered(dict([
                ("error", Py::Str(error)),
                ("entry", Py::str(entry)),
                ("act", Py::str("place")),
            ]))));
        }
    };
    let mut world = crate::agent_post::World {
        root,
        now,
        new_id,
        offers: None,
    };
    let where_ = if brain_wide {
        match crate::agent_post::whole_brain_destinations(rec)?
            .into_iter()
            .next()
        {
            Some(id) => id,
            None => {
                let destination = crate::versions::append_entry(
                    rec,
                    &mut world,
                    "whole-brain",
                    dict([
                        ("name", Py::str("Whole Brain")),
                        (
                            "about",
                            Py::str(
                                "every Conversation in this Brain, now and later, and work at Brain scope",
                            ),
                        ),
                    ]),
                    by,
                    Some(UNATTRIBUTED),
                    Some("human"),
                )?;
                crate::versions::append_link(
                    rec,
                    &mut world,
                    &destination,
                    &destination,
                    "establishes",
                    "created directly",
                    by,
                    Some(UNATTRIBUTED),
                )?;
                destination
            }
        }
    } else {
        where_text.unwrap_or_default().to_owned()
    };
    let already = live_placements(rec, entry, &where_)?;
    if brain_wide && !already.is_empty() {
        let newest = already.last().and_then(|id| rec.entry(id).ok().flatten());
        let now_delivery = newest
            .as_ref()
            .and_then(|row| row.body.get("delivery"))
            .and_then(Py::as_str)
            .unwrap_or("full");
        let now_when = newest
            .as_ref()
            .and_then(|row| row.body.get("when"))
            .and_then(Py::as_str);
        if delivery.unwrap_or("full") == now_delivery && when == now_when {
            rec.forget();
            let placement = already.last().cloned().unwrap_or_default();
            return Ok(Ok(Decision::Answered(dict([
                ("entry", Py::str(entry)),
                ("where", Py::str(&where_)),
                ("whole_brain", Py::Bool(true)),
                ("placement", Py::Str(placement)),
                ("already", Py::Bool(true)),
                ("act", Py::None),
                ("standing", crate::versions::standing_py(rec, entry)?),
            ]))));
        }
    }
    let mut link_body = dict([("reason", Py::str(reason))]);
    if let Some(delivery) = delivery {
        link_body.set("delivery", Py::str(delivery));
    }
    if let Some(when) = when {
        link_body.set("when", Py::str(when));
    }
    let placement = ladder_link_at(
        rec,
        now,
        world.new_id,
        entry,
        &where_,
        "scoped-to",
        link_body,
        by,
        &Some(UNATTRIBUTED.into()),
    )?;
    let mut detail = dict([("link", Py::str(&placement)), ("where", Py::str(&where_))]);
    if brain_wide {
        detail.set("whole_brain", Py::Bool(true));
    }
    let act = crate::versions::append_act(
        rec,
        &mut world,
        by,
        "material-placed",
        None,
        None,
        Some(reason),
        None,
        vec![Py::str(entry), Py::str(&where_)],
        Some(detail),
    )?;
    rec.forget();
    let answer = dict([
        ("entry", Py::str(entry)),
        ("where", Py::str(&where_)),
        ("placement", Py::Str(placement)),
        ("whole_brain", Py::Bool(brain_wide)),
        ("act", Py::Str(act)),
        ("already", Py::Bool(false)),
        ("standing", crate::versions::standing_py(rec, entry)?),
    ]);
    Ok(Ok(Decision::Answered(answer)))
}

#[allow(clippy::too_many_arguments)]
fn unplace_job(
    rec: &mut Rec<'_, '_>,
    root: &std::path::Path,
    entry: &str,
    by: &str,
    body: &Py,
    now: f64,
    new_id: &mut dyn FnMut(&str) -> String,
) -> R<Result<Decision, Decision>> {
    let because = body.get("because");
    let where_given = body.get("where");
    let whole_brain = body.get("whole_brain");
    let reason = match stated_reason(because, "unplace") {
        Ok(reason) => reason,
        Err(answer) => return Ok(Err(Decision::Answered(answer))),
    };
    let asked_everywhere = whole_brain == Some(&Py::Bool(true));
    let where_ = if asked_everywhere {
        crate::agent_post::whole_brain_destinations(rec)?
            .into_iter()
            .next()
    } else {
        let named = where_given
            .and_then(Py::as_str)
            .map(|s| s.trim_matches(is_py_space).to_owned())
            .filter(|s| !s.is_empty());
        if named.is_none() {
            return Ok(Err(Decision::Answered(dict([
                (
                    "error",
                    Py::str("name the placement to end, in `where`, or `whole_brain: true`"),
                ),
                ("entry", Py::str(entry)),
                ("needs", Py::str("where")),
            ]))));
        }
        named
    };
    let placements = match where_.as_deref() {
        Some(where_) => live_placements(rec, entry, where_)?,
        None => Vec::new(),
    };
    if placements.is_empty() {
        return Ok(Err(Decision::Answered(dict([
            (
                "error",
                Py::str("this material is not placed there now, so there is no placement to end"),
            ),
            ("entry", Py::str(entry)),
            ("where", Py::opt_str(where_.as_deref())),
        ]))));
    }
    let Some(where_) = where_ else {
        return fwd("a placement with no destination");
    };
    let brain_wide = is_whole_brain(rec, &where_)?;
    let mut world = crate::agent_post::World {
        root,
        now,
        new_id,
        offers: None,
    };
    let mut ended = Vec::new();
    for placement in placements {
        let deletion = crate::versions::append_entry(
            rec,
            &mut world,
            "deletion",
            dict([("reason", Py::str(reason))]),
            by,
            Some(UNATTRIBUTED),
            None,
        )?;
        let link = crate::versions::append_link(
            rec,
            &mut world,
            &deletion,
            &placement,
            "supersedes",
            reason,
            by,
            Some(UNATTRIBUTED),
        )?;
        ended.push(dict([
            ("ends", Py::Str(placement)),
            ("deletion", Py::Str(deletion)),
            ("link", Py::Str(link)),
        ]));
    }
    let conversation = crate::versions::entry_row(rec, &where_)?
        .filter(|row| row.def_name.as_deref() == Some("conversation"))
        .map(|_| where_.as_str());
    let act = crate::versions::append_act(
        rec,
        &mut world,
        by,
        "placement-ended",
        conversation,
        None,
        Some(reason),
        None,
        vec![Py::str(entry), Py::str(&where_)],
        Some(dict([
            ("entry", Py::str(entry)),
            ("where", Py::str(&where_)),
            ("whole_brain", Py::Bool(brain_wide)),
            ("ended", Py::List(ended.clone())),
        ])),
    )?;
    rec.forget();
    Ok(Ok(Decision::Answered(dict([
        ("entry", Py::str(entry)),
        ("where", Py::str(&where_)),
        ("ended", Py::List(ended)),
        ("act", Py::Str(act)),
        ("whole_brain", Py::Bool(brain_wide)),
        ("standing", crate::versions::standing_py(rec, entry)?),
    ]))))
}

fn gated(declared: &Py, kind: &str) -> bool {
    declared.get("knowing").and_then(Py::as_str) == Some("how")
        || (declared.get("standing_apt") != Some(&Py::Bool(false)) && kind != "topic")
}

fn version_grounds(
    rec: &mut Rec<'_, '_>,
    window: &Window,
    kind: &str,
    declared: &Py,
    body: &Py,
    predecessor: &str,
    said_basis: Option<&Py>,
) -> R<Result<(Vec<crate::ladder_writes::CheckedBasis>, Vec<Link>), String>> {
    let given: &[Py] = match said_basis {
        None | Some(Py::None) => &[],
        Some(Py::List(items)) => items,
        Some(_) => return Ok(Err("basis must be a list of references".to_owned())),
    };
    let mut basis = Vec::new();
    for item in given {
        let Some(reference) = item.as_str() else {
            return Ok(Err("basis must be a list of references".to_owned()));
        };
        if basis
            .iter()
            .any(|seen: &crate::ladder_writes::CheckedBasis| {
                seen.cite.as_deref().unwrap_or(&seen.base) == reference
            })
        {
            continue;
        }
        match crate::ladder_writes::check_basis_reference(rec, window, reference)? {
            Ok(checked) => basis.push(checked),
            Err(refusal) => return Ok(Err(refusal.into_words()?)),
        }
    }
    let mut inherited = Vec::new();
    let mut context = Vec::new();
    rec.tx
        .query(VERSION_GROUNDS, &[Param::Text(predecessor)], &mut |row| {
            let (Some(to), Some(relation), Some(link_body)) =
                (text_col(row, 0)?, text_col(row, 1)?, json_col(row, 2)?)
            else {
                return Ok(Flow::Continue);
            };
            match relation.as_str() {
                "derived-from" | "extracted-from" => {
                    inherited.push(crate::ladder_writes::CheckedBasis {
                        base: to,
                        extracted: relation == "extracted-from",
                        cite: link_body
                            .get("cite")
                            .and_then(Py::as_str)
                            .map(str::to_owned),
                    })
                }
                "outcome-of" | "in-context" => context.push(Link {
                    relation,
                    to,
                    body: dict([]),
                }),
                _ => {}
            }
            Ok(Flow::Continue)
        })?;
    if basis.is_empty() {
        basis = inherited;
    }
    if declared.get("requires_basis") == Some(&Py::Bool(true)) && basis.is_empty() {
        let shown = crate::artifacts::py_repr(&Py::str(kind))?;
        return Ok(Err(format!(
            "{shown} declares requires_basis: recording one needs at least one basis reference -- what it was concluded or drawn from (an outcome, a Turn, an entry or an artifact cite) -- given as `basis`, a list of held references"
        )));
    }
    if let Some(error) = contextual_refusal(rec, declared, body, &context)? {
        return Ok(Err(error));
    }
    Ok(Ok((basis, context)))
}

fn write_version_grounds(
    rec: &mut Rec<'_, '_>,
    world: &mut crate::agent_post::World<'_>,
    entry: &str,
    actor: &str,
    grounds: (Vec<crate::ladder_writes::CheckedBasis>, Vec<Link>),
) -> R<()> {
    for ground in grounds.0 {
        let relation = if ground.extracted {
            "extracted-from"
        } else {
            "derived-from"
        };
        ladder_link_at(
            rec,
            world.now,
            world.new_id,
            entry,
            &ground.base,
            relation,
            dict([("cite", ground.cite.map_or(Py::None, Py::Str))]),
            actor,
            &Some(UNATTRIBUTED.to_owned()),
        )?;
    }
    for pair in grounds.1 {
        ladder_link_at(
            rec,
            world.now,
            world.new_id,
            entry,
            &pair.to,
            &pair.relation,
            pair.body,
            actor,
            &Some(UNATTRIBUTED.to_owned()),
        )?;
    }
    Ok(())
}

fn predecessors(entry: &str, body: &Py) -> Vec<String> {
    let also: Vec<String> = match body.get("also_replaces") {
        None | Some(Py::None) => Vec::new(),
        Some(Py::Str(id)) => vec![id.clone()],
        Some(Py::List(ids)) => ids
            .iter()
            .filter_map(Py::as_str)
            .map(str::to_owned)
            .collect(),
        _ => Vec::new(),
    };
    let mut out = vec![entry.to_owned()];
    for id in also {
        if !out.contains(&id) {
            out.push(id);
        }
    }
    out
}

fn standing_state(standing: &Py) -> &'static str {
    if standing.get("stands") == Some(&Py::Bool(true)) {
        "stands"
    } else if matches!(standing.get("superseded_by"), Some(Py::List(ids)) if !ids.is_empty()) {
        if matches!(standing.get("established_by"), Some(Py::List(ids)) if !ids.is_empty()) {
            "ended"
        } else {
            "replaced"
        }
    } else {
        "candidate"
    }
}

fn merge_answered(mut answer: Py, answered: Py) -> Py {
    if let Py::Dict(items) = answered {
        for (name, value) in items {
            answer.set(&name, value);
        }
    }
    answer
}

#[allow(clippy::too_many_arguments)]
fn revise_job(
    rec: &mut Rec<'_, '_>,
    root: &std::path::Path,
    window: &Window,
    entry: &str,
    kind: Option<&str>,
    by: &str,
    body: &Py,
    now: f64,
    new_id: &mut dyn FnMut(&str) -> String,
) -> R<Result<Decision, Decision>> {
    let Some(Py::Dict(fields)) = body.get("body") else {
        return Ok(Err(Decision::Answered(dict([
            (
                "error",
                Py::str(
                    "a revision needs a body: the revised material, in the fields its Kind declares",
                ),
            ),
            ("entry", Py::str(entry)),
        ]))));
    };
    if fields.is_empty() {
        return Ok(Err(Decision::Answered(dict([
            (
                "error",
                Py::str(
                    "a revision needs a body: the revised material, in the fields its Kind declares",
                ),
            ),
            ("entry", Py::str(entry)),
        ]))));
    }
    let Some(kind) = kind.filter(|kind| !kind.is_empty()) else {
        return Ok(Err(Decision::Answered(dict([
            (
                "error",
                Py::str("that is not an entry of any Kind, so there is nothing to revise"),
            ),
            ("entry", Py::str(entry)),
        ]))));
    };
    let preds = predecessors(entry, body);
    for pred in &preds {
        if crate::versions::entry_row(rec, pred)?.is_none() {
            return Ok(Err(Decision::Answered(dict([
                ("error", Py::str("the record holds no such entry")),
                ("entry", Py::str(pred)),
                (
                    "predecessors",
                    Py::List(preds.iter().map(Py::str).collect()),
                ),
            ]))));
        }
    }
    let inert: Vec<Option<&str>> = preds.iter().map(|p| Some(p.as_str())).collect();
    if let Some(mut refusal) = crate::versions::inert_refusal(rec, &inert)? {
        refusal.set("act", Py::str("revise"));
        refusal.set(
            "predecessors",
            Py::List(preds.iter().map(Py::str).collect()),
        );
        return Ok(Err(Decision::Answered(refusal)));
    }
    let reason = match stated_reason(body.get("because"), "revise") {
        Ok(reason) => reason,
        Err(refusal) => return Ok(Err(Decision::Answered(refusal))),
    };
    let Some((current, declared)) = crate::turns::definition(rec, kind)? else {
        return fwd("a current Kind disappeared");
    };
    if let Some(mut refusal) = crate::entry_governance_writes::create_falsifier_refusal(
        kind,
        current,
        &declared,
        body.get("falsifier"),
        Some(entry),
    )? {
        refusal.set("act", Py::str("revise"));
        refusal.set(
            "predecessors",
            Py::List(preds.iter().map(Py::str).collect()),
        );
        return Ok(Err(Decision::Answered(refusal)));
    }
    let fields = body.get("body").cloned().unwrap_or(Py::None);
    let grounds = match version_grounds(
        rec,
        window,
        kind,
        &declared,
        &fields,
        entry,
        body.get("basis"),
    )? {
        Ok(value) => value,
        Err(error) => {
            return Ok(Err(Decision::Answered(dict([
                ("error", Py::Str(error)),
                ("entry", Py::str(entry)),
                ("act", Py::str("revise")),
            ]))));
        }
    };
    let mut placed_at = Vec::new();
    for pred in &preds {
        for place in crate::entry_governance_writes::placements(rec, pred)? {
            if !placed_at.contains(&place) {
                placed_at.push(place);
            }
        }
    }
    if let Some(Err(error)) = crate::ladder_writes::validate_kind_fields(rec, kind, &fields)? {
        return Ok(Err(Decision::Answered(dict([
            ("error", Py::Str(error)),
            ("entry", Py::str(entry)),
            ("kind", Py::str(kind)),
        ]))));
    }
    let mut world = crate::agent_post::World {
        root,
        now,
        new_id: &mut *new_id,
        offers: None,
    };
    let revision = crate::versions::append_entry(
        rec,
        &mut world,
        kind,
        fields,
        by,
        Some(UNATTRIBUTED),
        Some("human"),
    )?;
    crate::versions::append_link(
        rec,
        &mut world,
        &revision,
        &revision,
        "establishes",
        "created directly",
        by,
        Some(UNATTRIBUTED),
    )?;
    write_version_grounds(rec, &mut world, &revision, by, grounds)?;
    // WHAT EACH PLACE DECLARES IS CARRIED, not only where (delivery-fix F1).
    let carried =
        match crate::entry_governance_writes::succession_placements(rec, &preds, &revision)? {
            Ok(carried) => carried,
            Err(mut refusal) => {
                refusal.set("act", Py::str("revise"));
                refusal.set(
                    "predecessors",
                    Py::List(preds.iter().map(Py::str).collect()),
                );
                return Ok(Err(Decision::Answered(refusal)));
            }
        };
    for placed in &carried {
        crate::versions::append_link_with(
            rec,
            &mut world,
            &revision,
            &placed.place,
            "scoped-to",
            placed.body("inherited from the material this revises"),
            by,
            Some(UNATTRIBUTED),
        )?;
    }
    for pred in &preds {
        if let Some(mut refusal) =
            crate::entry_governance_writes::supersession_refusal(rec, pred, &revision)?
        {
            refusal.set("kind", Py::str(kind));
            refusal.set(
                "predecessors",
                Py::List(preds.iter().map(Py::str).collect()),
            );
            return Ok(Err(Decision::Answered(refusal)));
        }
    }
    let mut links = Vec::new();
    for pred in &preds {
        let link = crate::versions::append_link(
            rec,
            &mut world,
            &revision,
            pred,
            "supersedes",
            reason,
            by,
            Some(UNATTRIBUTED),
        )?;
        links.push((pred.clone(), link));
        if let Some(mut refusal) = crate::versions::carry_intake_forward(
            rec,
            &mut world,
            pred,
            &revision,
            by,
            Some(UNATTRIBUTED),
        )? {
            refusal.set("act", Py::str("revise"));
            refusal.set(
                "predecessors",
                Py::List(preds.iter().map(Py::str).collect()),
            );
            return Ok(Err(Decision::Answered(refusal)));
        }
    }
    let link_map = Py::Dict(links.iter().map(|(p, l)| (p.clone(), Py::str(l))).collect());
    let mut detail = dict([
        ("revision", Py::str(&revision)),
        ("link", Py::str(&links[0].1)),
        ("links", link_map.clone()),
        (
            "predecessors",
            Py::List(preds.iter().map(Py::str).collect()),
        ),
        (
            "placed_at",
            Py::List(placed_at.iter().map(Py::str).collect()),
        ),
    ]);
    let falsifier = body
        .get("falsifier")
        .and_then(Py::as_str)
        .map(|s| s.trim_matches(is_py_space))
        .filter(|s| !s.is_empty());
    if let Some(falsifier) = falsifier {
        detail.set("falsifier", Py::str(falsifier));
    }
    let act = crate::versions::append_act(
        rec,
        &mut world,
        by,
        "material-revised",
        None,
        None,
        Some(reason),
        None,
        preds
            .iter()
            .map(Py::str)
            .chain(std::iter::once(Py::str(&revision)))
            .collect(),
        Some(detail),
    )?;
    drop(world);
    let root_copy = rec.root.clone();
    let mut answer_world = crate::artifacts::World {
        now,
        root: &root_copy,
        new_id,
    };
    let mut all_answers = Vec::new();
    for pred in &preds {
        let answered = crate::entry_governance_writes::answered_asks(
            rec,
            &mut answer_world,
            pred,
            by,
            "revised",
        )?;
        if let Some(items) = answered.get("answers").and_then(Py::as_list) {
            all_answers.extend_from_slice(items);
        }
    }
    rec.forget();
    let standing = crate::versions::standing_py(rec, entry)?;
    let state = standing_state(&standing);
    let replaced = Py::Dict(
        preds
            .iter()
            .map(|p| Ok((p.clone(), crate::versions::standing_py(rec, p)?)))
            .collect::<R<Vec<_>>>()?,
    );
    let answered = dict([
        ("answers", Py::List(all_answers.clone())),
        ("answers_a_request", Py::Bool(!all_answers.is_empty())),
    ]);
    let mut answer = merge_answered(
        dict([
            ("entry", Py::str(entry)),
            ("revision", Py::str(&revision)),
            ("kind", Py::str(kind)),
            ("link", Py::str(&links[0].1)),
            ("act", Py::str(act)),
            (
                "placed_at",
                Py::List(placed_at.iter().map(Py::str).collect()),
            ),
            (
                "predecessors",
                Py::List(preds.iter().map(Py::str).collect()),
            ),
            ("links", link_map),
            ("standing", standing),
            ("state", Py::str(state)),
            ("replaced", replaced),
            (
                "revision_standing",
                crate::versions::standing_py(rec, &revision)?,
            ),
            (
                "kept",
                Py::str(
                    "every proposal it replaced is unchanged and still readable; one that was never established never held",
                ),
            ),
        ]),
        answered,
    );
    if !all_answers.is_empty() {
        answer.set("say", Py::str("The request to you is answered."));
    }
    Ok(Ok(Decision::Answered(answer)))
}

#[allow(clippy::too_many_arguments)]
fn propose_supersession_job(
    rec: &mut Rec<'_, '_>,
    root: &std::path::Path,
    window: &Window,
    entry: &str,
    kind: Option<&str>,
    by: &str,
    body: &Py,
    now: f64,
    new_id: &mut dyn FnMut(&str) -> String,
) -> R<Result<Decision, Decision>> {
    if crate::turns::definition(rec, "proposes-to-supersede")?.is_none() {
        return Ok(Err(Decision::Answered(dict([
            (
                "error",
                Py::str(
                    "this record declares no relation that proposes the superseding role, so it cannot say one thing is put forward to replace another",
                ),
            ),
            (
                "hint",
                Py::str("tools/add_proposed_successor.py declares it"),
            ),
        ]))));
    }
    let preds = predecessors(entry, body);
    let fields = body.get("body");
    let named = body.get("replacement").filter(|given| given.truthy());
    if named.is_some() && matches!(fields, Some(Py::Dict(items)) if !items.is_empty()) {
        return Ok(Err(Decision::Answered(dict([
            (
                "error",
                Py::str("name a replacement that exists, or give the words for one -- not both"),
            ),
            ("entry", Py::str(entry)),
        ]))));
    }
    let Some(kind) = kind.filter(|kind| !kind.is_empty()) else {
        return Ok(Err(Decision::Answered(dict([
            (
                "error",
                Py::str(
                    "that is not an entry of any Kind, so there is nothing to propose a replacement for",
                ),
            ),
            ("entry", Py::str(entry)),
        ]))));
    };
    // Recorded as given: this act asks no reason, so it strips none.
    let reason = body
        .get("because")
        .and_then(Py::as_str)
        .filter(|s| !s.is_empty());
    let mut world = crate::agent_post::World {
        root,
        now,
        new_id,
        offers: None,
    };
    let replacement = if let Some(named) = named {
        let Some(replacement) = named.as_str() else {
            return Ok(Err(Decision::Answered(dict([
                ("error", Py::str("the record holds no such entry")),
                ("entry", named.clone()),
                ("kind", Py::str(kind)),
                (
                    "predecessors",
                    Py::List(preds.iter().map(Py::str).collect()),
                ),
            ]))));
        };
        replacement.to_owned()
    } else {
        let Some(Py::Dict(items)) = fields else {
            return Ok(Err(Decision::Answered(dict([
                (
                    "error",
                    Py::str(
                        "a proposed replacement is either an entry this record holds or the words for one, in the fields its Kind declares",
                    ),
                ),
                ("entry", Py::str(entry)),
                ("kind", Py::str(kind)),
            ]))));
        };
        if items.is_empty() {
            return Ok(Err(Decision::Answered(dict([
                (
                    "error",
                    Py::str(
                        "a proposed replacement is either an entry this record holds or the words for one, in the fields its Kind declares",
                    ),
                ),
                ("entry", Py::str(entry)),
                ("kind", Py::str(kind)),
            ]))));
        }
        if let Some(mut refusal) = crate::versions::generic_write_refusal(kind) {
            refusal.set("entry", Py::str(entry));
            refusal.set("act", Py::str("propose-supersession"));
            return Ok(Err(Decision::Answered(refusal)));
        }
        let Some((_, declared)) = crate::turns::definition(rec, kind)? else {
            return fwd("a current Kind disappeared");
        };
        let material = fields.cloned().unwrap_or(Py::None);
        let grounds = match version_grounds(
            rec,
            window,
            kind,
            &declared,
            &material,
            entry,
            body.get("basis"),
        )? {
            Ok(value) => value,
            Err(error) => {
                return Ok(Err(Decision::Answered(dict([
                    ("error", Py::Str(error)),
                    ("entry", Py::str(entry)),
                    ("kind", Py::str(kind)),
                ]))));
            }
        };
        if let Some(Err(error)) = crate::ladder_writes::validate_kind_fields(rec, kind, &material)?
        {
            return Ok(Err(Decision::Answered(dict([
                ("error", Py::Str(error)),
                ("entry", Py::str(entry)),
                ("kind", Py::str(kind)),
            ]))));
        }
        let made = crate::versions::append_entry(
            rec,
            &mut world,
            kind,
            material,
            by,
            Some(UNATTRIBUTED),
            None,
        )?;
        write_version_grounds(rec, &mut world, &made, by, grounds)?;
        made
    };
    for pred in &preds {
        if let Some(mut refusal) =
            crate::entry_governance_writes::replacement_shape_refusal(rec, pred, &replacement)?
        {
            refusal.set("kind", Py::str(kind));
            refusal.set(
                "predecessors",
                Py::List(preds.iter().map(Py::str).collect()),
            );
            return Ok(Err(Decision::Answered(refusal)));
        }
    }
    let mut links = Vec::new();
    for pred in &preds {
        let link = crate::versions::append_link(
            rec,
            &mut world,
            &replacement,
            pred,
            "proposes-to-supersede",
            reason.unwrap_or("proposed as a replacement"),
            by,
            Some(UNATTRIBUTED),
        )?;
        links.push((pred.clone(), link));
    }
    let link_map = Py::Dict(links.iter().map(|(p, l)| (p.clone(), Py::str(l))).collect());
    let act = crate::versions::append_act(
        rec,
        &mut world,
        by,
        "supersession-proposed",
        None,
        None,
        reason,
        None,
        preds
            .iter()
            .map(Py::str)
            .chain(std::iter::once(Py::str(&replacement)))
            .collect(),
        Some(dict([
            ("replacement", Py::str(&replacement)),
            (
                "predecessors",
                Py::List(preds.iter().map(Py::str).collect()),
            ),
            ("links", link_map.clone()),
            ("relation", Py::str("proposes-to-supersede")),
        ])),
    )?;
    rec.forget();
    let kept = Py::Dict(
        preds
            .iter()
            .map(|p| Ok((p.clone(), crate::versions::standing_py(rec, p)?)))
            .collect::<R<Vec<_>>>()?,
    );
    Ok(Ok(Decision::Answered(dict([
        ("entry", Py::str(entry)),
        ("proposed_replacement", Py::str(&replacement)),
        ("kind", Py::str(kind)),
        ("act", Py::str(act)),
        (
            "predecessors",
            Py::List(preds.iter().map(Py::str).collect()),
        ),
        ("relation", Py::str("proposes-to-supersede")),
        ("links", link_map),
        ("standing", crate::versions::standing_py(rec, entry)?),
        (
            "replacement_standing",
            crate::versions::standing_py(rec, &replacement)?,
        ),
        ("kept", kept),
        (
            "ends",
            Py::str(
                "nothing. Every predecessor named here stands exactly as it stood a moment ago, and goes on standing while this waits.",
            ),
        ),
        (
            "reaches",
            Py::str(
                "nobody. It is a candidate: in the record, addressable and arguable, governing nothing.",
            ),
        ),
        (
            "competing",
            Py::str(
                "another proposal may name the same predecessors and both stay readable; nothing here is a queue.",
            ),
        ),
        ("answers_a_request", Py::Bool(false)),
        (
            "not_an_answer",
            Py::str(
                "proposing an alternative is not deciding. Any request to you about this is still open.",
            ),
        ),
    ]))))
}

#[allow(clippy::too_many_arguments)]
fn edit_job(
    rec: &mut Rec<'_, '_>,
    root: &std::path::Path,
    window: &Window,
    entry: &str,
    row: &crate::versions::Row,
    by: &str,
    body: &Py,
    now: f64,
    new_id: &mut dyn FnMut(&str) -> String,
) -> R<Result<Decision, Decision>> {
    // Recorded as given: an edit asks no reason, so it strips none.
    let because = body
        .get("because")
        .and_then(Py::as_str)
        .filter(|said| !said.is_empty());
    let mut fields = body.get("body").cloned();
    let mut basis = body.get("basis");
    if row.def_name.as_deref() == Some("topic") {
        // `Conversations.edit_topic`: only a Topic's name and what it is about, no basis.
        if crate::fluid_commands::conversation_of_topic(rec, entry)?.is_none() {
            return Ok(Err(Decision::Answered(dict([
                ("error", Py::str("no such topic")),
                ("entry", Py::str(entry)),
            ]))));
        }
        let said = match fields.take().filter(Py::truthy) {
            None => Py::Dict(Vec::new()),
            Some(said @ Py::Dict(_)) => said,
            Some(_) => return fwd("a topic body Python diagnoses"),
        };
        let mut kept = Py::Dict(Vec::new());
        if let Some(name) = said.get("name").filter(|name| !matches!(name, Py::None)) {
            let name = match name {
                Py::Str(name) => name.trim_matches(is_py_space),
                name if !name.truthy() => "",
                _ => return fwd("a topic name Python diagnoses"),
            };
            if name.is_empty() {
                return Ok(Err(Decision::Answered(dict([
                    ("error", Py::str("a topic needs a name")),
                    ("entry", Py::str(entry)),
                ]))));
            }
            kept.set("name", Py::str(name));
        }
        if let Some(about) = said.get("about").filter(|about| !matches!(about, Py::None)) {
            kept.set("about", about.clone());
        }
        fields = Some(kept);
        basis = None;
    }
    let mut world = crate::agent_post::World {
        root,
        now,
        new_id,
        offers: None,
    };
    if row.def_name.as_deref() == Some("contribution") {
        return match crate::versions::edit(
            rec,
            &mut world,
            entry,
            by,
            body.get("text").and_then(Py::as_str),
            because,
        )? {
            Ok(answer) => Ok(Ok(Decision::Answered(answer))),
            Err(refusal) => Ok(Err(Decision::Answered(refusal))),
        };
    }
    if !row.is_node() {
        return Ok(Err(Decision::Answered(dict([
            (
                "error",
                Py::str(
                    "only an entry of a Kind can be edited; a definition, an admission or a link is not one",
                ),
            ),
            ("entry", Py::str(entry)),
        ]))));
    }
    if let Some(refusal) = crate::versions::inert_refusal(rec, &[Some(entry)])? {
        return Ok(Err(Decision::Answered(refusal)));
    }
    let kind = row.def_name.as_deref().unwrap_or_default();
    if kind == "conversation" {
        return Ok(Err(Decision::Answered(dict([
            (
                "error",
                Py::str("a conversation is renamed by its own operation, not by editing it"),
            ),
            ("entry", Py::str(entry)),
            ("kind", Py::str(kind)),
        ]))));
    }
    if kind == "participant" {
        return Ok(Err(Decision::Answered(dict([
            (
                "error",
                Py::str(
                    "a participant's name is read from its first entry everywhere it is shown, so editing one is not offered yet",
                ),
            ),
            ("entry", Py::str(entry)),
            ("kind", Py::str(kind)),
        ]))));
    }
    let occurrence = match kind {
        "anchor" => Some(
            "an anchor names a place in one immutable version and is never edited; anchor the new place instead",
        ),
        "reaction" => Some(
            "a reaction is a historical occurrence and is never edited; change it with a new reaction that names it in `changes`, or withdraw it",
        ),
        _ => None,
    };
    if let Some(error) = occurrence {
        return Ok(Err(Decision::Answered(dict([
            ("error", Py::str(error)),
            ("entry", Py::str(entry)),
            ("kind", Py::str(kind)),
        ]))));
    }
    let Some(line) = crate::versions::line_of(rec, entry)? else {
        return fwd("an entry with no lineage");
    };
    let Some(head) = line.versions.last() else {
        return fwd("an entry with empty lineage");
    };
    let head_id = head.id.clone();
    if head_id != entry && !crate::versions::keeps_root_identity(Some(kind)) {
        return Ok(Err(Decision::Answered(dict([
            (
                "error",
                Py::str("a later version replaced this one; edit the current version instead"),
            ),
            ("entry", Py::str(entry)),
            ("current", Py::str(&head_id)),
        ]))));
    }
    let Some(head_body) = mentis_record::pyjson::loads(&head.body_json) else {
        return fwd("an unreadable current body");
    };
    let Some(Py::Dict(changes)) = fields.as_ref() else {
        return Ok(Err(Decision::Answered(dict([
            (
                "error",
                Py::str("an edit gives the new values, in the fields its Kind declares"),
            ),
            ("entry", Py::str(entry)),
            ("kind", Py::str(kind)),
        ]))));
    };
    if changes.is_empty() {
        return Ok(Err(Decision::Answered(dict([
            (
                "error",
                Py::str("an edit gives the new values, in the fields its Kind declares"),
            ),
            ("entry", Py::str(entry)),
            ("kind", Py::str(kind)),
        ]))));
    }
    let mut merged = head_body.clone();
    for (name, value) in changes {
        merged.set(name, value.clone());
    }
    if merged == head_body {
        return Ok(Err(Decision::Answered(dict([
            ("error", Py::str("nothing changed")),
            ("entry", Py::str(entry)),
        ]))));
    }
    let refused = |error: String| {
        Decision::Answered(dict([
            ("error", Py::Str(error)),
            ("entry", Py::str(entry)),
            ("kind", Py::str(kind)),
        ]))
    };
    let Some((_, declared)) = crate::turns::definition(rec, kind)? else {
        return fwd("a current Kind disappeared");
    };
    let grounds = match version_grounds(rec, window, kind, &declared, &merged, &head_id, basis)? {
        Ok(value) => value,
        Err(error) => return Ok(Err(refused(error))),
    };
    if let Some(Err(error)) = crate::ladder_writes::validate_kind_fields(rec, kind, &merged)? {
        return Ok(Err(refused(error)));
    }
    let head_stands = crate::versions::standing_of(rec, &head_id)?.stands;
    let gated = gated(&declared, kind);
    let replacement =
        crate::versions::append_entry(rec, &mut world, kind, merged, by, Some(UNATTRIBUTED), None)?;
    write_version_grounds(rec, &mut world, &replacement, by, grounds)?;
    let reason = because.unwrap_or("edited");
    if gated && head_stands {
        let proposal = crate::versions::append_link(
            rec,
            &mut world,
            &replacement,
            &head_id,
            "proposes-to-supersede",
            reason,
            by,
            Some(UNATTRIBUTED),
        )?;
        let links = Py::Dict(vec![(head_id.clone(), Py::str(&proposal))]);
        let act = crate::versions::append_act(
            rec,
            &mut world,
            by,
            "supersession-proposed",
            None,
            None,
            because,
            None,
            vec![Py::str(&head_id), Py::str(&replacement)],
            Some(dict([
                ("replacement", Py::str(&replacement)),
                ("predecessors", Py::List(vec![Py::str(&head_id)])),
                ("links", links),
                ("relation", Py::str("proposes-to-supersede")),
                ("edit", Py::Bool(true)),
            ])),
        )?;
        rec.forget();
        return Ok(Ok(Decision::Answered(dict([
            ("entry", Py::str(entry)),
            ("edited", Py::str(&head_id)),
            ("version", Py::str(&replacement)),
            ("kind", Py::str(kind)),
            ("act", Py::str(act)),
            ("mode", Py::str("proposed")),
            ("gated", Py::Bool(true)),
            (
                "says",
                Py::str(
                    "Proposed as the new version. The current one still stands until it is approved; approving is the owner's establish-replacement.",
                ),
            ),
            ("standing", crate::versions::standing_py(rec, &head_id)?),
            (
                "version_standing",
                crate::versions::standing_py(rec, &replacement)?,
            ),
            ("versions", crate::versions::history_view(rec, entry)?),
        ]))));
    }
    let established = if !gated && head_stands {
        Some(crate::versions::append_link(
            rec,
            &mut world,
            &replacement,
            &replacement,
            "establishes",
            "the current version of material this Kind does not adjudicate; it records deliberate creation and approves nothing",
            by,
            Some(UNATTRIBUTED),
        )?)
    } else {
        None
    };
    if !matches!(kind, "contribution" | "topic") {
        // WHAT EACH PLACE DECLARES IS CARRIED, not only where (delivery-fix F1).
        let heads = [head_id.clone()];
        let carried = match crate::entry_governance_writes::succession_placements(
            rec,
            &heads,
            &replacement,
        )? {
            Ok(carried) => carried,
            Err(mut refusal) => {
                refusal.set("act", Py::str("edit"));
                return Ok(Err(Decision::Answered(refusal)));
            }
        };
        for placed in &carried {
            crate::versions::append_link_with(
                rec,
                &mut world,
                &replacement,
                &placed.place,
                "scoped-to",
                placed.body("inherited from the version this edits"),
                by,
                Some(UNATTRIBUTED),
            )?;
        }
    }
    let link = crate::versions::append_link(
        rec,
        &mut world,
        &replacement,
        &head_id,
        "supersedes",
        reason,
        by,
        Some(UNATTRIBUTED),
    )?;
    // A Persona's intake designation moves with it; the proposed path above carries nothing,
    // since the old version still stands.
    if let Some(mut refusal) = crate::versions::carry_intake_forward(
        rec,
        &mut world,
        &head_id,
        &replacement,
        by,
        Some(UNATTRIBUTED),
    )? {
        refusal.set("act", Py::str("edit"));
        return Ok(Err(Decision::Answered(refusal)));
    }
    let act = crate::versions::append_act(
        rec,
        &mut world,
        by,
        "material-edited",
        None,
        None,
        because,
        None,
        vec![Py::str(entry), Py::str(&head_id), Py::str(&replacement)],
        Some(dict([
            ("version", Py::str(&replacement)),
            ("replaces", Py::str(&head_id)),
            ("link", Py::str(&link)),
            ("established", Py::opt_str(established.as_deref())),
            ("gated", Py::Bool(gated)),
        ])),
    )?;
    rec.forget();
    Ok(Ok(Decision::Answered(dict([
        ("entry", Py::str(entry)),
        ("edited", Py::str(&head_id)),
        ("version", Py::str(&replacement)),
        ("kind", Py::str(kind)),
        ("act", Py::str(act)),
        (
            "mode",
            Py::str(if gated {
                "replaced-candidate"
            } else {
                "edited"
            }),
        ),
        ("gated", Py::Bool(gated)),
        (
            "says",
            Py::str(if gated {
                "The new version is current. It is a candidate: nothing had approved the old one, and nothing approves this one until somebody establishes it."
            } else {
                "The new version is current; the old one is kept."
            }),
        ),
        ("standing", crate::versions::standing_py(rec, &head_id)?),
        (
            "version_standing",
            crate::versions::standing_py(rec, &replacement)?,
        ),
        ("versions", crate::versions::history_view(rec, entry)?),
    ]))))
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
            Asked::Act { entry, act, body } => {
                act_job(tx, &root, &window, entry, act, body, now, &mut *new_id)
            }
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
    let ran = match rolled_back
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .take()
    {
        Some(decision) => return Ok(decision),
        None => ran?,
    };
    if let Decision::Answered(answer) = &ran {
        reconcile_answered(writer, answer);
    }
    Ok(ran)
}

/// `reconcile_held_by_quietly` for every ask an act answered: a claim of met that ask was holding
/// is reconciled again. The act is already recorded, so a failure here is said and nothing more.
pub(crate) fn reconcile_answered(writer: &Writer, answer: &Py) {
    let Some(answers) = answer.get("answers").and_then(Py::as_list) else {
        return;
    };
    for expectation in answers
        .iter()
        .filter_map(|met| met.get("expectation").and_then(Py::as_str))
    {
        match crate::mars::completion::reconcile_held_by(writer, expectation) {
            Ok(unread) => unread
                .iter()
                .for_each(|why| eprintln!("not reconciled: {why}")),
            Err(why) => eprintln!("{why}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_condition_is_at_most_the_composer_s_limit() {
        let conditional = Py::str("conditional");
        let at = Py::str("w".repeat(CONDITION_LIMIT));
        assert_eq!(
            validate_delivery(Some(&conditional), Some(&at)),
            Ok((Some("conditional"), Some(at.as_str().unwrap())))
        );
        let over = Py::str("é".repeat(CONDITION_LIMIT + 1));
        let refused = validate_delivery(Some(&conditional), Some(&over)).unwrap_err();
        assert!(refused.contains("at most 240 characters"), "{refused}");
        assert_eq!(CONDITION_LIMIT, 240);
    }
}
