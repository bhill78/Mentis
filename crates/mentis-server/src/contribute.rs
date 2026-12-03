//! `contribute` on the Turn-writing core's job (M3/M5): `operational.contribution.contribute` for
//! all four contribution kinds, by a hand-started session (the only scope `permitted` gives
//! it; its acts carry `_session_annotations`, [`crate::turns`]). The Turn in the Brain's Contributions
//! Conversation (the session joined to it first when it isn't yet), a `proposed-work`
//! expectation addressed to the owner and owed by nobody, or a `finding`/`problem` ladder entry
//! resting on the Turn and every held evidence reference, and the `contribution-recorded` act. It
//! stands for nothing and dispatches nobody.
//!
//! A Brain whose Contributions Conversation isn't opened yet gets it opened in the same writer
//! transaction (once per Brain, by the Brain-wide operation key). Held-artifact and byte-range
//! evidence citations are checked natively through
//! [`crate::ladder_writes::check_basis_reference`]. Every refusal is said in Python's words.

use mentis_record::pyjson::{self, Py};
use mentis_record::write::EntryRecord;
use mentis_record::write::opkeys;

use crate::artifacts::{Grant, R, Rec, fwd, text_arg, under_refused};
use crate::leases::{Answer, is_py_space, structured};
use crate::turns::{EXPECTATION, World, act, link, owner, say, who};

const KINDS: [&str; 4] = ["finding", "problem", "observation", "proposed-work"];
const MAX_EVIDENCE: usize = 30;
const MAX_REGARDING: usize = 20;
const ONCE: &str = "contributions-conversation";
const OWNER_KEY: &str = "brain";
const CONVERSATION_NAME: &str = "Contributions";
const CONVERSATION_ABOUT: &str = concat!(
    "Contributions from independently launched agents: ",
    "findings, problems, observations and proposed work, ",
    "attributed and not standing. Nothing here is ",
    "established or dispatched; the owner adopts or carries ",
    "what they choose."
);
const PARTICIPATES_IN: &str = "participates-in";
const EXTRACTED_FROM: &str = "extracted-from";
const DERIVED_FROM: &str = "derived-from";
const PRODUCED: &str = "produced";
const RECOVERY: &str = "contribute(kind=finding | problem | observation | proposed-work, text, \
     evidence=[...], regarding=[...], authorized_by)";
/// `_session_annotations`' recovery.
pub(crate) const AUTHORIZED_BY_SHAPE: &str = "authorized_by = {\"source\": \"owner-in-chat\" | \
     \"request\" | \"none\", \"note\": \"<what the owner said>\", \"request\": <request id or null>}";
const SOURCES: [&str; 3] = ["owner-in-chat", "request", "none"];
const NOTE: &str = "kept as an attributed contribution in Contributions; it does not stand and \
     nothing was dispatched. Only the owner adopts or carries it";
const PROPOSED_NOTE: &str = "kept as proposed work: owed, carried by nobody, and addressed to the \
     owner, who decides whether anybody takes it on. Nothing was dispatched";

fn py_strip(s: &str) -> &str {
    s.trim_matches(is_py_space)
}

/// `session_identity.authorization(value, under=...)`: what is stored, `None` for nothing said,
/// or the `ValueError`'s words.
pub(crate) fn authorization(
    value: Option<&Py>,
    under: Option<&str>,
) -> R<Result<Option<Py>, String>> {
    let empty = Py::Dict(Vec::new());
    let value = match value {
        None | Some(Py::None) => &empty,
        Some(v) => v,
    };
    let owned;
    let value = match value {
        Py::Dict(items) if items.is_empty() => {
            return Ok(Ok(under.map(|u| {
                pyjson::dict([
                    ("source", Py::str("request")),
                    ("note", Py::str("")),
                    ("request", Py::str(u)),
                ])
            })));
        }
        Py::Str(s) => {
            owned = pyjson::dict([("source", Py::str("owner-in-chat")), ("note", Py::str(s))]);
            &owned
        }
        Py::Dict(_) => value,
        _ => return Ok(Err("authorized_by is {source, note, request}".into())),
    };
    let source = match value.get("source") {
        Some(Py::Str(s)) => py_strip(s).to_owned(),
        Some(v) if v.truthy() => String::new(),
        _ => String::new(),
    };
    if !SOURCES.contains(&source.as_str()) {
        return Ok(Err(format!(
            "authorized_by.source is one of {}",
            SOURCES.join(", ")
        )));
    }
    let note = match value.get("note") {
        None | Some(Py::None) => String::new(),
        Some(Py::Str(s)) => s.clone(),
        Some(_) => return Ok(Err("authorized_by.note is text".into())),
    };
    let request = match value.get("request") {
        None | Some(Py::None) => String::new(),
        Some(Py::Str(s)) => py_strip(s).to_owned(),
        Some(_) => return Ok(Err("authorized_by.request is a request's reference".into())),
    };
    let request = if request.is_empty() {
        (source == "request")
            .then(|| under.map(str::to_owned))
            .flatten()
    } else {
        Some(request)
    };
    if source == "request" && request.is_none() {
        return Ok(Err("authorized_by.source 'request' names the request in \
                       authorized_by.request, or is carried `under` it"
            .into()));
    }
    Ok(Ok(Some(pyjson::dict([
        ("source", Py::str(&source)),
        (
            "note",
            Py::str(py_strip(&note).chars().take(2000).collect::<String>()),
        ),
        ("request", Py::opt_str(request.as_deref())),
    ]))))
}

/// `_strings(value, what, limit)`.
fn strings(value: Option<&Py>, what: &str, limit: usize) -> Result<Vec<String>, String> {
    let items: Vec<Py> = match value {
        None | Some(Py::None) => return Ok(Vec::new()),
        Some(Py::Str(s)) => vec![Py::str(s)],
        Some(Py::List(items)) => items.clone(),
        Some(_) => return Err(format!("{what} is a list of strings")),
    };
    let mut out: Vec<String> = Vec::new();
    for v in &items {
        let Some(s) = v.as_str() else {
            return Err(format!("{what} is a list of strings"));
        };
        let s = py_strip(s);
        if !s.is_empty() {
            out.push(s.to_owned());
        }
    }
    if out.len() > limit {
        return Err(format!("{what} names at most {limit}"));
    }
    let mut seen: Vec<String> = Vec::new();
    for s in out {
        if !seen.contains(&s) {
            seen.push(s);
        }
    }
    Ok(seen)
}

/// `cv.alias(participant)`: its current alias, or the reference itself.
pub(crate) fn alias(rec: &mut Rec<'_, '_>, participant: &str) -> R<String> {
    let Some(e) = rec.entry(participant)? else {
        return Ok(participant.to_owned());
    };
    if e.family.as_deref() != Some("entry") || e.def_name.as_deref() != Some("participant") {
        return Ok(participant.to_owned());
    }
    let body = rec.presented_body(participant)?.unwrap_or(e.body);
    Ok(match body.get("alias") {
        Some(Py::Str(a)) if !a.is_empty() => a.clone(),
        _ => participant.to_owned(),
    })
}

/// The Brain's Contributions Conversation, when it is opened already.
fn contributions(rec: &mut Rec<'_, '_>) -> R<Option<String>> {
    let reference = opkeys::key_ref(OWNER_KEY, ONCE);
    let Some(prior) = opkeys::find(&mut rec.tx, &reference, ONCE)? else {
        return Ok(None);
    };
    let Some(Py::Str(cid)) = prior
        .get("result")
        .and_then(|r| r.get("conversation"))
        .cloned()
    else {
        return Ok(None);
    };
    let is = rec.entry(&cid)?.is_some_and(|e| {
        e.family.as_deref() == Some("entry") && e.def_name.as_deref() == Some("conversation")
    });
    Ok(is.then_some(cid))
}

/// `contributions_conversation`'s once-per-Brain creation, inside the caller's writer transaction
/// (so two first contributions cannot open two: the writer is single, and `contributions` is asked
/// first in the same transaction): the established Conversation, the owner joined, the Brain-wide
/// operation key remembered, and the `conversation-opened` act.
fn open_contributions(
    rec: &mut Rec<'_, '_>,
    world: &mut World<'_>,
    actor: &str,
    written_by: &Option<String>,
    owner: Option<&str>,
) -> R<String> {
    let Some((version, _)) = crate::turns::definition(rec, "conversation")? else {
        return fwd("a Brain without the Conversation Kind");
    };
    let cid = (world.new_id)("ent");
    rec.tx.append_entry(&EntryRecord {
        id: cid.clone(),
        family: "entry".into(),
        def_name: Some("conversation".into()),
        def_version: Some(version),
        body: pyjson::dict([
            ("name", Py::str(CONVERSATION_NAME)),
            ("about", Py::str(CONVERSATION_ABOUT)),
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
    link(rec, world, &cid, &cid, "establishes", "created directly", actor, written_by)?;
    if let Some(owner) = owner {
        link(rec, world, owner, &cid, PARTICIPATES_IN, "takes part", actor, written_by)?;
    }
    let request = pyjson::dict([
        ("route", Py::str("contributions")),
        ("name", Py::str(CONVERSATION_NAME)),
    ]);
    let key = opkeys::key_ref(OWNER_KEY, ONCE);
    act(
        rec,
        world,
        actor,
        opkeys::KEYED,
        Some(&cid),
        None,
        None,
        Py::None,
        Some(&key),
        // `remember`: the result's values that are record ids.
        if cid.starts_with("ent-") { vec![Py::str(&cid)] } else { Vec::new() },
        pyjson::dict([
            ("op", Py::str(ONCE)),
            ("digest", Py::str(opkeys::digest(&request))),
            ("result", pyjson::dict([("conversation", Py::str(&cid))])),
        ]),
    )?;
    act(
        rec,
        world,
        actor,
        "conversation-opened",
        Some(&cid),
        None,
        None,
        Py::None,
        None,
        Vec::new(),
        pyjson::dict([("contributions", Py::Bool(true))]),
    )?;
    Ok(cid)
}

fn refused(why: String) -> Answer {
    structured("contribute", "validation", why, vec![RECOVERY.into()], None)
}

/// A ladder link. Unlike a Conversation link, its body carries the citation (`null` for a plain
/// held reference), exactly as `ladder_writes.write_grounds` records it.
#[allow(clippy::too_many_arguments)]
pub(crate) fn ladder_link(
    rec: &mut Rec<'_, '_>,
    world: &mut World<'_>,
    from: &str,
    to: &str,
    relation: &str,
    body: Py,
    actor: &str,
    written_by: &Option<String>,
) -> R<String> {
    ladder_link_at(rec, world.now, world.new_id, from, to, relation, body, actor, written_by)
}

/// [`ladder_link`] for owner-side writers which have a clock and id source but no worker world.
#[allow(clippy::too_many_arguments)]
pub(crate) fn ladder_link_at(
    rec: &mut Rec<'_, '_>, now: f64, new_id: &mut dyn FnMut(&str) -> String,
    from: &str, to: &str, relation: &str, body: Py, actor: &str,
    written_by: &Option<String>,
) -> R<String> {
    let Some(version) = rec.relation_version(relation)? else {
        return fwd("a ladder relation the record doesn't define");
    };
    let id = new_id("ent");
    rec.tx.append_entry(&EntryRecord {
        id: id.clone(),
        family: "entry".into(),
        def_name: Some(relation.into()),
        def_version: Some(version),
        body,
        attributed_to: actor.into(),
        written_by: written_by.clone(),
        recorded_at: now,
        origin: None,
        link_from: Some(from.into()),
        link_to: Some(to.into()),
        link_relation: Some(relation.into()),
        link_relation_version: Some(version),
    })?;
    Ok(id)
}

/// `ladder_writes.record` for contribution material. The fixed finding/problem bodies exercise
/// only the generic ladder path: one entry, its checked basis, the material act and `produced`.
#[allow(clippy::too_many_arguments)]
fn material(
    rec: &mut Rec<'_, '_>,
    grant: &Grant,
    world: &mut World<'_>,
    kind: &str,
    text: &str,
    turn: &str,
    evidence: &[String],
    actor: &str,
    written_by: &Option<String>,
    conversation: &str,
    carried: Option<&str>,
) -> R<(String, Vec<String>, String, bool)> {
    let Some((version, declared)) = crate::turns::definition(rec, kind)? else {
        return fwd("a material Kind the record doesn't define");
    };
    if !matches!(
        declared.get("knowing").and_then(Py::as_str),
        Some("that" | "how")
    ) {
        return fwd("a material Kind whose ladder declaration differs");
    }
    // `_held_basis(corpus, evidence)` then `list(dict.fromkeys([turn] + held))`: checked via the
    // shared `basis_reference` helper before writing the entry; refused evidence items stay in the
    // Turn text and act detail and are silently skipped as basis links, matching Python.
    let mut seen_refs = vec![turn.to_owned()];
    let mut basis = vec![crate::ladder_writes::CheckedBasis {
        base: turn.to_owned(),
        extracted: true,
        cite: None,
    }];
    for reference in evidence {
        if seen_refs.iter().any(|seen| seen == reference) {
            continue;
        }
        if let Ok(checked) = crate::ladder_writes::check_basis_reference(rec, world.window, reference)? {
            seen_refs.push(reference.clone());
            basis.push(checked);
        }
    }
    let entry = (world.new_id)("ent");
    rec.tx.append_entry(&EntryRecord {
        id: entry.clone(),
        family: "entry".into(),
        def_name: Some(kind.into()),
        def_version: Some(version),
        body: pyjson::dict([("text", Py::str(text))]),
        attributed_to: actor.into(),
        written_by: written_by.clone(),
        recorded_at: world.now,
        origin: None,
        link_from: None,
        link_to: None,
        link_relation: None,
        link_relation_version: None,
    })?;
    let mut links = Vec::new();
    for item in basis {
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
            actor,
            written_by,
        )?);
    }
    let recorded = act(
        rec,
        world,
        actor,
        "material-recorded",
        Some(conversation),
        Some(turn),
        Some((&grant.execution, &grant.runtime)),
        Py::None,
        carried,
        vec![Py::str(&entry)],
        pyjson::dict([
            ("kind", Py::str(kind)),
            ("links", Py::List(links.iter().map(Py::str).collect())),
            ("persona", Py::opt_str(grant.persona.as_deref())),
        ]),
    )?;
    let produced = match rec.relation_version(PRODUCED)? {
        Some(_) => {
            ladder_link(
                rec,
                world,
                &recorded,
                &entry,
                PRODUCED,
                Py::Dict(Vec::new()),
                actor,
                written_by,
            )?;
            true
        }
        None => false,
    };
    Ok((entry, links, recorded, produced))
}

/// The `contribute` branch.
pub(crate) fn contribute(
    rec: &mut Rec<'_, '_>,
    grant: &Grant,
    args: &Py,
    world: &mut World<'_>,
) -> R<Answer> {
    let mut w = who(grant)?;
    let session = grant.scope == "manual-session";
    // The request a session names in `under` is the work this contribution comes out of.
    let mut under = None;
    if session {
        match crate::session_work::carried(rec, args, "contribute", &w.actor)? {
            Ok(Some((carried, conversation))) => {
                w.parent = Some(carried.clone());
                w.here = conversation;
                under = Some(carried);
            }
            Ok(None) => {}
            Err(refusal) => return Ok(refusal),
        }
    } else if let Some(refused) = under_refused(args, "contribute")? {
        return Ok(refused);
    }
    let said = match authorization(args.get("authorized_by"), under.as_deref())? {
        Ok(said) => said,
        Err(why) => return Ok(refused(why)),
    };
    let kind = text_arg(args, "kind")?;
    if !KINDS.contains(&kind.as_str()) {
        return Ok(refused(format!("kind is one of {}", KINDS.join(", "))));
    }
    let text = text_arg(args, "text")?;
    if text.is_empty() {
        return Ok(refused(
            "a contribution needs its text: what was found, what is wrong, what was seen or \
             what work is proposed"
                .into(),
        ));
    }
    let evidence = match strings(args.get("evidence"), "evidence", MAX_EVIDENCE) {
        Ok(e) => e,
        Err(why) => return Ok(refused(why)),
    };
    let regarding = match strings(args.get("regarding"), "regarding", MAX_REGARDING) {
        Ok(r) => r,
        Err(why) => return Ok(refused(why)),
    };
    for reference in &regarding {
        if rec.act(Some(reference))?.is_none() && rec.entry(reference)?.is_none() {
            return Ok(refused(format!(
                "regarding names {}, which this record does not hold",
                crate::artifacts::repr(reference)?
            )));
        }
    }
    // What the `regards` links refuse (an act that is no expectation or claim) is refused with
    // nothing written, as Python's transaction rolls the contribution back.
    let named = Py::List(regarding.iter().map(Py::str).collect());
    if let Err(why) = crate::regarding::check_regarding(rec, Some(&named))? {
        return Ok(refused(why));
    }
    let alias = alias(rec, &w.actor)?;
    let word = match kind.as_str() {
        "finding" => "Finding",
        "problem" => "Problem",
        "proposed-work" => "Proposed work",
        _ => "Observation",
    };
    let mut lines = vec![
        format!("**{word}** \u{2014} contributed by {alias}"),
        text.clone(),
    ];
    if !evidence.is_empty() {
        let listed: Vec<String> = evidence.iter().map(|e| format!("- {e}")).collect();
        lines.push(format!("Evidence:\n{}", listed.join("\n")));
    }
    if !regarding.is_empty() {
        lines.push(format!("Regarding: {}", regarding.join(", ")));
    }
    if let Some(a) = &said {
        let source = a.get("source").and_then(Py::as_str).unwrap_or("");
        let mut words = match source {
            "owner-in-chat" => "the owner, in the chat that started this session",
            "request" => "a recorded request",
            "none" => "nobody",
            _ => "unstated",
        }
        .to_owned();
        if let Some(Py::Str(r)) = a.get("request").filter(|r| r.truthy()) {
            words.push_str(&format!(" ({r})"));
        }
        if let Some(Py::Str(n)) = a.get("note").filter(|n| n.truthy()) {
            words.push_str(&format!(": {n}"));
        }
        lines.push(format!("Authorized by {words}; executed by {alias}."));
    }
    lines.push(
        "Not established and not dispatched: the owner adopts or carries what they choose.".into(),
    );
    let owner = owner(rec)?;
    let cid = match contributions(rec)? {
        Some(cid) => cid,
        None => open_contributions(rec, world, &w.actor, &w.wrote, owner.as_deref())?,
    };
    let joined = rec
        .links_to(&cid, PARTICIPATES_IN)?
        .iter()
        .any(|(_, from)| from.as_deref() == Some(w.actor.as_str()));
    if !joined {
        link(
            rec,
            world,
            &w.actor,
            &cid,
            PARTICIPATES_IN,
            "takes part",
            &w.actor,
            &w.wrote,
        )?;
    }
    let proposing = kind == "proposed-work";
    let addressed: Vec<Py> = match (&owner, proposing) {
        (Some(o), true) => vec![Py::str(o)],
        _ => Vec::new(),
    };
    let parts = vec![pyjson::dict([
        ("type", Py::str("text")),
        ("text", Py::str(lines.join("\n\n"))),
    ])];
    let turn = say(rec, world, &cid, &w.actor, parts, None, &w.wrote, addressed)?;
    let evidence_py = Py::List(evidence.iter().map(Py::str).collect());
    let material = if matches!(kind.as_str(), "finding" | "problem") {
        Some(material(
            rec, grant, world, &kind, &text, &turn, &evidence, &w.actor, &w.wrote, &cid,
            w.parent.as_deref(),
        )?)
    } else {
        None
    };
    let mut proposed = None;
    if proposing {
        let mut detail = pyjson::dict([
            ("expects", Py::str("result")),
            ("proposed_work", Py::Bool(true)),
            ("contribution", Py::Bool(true)),
            ("addressed_to", Py::opt_str(owner.as_deref())),
            ("proposed_by", Py::str(&w.actor)),
        ]);
        if !evidence.is_empty() {
            detail.set("evidence", evidence_py.clone());
        }
        if !regarding.is_empty() {
            detail.set("regarding", named.clone());
        }
        proposed = Some(act(
            rec,
            world,
            &w.actor,
            EXPECTATION,
            Some(&cid),
            Some(&turn),
            None,
            Py::str(&text),
            None,
            Vec::new(),
            detail,
        )?);
    }
    let mut about = vec![Py::str(&turn)];
    if let Some((entry, _, _, _)) = &material {
        about.push(Py::str(entry));
    }
    if let Some(p) = &proposed {
        about.push(Py::str(p));
    }
    let mut detail = pyjson::dict([
        ("kind", Py::str(&kind)),
        ("evidence", evidence_py),
        ("regarding", named.clone()),
        ("stands", Py::Bool(false)),
        (
            "material",
            material
                .as_ref()
                .map_or(Py::None, |(entry, _, _, _)| Py::str(entry)),
        ),
        ("proposed", Py::opt_str(proposed.as_deref())),
        (
            "addressed_to",
            if proposing {
                Py::opt_str(owner.as_deref())
            } else {
                Py::None
            },
        ),
    ]);
    if let Some(a) = &said {
        detail.set("authorized_by", a.clone());
    }
    let recorded = act(
        rec,
        world,
        &w.actor,
        "contribution-recorded",
        Some(&cid),
        Some(&turn),
        Some((&grant.execution, &grant.runtime)),
        Py::str(format!("{kind} contributed by a hand-started session")),
        w.parent.as_deref(),
        about,
        detail,
    )?;
    let linked =
        crate::regarding::link_regarding(rec, world, &recorded, &regarding, &w.actor, &None)?;
    let mut body = pyjson::dict([
        ("ok", Py::Bool(true)),
        ("kind", Py::str(&kind)),
        ("conversation", Py::str(&cid)),
        ("turn", Py::str(&turn)),
        ("recorded", Py::str(&recorded)),
        ("stands", Py::Bool(false)),
        ("dispatched", Py::Bool(false)),
        (
            "material",
            material
                .as_ref()
                .map_or(Py::None, |(entry, _, _, _)| Py::str(entry)),
        ),
        ("regarding", named),
        ("regards_links", Py::List(linked.iter().map(Py::str).collect())),
        ("note", Py::str(NOTE)),
    ]);
    if let Some(p) = proposed {
        body.set("expectation", Py::str(p));
        body.set("assigned", Py::None);
        body.set("addressed_to", Py::opt_str(owner.as_deref()));
        body.set("note", Py::str(PROPOSED_NOTE));
    }
    Ok(Answer { status: 200, body })
}
