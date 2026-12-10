//! A post addressed to nobody (`ask-mentis`): what the author may say of it
//! (`ask_mentis_permissions`), the one piece of open work the record hands a reply straight to
//! (`follow_up_target`), and who carries it otherwise (`intake_carrier`).

use mentis_record::pyjson::{Py, dict};
use mentis_record::Flow;

use crate::artifacts::{R, Rec, fwd, py_repr, standings, text_col};
use crate::session_work::{assigned_carrier, parked_over};

/// `posting.ASK_MENTIS`.
pub(crate) const ACTION: &str = "ask-mentis";
/// `posting.INTAKE_REQUIRES`: what carrying a request addressed to nobody needs of a runtime.
const REQUIRES: [&str; 1] = ["call_mentis_tools"];
const PARTICIPATES_IN: &str = "participates-in";

const DESIGNATIONS: &str = "SELECT id, link_from, link_to, recorded_at FROM entry \
    WHERE def_name = 'carries-intake' AND link_relation = 'carries-intake' ORDER BY seq";

pub const STATEMENTS: [&str; 1] = [DESIGNATIONS];

/// The permissions the author said of the request, as the request records them, in order.
/// `Err` is Python's refusal words.
pub(crate) fn permissions(raw: &Py) -> R<Result<Vec<(&'static str, Py)>, String>> {
    let Py::Dict(items) = raw else {
        return Ok(Err(
            "ask_mentis is an object of consent, coordinate and follow_up".into(),
        ));
    };
    let mut unknown: Vec<&str> = items
        .iter()
        .map(|(key, _)| key.as_str())
        .filter(|key| !["consent", "coordinate", "follow_up", "reach"].contains(key))
        .collect();
    if !unknown.is_empty() {
        unknown.sort_unstable();
        return Ok(Err(format!(
            "unknown ask_mentis fields: {}",
            py_repr(&Py::List(unknown.into_iter().map(Py::str).collect()))?
        )));
    }
    let mut out = Vec::new();
    if let Some(reach) = raw.get("reach") {
        if reach.as_str() != Some("work") {
            return Ok(Err(
                "ask_mentis reach can only narrow artifacts to work".into()
            ));
        }
        out.push(("reach", Py::str("work")));
    }
    if let Some(coordinate) = raw.get("coordinate") {
        let Py::Bool(coordinate) = coordinate else {
            return Ok(Err(
                "ask_mentis coordinate is true or false, or absent".into()
            ));
        };
        out.push(("coordinate", Py::Bool(*coordinate)));
    }
    if let Some(consent) = raw.get("consent") {
        if let Py::Dict(said) = consent
            && said
                .iter()
                .any(|(key, _)| !["mode", "workspaces", "categories"].contains(&key.as_str()))
        {
            return Ok(Err(
                "ask_mentis consent fields are mode, workspaces and categories".into(),
            ));
        }
        // Refused here rather than handed to Python for its wording: the consent path is native
        // only (execution simplification, 2026-12-10).
        let Ok(Some(consent)) = mentis_ops::consent::stated(consent) else {
            return Ok(Err(
                "consent is not valid: name a mode (ask, task, deny, all), absolute workspaces outside Mentis's own data, and known categories".into(),
            ));
        };
        out.push(("consent", consent));
    }
    if let Some(follow_up) = raw.get("follow_up") {
        if let Py::Dict(said) = follow_up
            && said.iter().any(|(key, _)| key != "depth")
        {
            return Ok(Err("ask_mentis follow_up object carries only depth".into()));
        }
        // Absent and null are "ask".
        let said = match follow_up {
            Py::None => Py::str("ask"),
            other => other.clone(),
        };
        match crate::agent_post::follow_up_value(&said) {
            Ok(value) => out.push(("follow_up", value)),
            Err(words) => return Ok(Err(words.into())),
        }
    }
    Ok(Ok(out))
}

/// `follow_up_target`: the one piece of open work the record hands this reply straight to, with
/// its carrier. `requests` are the replied-to post's (`in_reply_to`).
pub(crate) fn follow_up_target(
    rec: &mut Rec<'_, '_>,
    requests: &[Py],
    conversation: &str,
    author: &str,
) -> R<Option<(String, String)>> {
    let mut kept: Vec<(String, String)> = Vec::new();
    for request in requests {
        let Some(request) = request.as_str() else {
            return fwd("a replied-to request that isn't an id");
        };
        if kept.iter().any(|(held, _)| held == request) {
            continue;
        }
        let Some(a) = rec.expectation(Some(request))? else {
            continue;
        };
        if a.caused_by.as_deref().is_some_and(|c| !c.is_empty())
            || a.conversation.as_deref() != Some(conversation)
            || a.actor.as_deref() != Some(author)
            || matches!(
                a.detail_get("expects")?.and_then(Py::as_str),
                Some("decision" | "input")
            )
        {
            continue;
        }
        // Met or withdrawn, either is an `expectation-met` under it.
        if crate::outcomes::own_acts(rec, request)?
            .iter()
            .any(|act| act.is("expectation-met"))
        {
            continue;
        }
        let Some(carrier) = assigned_carrier(rec, &a)?.0.filter(|c| !c.is_empty()) else {
            continue;
        };
        if parked_over(rec, request)?.is_some() {
            continue;
        }
        kept.push((request.to_owned(), carrier));
    }
    Ok(if kept.len() == 1 { kept.pop() } else { None })
}

/// `intake_carrier()`: who carries a request addressed to nobody, or why nobody does.
pub(crate) enum Designated {
    Carries {
        designation: String,
        participant: String,
        persona: String,
    },
    Nobody {
        reason: &'static str,
        detail: String,
        candidates: Vec<String>,
    },
}

pub(crate) fn designated(rec: &mut Rec<'_, '_>) -> R<Designated> {
    let mut links = Vec::new();
    rec.tx.query(DESIGNATIONS, &[], &mut |row| {
        let at = match row.value(3)? {
            mentis_record::Value::Real(at) => at,
            mentis_record::Value::Integer(at) => at as f64,
            _ => 0.0,
        };
        links.push((
            text_col(row, 0)?.unwrap_or_default(),
            text_col(row, 1)?.unwrap_or_default(),
            text_col(row, 2)?.unwrap_or_default(),
            at,
        ));
        Ok(Flow::Continue)
    })?;
    links.sort_by(|a, b| a.3.total_cmp(&b.3));
    let written = links.len();
    let ids: Vec<String> = links.iter().map(|link| link.0.clone()).collect();
    let standing = standings(rec, &ids)?;
    links.retain(|link| standing.get(&link.0).is_some_and(|s| s.0));
    if links.len() > 1 {
        return Ok(Designated::Nobody {
            reason: "more than one in force",
            detail: "several designations stand at once; which one applies is a decision only a \
                     person can make"
                .into(),
            candidates: links.into_iter().map(|link| link.0).collect(),
        });
    }
    let Some((designation, participant, persona, _)) = links.pop() else {
        return Ok(Designated::Nobody {
            reason: "none in force",
            detail: if written > 0 {
                format!("{written} designation(s) written, none standing")
            } else {
                "no Participant is designated to carry requests addressed to nobody in this Brain"
                    .into()
            },
            candidates: Vec::new(),
        });
    };
    let stands = standings(rec, std::slice::from_ref(&persona))?
        .get(&persona)
        .is_some_and(|s| s.0);
    if !stands {
        return Ok(Designated::Nobody {
            reason: "persona does not stand",
            detail: "the designated Persona is not established, or has been superseded, so the \
                     designation cannot be honoured as it was made"
                .into(),
            candidates: vec![designation],
        });
    }
    Ok(Designated::Carries {
        designation,
        participant,
        persona,
    })
}

/// Whether the Participant already takes part (`cv.participants`).
pub(crate) fn takes_part(
    rec: &mut Rec<'_, '_>,
    participant: &str,
    conversation: &str,
) -> R<bool> {
    Ok(rec
        .links_to(conversation, PARTICIPATES_IN)?
        .iter()
        .any(|(_, from)| from.as_deref() == Some(participant)))
}

/// The requirements the request records: what carrying it needs.
pub(crate) fn requires() -> Py {
    Py::List(REQUIRES.iter().map(|r| Py::str(*r)).collect())
}

/// The `assignment-unresolved` act's detail.
pub(crate) fn unresolved_detail(reason: &str, candidates: &[String]) -> Py {
    dict([
        ("reason", Py::str(reason)),
        (
            "candidates",
            Py::List(candidates.iter().map(Py::str).collect()),
        ),
    ])
}
