//! `contribute` on the Turn-writing core's job (M3): `operational.contribution.contribute` for an
//! `observation` or `proposed-work`, by a hand-started session (the only scope `permitted` gives
//! it; its acts carry `_session_annotations`, [`crate::turns`]). The Turn in the Brain's Contributions
//! Conversation (the session joined to it first when it isn't yet), a `proposed-work`
//! expectation addressed to the owner and owed by nobody, and the `contribution-recorded` act.
//! It stands for nothing and dispatches nobody.
//!
//! **Forwarded before anything is written:** a `finding` or `problem` (governed material,
//! `ladder_writes.record`: M5), `regarding` (`link_regarding`), a session's `under`
//! (`_session_carries`), and a Brain whose Contributions Conversation isn't opened yet (opening it
//! is once per Brain). Every refusal is said in Python's words.

use mentis_record::pyjson::{self, Py};
use mentis_record::write::opkeys;

use crate::artifacts::{Grant, R, Rec, fwd, text_arg, under_refused};
use crate::leases::{Answer, is_py_space, structured};
use crate::turns::{EXPECTATION, World, act, link, owner, say, who};

const KINDS: [&str; 4] = ["finding", "problem", "observation", "proposed-work"];
const MAX_EVIDENCE: usize = 30;
const MAX_REGARDING: usize = 20;
const ONCE: &str = "contributions-conversation";
const OWNER_KEY: &str = "brain";
const PARTICIPATES_IN: &str = "participates-in";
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
    let Some(prior) = opkeys::find(rec.tx, &reference, ONCE)? else {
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

fn refused(why: String) -> Answer {
    structured("contribute", "validation", why, vec![RECOVERY.into()], None)
}

/// The `contribute` branch.
pub(crate) fn contribute(
    rec: &mut Rec<'_, '_>,
    grant: &Grant,
    args: &Py,
    world: &mut World<'_>,
) -> R<Answer> {
    let w = who(grant)?;
    let session = grant.scope == "manual-session";
    if session {
        if !text_arg(args, "under")?.is_empty() {
            return fwd("a session's `under` (_session_carries)");
        }
    } else if let Some(refused) = under_refused(args, "contribute")? {
        return Ok(refused);
    }
    let said = match authorization(args.get("authorized_by"), None)? {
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
    if !regarding.is_empty() {
        return fwd("`regarding` (held references and link_regarding)");
    }
    if matches!(kind.as_str(), "finding" | "problem") {
        return fwd("a finding or problem (governed material, ladder_writes)");
    }
    let alias = alias(rec, &w.actor)?;
    let word = if kind == "proposed-work" {
        "Proposed work"
    } else {
        "Observation"
    };
    let mut lines = vec![
        format!("**{word}** \u{2014} contributed by {alias}"),
        text.clone(),
    ];
    if !evidence.is_empty() {
        let listed: Vec<String> = evidence.iter().map(|e| format!("- {e}")).collect();
        lines.push(format!("Evidence:\n{}", listed.join("\n")));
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
    let Some(cid) = contributions(rec)? else {
        return fwd("no Contributions Conversation yet (opened once per Brain)");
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
    if let Some(p) = &proposed {
        about.push(Py::str(p));
    }
    let mut detail = pyjson::dict([
        ("kind", Py::str(&kind)),
        ("evidence", evidence_py),
        ("regarding", Py::List(Vec::new())),
        ("stands", Py::Bool(false)),
        ("material", Py::None),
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
    let mut body = pyjson::dict([
        ("ok", Py::Bool(true)),
        ("kind", Py::str(&kind)),
        ("conversation", Py::str(&cid)),
        ("turn", Py::str(&turn)),
        ("recorded", Py::str(&recorded)),
        ("stands", Py::Bool(false)),
        ("dispatched", Py::Bool(false)),
        ("material", Py::None),
        ("regarding", Py::List(Vec::new())),
        ("regards_links", Py::List(Vec::new())),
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
