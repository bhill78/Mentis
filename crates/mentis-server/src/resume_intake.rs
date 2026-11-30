//! `resume_intake` on the M2 writer (`web.resume_intake`): a coordinating run carries a request
//! intake could not assign when it was asked, as itself. The same expectation, Turn, author and
//! requirements; nothing is written again and nothing is asked again.
//!
//! What it adds, in one keyed transaction: a `work-resumed` act by the resuming Participant
//! citing the `assignment-unresolved` act, then the assignment (the requester's, as at intake,
//! naming the resumption) and the request's authority. The door is handed the request's dispatch,
//! which native admission reads as a first run (`mars/admission.rs`).
//!
//! Idempotent by the record, not by a key: a resumed request is assigned, and an assigned request
//! is refused. Nothing is chosen by the caller except which request: the carrier and Persona are
//! the designation in force.
//!
//! Forwarded, with nothing written: a hand-started session, `"all"`, a request Fluid routed or in
//! a Magnet's Conversation (its acceptance is read by Python), and a Turn that was deleted.

use mentis_record::pyjson::{self, Py};

use crate::agent_post_intake::{self as intake, Designated};
use crate::artifacts::{Grant, R, Rec, fwd, text_arg};
use crate::leases::Answer;
use crate::turns::{World, act, admitted, link, who};

const UNRESOLVED: &str = "assignment-unresolved";
const ROUTED: &str = "agent-request-routed";
const REPLIES_TO: &str = "replies-to";

fn opt(text: &Option<String>) -> Py {
    Py::opt_str(text.as_deref())
}

/// What is answered when nothing is resumed: `{"error", "expectation", "resumed": false, ..}`.
fn not_resumed(why: &str, expectation: Option<&str>, more: Vec<(&str, Py)>) -> Answer {
    let mut body = pyjson::dict([("error", Py::str(why))]);
    if let Some(expectation) = expectation {
        body.set("expectation", Py::str(expectation));
    }
    body.set("resumed", Py::Bool(false));
    for (key, value) in more {
        body.set(key, value);
    }
    body.set("dispatches", Py::List(Vec::new()));
    Answer { status: 200, body }
}

pub(crate) fn resume_intake(
    rec: &mut Rec<'_, '_>,
    grant: &Grant,
    args: &Py,
    world: &mut World<'_>,
) -> R<Answer> {
    if !admitted(rec, grant, "resume_intake")? {
        return fwd("resume_intake not admitted by the authority in force");
    }
    if grant.scope == crate::session_grant::SESSION_SCOPE {
        return fwd("a hand-started session's resumption of intake");
    }
    let w = who(grant)?;
    // Coordinating: the request resumed is not the one this run carries. `permitted` holds this
    // op only for a request granted `coordinate`, as the authority in force reads it, so a run
    // admitted here coordinates (Python's own `may_coordinate` refusal is unreachable past it).
    let which = text_arg(args, "expectation")?;
    if which == "all" {
        return fwd("every request intake left unassigned, which Python lists");
    }
    if which.is_empty() {
        return Ok(not_resumed("name an expectation, or \"all\"", None, Vec::new()));
    }
    let (designation, carrier, persona) = match intake::designated(rec)? {
        Designated::Nobody { reason, detail, .. } => {
            return Ok(Answer {
                status: 200,
                body: pyjson::dict([
                    (
                        "error",
                        Py::str(
                            "the intake designation does not resolve, so there is nobody to \
                             carry it",
                        ),
                    ),
                    ("reason", Py::str(reason)),
                    ("why_not", Py::str(detail)),
                    ("resumed", Py::Bool(false)),
                    ("dispatches", Py::List(Vec::new())),
                ]),
            });
        }
        Designated::Carries {
            designation,
            participant,
            persona,
        } => (designation, participant, persona),
    };
    let no = |why: &str, more: Vec<(&str, Py)>| Ok(not_resumed(why, Some(&which), more));
    // EVERY REFUSAL IS ABOUT DUPLICATION (`_resume_refusal`): a request resumed twice, or resumed
    // after somebody already carried or answered it, would be answered twice.
    let Some(asked) = rec.expectation(Some(&which))? else {
        return no("that is not a request in this record", Vec::new());
    };
    // A request Fluid routed, or one in a Magnet's Conversation, is accepted by Python
    // (`message_context.accepted`): its refusal and its frozen context are read there.
    let turn = asked.turn.clone().filter(|t| !t.is_empty());
    if let Some(turn) = &turn
        && rec.on_turn(turn)?.iter().any(|a| a.is(ROUTED))
    {
        return fwd("a routed request, whose acceptance Python reads");
    }
    if let Some(conversation) = asked.conversation.as_deref().filter(|c| !c.is_empty())
        && crate::agent_post::claimed_by_a_magnet(rec, conversation)?
    {
        return fwd("a request in a Magnet's Conversation, whose acceptance Python reads");
    }
    // `max(.., key=at)`: the first of the latest.
    let unresolved = rec
        .children(&which)?
        .into_iter()
        .filter(|a| a.is(UNRESOLVED) && a.actor == asked.actor)
        .fold(None::<crate::artifacts::Act>, |best, a| match best {
            Some(b) if b.at >= a.at => Some(b),
            _ => Some(a),
        });
    let Some(unresolved) = unresolved else {
        return no(
            "that is not a request Ask Mentis left unassigned; only those are resumed here",
            Vec::new(),
        );
    };
    let (assigned, _) = crate::session_work::assigned_carrier(rec, &asked)?;
    if let Some(assigned) = assigned.filter(|c| !c.is_empty()) {
        return no(
            "it is already assigned; resuming it would take it from whoever carries it",
            vec![("carrier", Py::str(assigned))],
        );
    }
    let own = crate::outcomes::own_acts(rec, &which)?;
    let satisfied: Vec<Py> = own
        .iter()
        .filter(|a| a.is("expectation-met"))
        .map(|a| Py::str(&a.id))
        .collect();
    if !satisfied.is_empty() {
        return no(
            "it was already claimed met",
            vec![("satisfied_by", Py::List(satisfied))],
        );
    }
    // Answered by anybody but its author: with nobody assigned, the replies are asked here.
    let Some(turn) = turn else {
        return fwd("a request with no Turn, whose replies Python reads record-wide");
    };
    let mut answered = Vec::new();
    for (_, from) in rec.links_to(&turn, REPLIES_TO)? {
        let Some(from) = from else {
            return fwd("a reply link from nothing");
        };
        let Some(reply) = rec.entry(&from)? else {
            return fwd("a reply the record does not hold");
        };
        if reply.attributed_to != asked.actor {
            answered.push(Py::str(from));
        }
    }
    if !answered.is_empty() {
        return no(
            "somebody already replied to it",
            vec![("replies", Py::List(answered))],
        );
    }
    let live = crate::resumption::live_runs(&own);
    if !live.is_empty() {
        return no(
            "a run is live for it",
            vec![("live", Py::List(live.iter().map(Py::str).collect()))],
        );
    }
    // Its Turn must still stand (`inert_refusal`, whose words are Python's).
    if !rec.presented(&turn)?.is_some_and(|now| !now.deleted) {
        return fwd("a request whose Turn was deleted, refused in Python's words");
    }
    let Some(author) = asked.actor.clone().filter(|a| !a.is_empty()) else {
        return fwd("a request with no author");
    };
    let conversation = asked.conversation.clone();

    // One transaction: the resumption, the assignment, the authority.
    let reason = match unresolved.detail_get("reason")? {
        None | Some(Py::None) => "None".to_owned(),
        Some(Py::Str(reason)) => reason.clone(),
        Some(_) => return fwd("an unresolved assignment whose reason isn't text"),
    };
    let mut resumed_detail = pyjson::dict([
        ("resumes", Py::str(&unresolved.id)),
        ("designation", Py::str(&designation)),
    ]);
    if let Some(under) = w.parent.as_deref().filter(|p| !p.is_empty()) {
        resumed_detail.set("under", Py::str(under));
    }
    let resumed = act(
        rec,
        world,
        &w.actor,
        "work-resumed",
        conversation.as_deref(),
        Some(&turn),
        Some((&grant.execution, &grant.runtime)),
        Py::str(format!(
            "intake could not assign it when it was asked ({reason}); the designation now resolves"
        )),
        Some(&which),
        vec![Py::str(&unresolved.id)],
        resumed_detail,
    )?;
    // `carry_unaddressed`: joining is idempotent, so a new Conversation needs no setting up.
    if let Some(conversation) = conversation.as_deref()
        && !intake::takes_part(rec, &carrier, conversation)?
    {
        link(
            rec,
            world,
            &carrier,
            conversation,
            "participates-in",
            "takes part",
            &author,
            &None,
        )?;
    }
    let assignment = act(
        rec,
        world,
        &author,
        "expectation-assigned",
        conversation.as_deref(),
        Some(&turn),
        None,
        Py::str(format!(
            "designated to carry requests addressed to nobody ({designation})"
        )),
        Some(&which),
        vec![Py::str(&carrier)],
        pyjson::dict([
            ("designation", Py::str(&designation)),
            ("persona", Py::str(&persona)),
            ("resumed", Py::str(&resumed)),
            ("resumed_by", Py::str(&w.actor)),
        ]),
    )?;
    // What this request may organise, recorded as a fact about the request.
    let declined = asked.detail_get("coordinate")? == Some(&Py::Bool(false));
    let operations: Vec<Py> = if declined {
        Vec::new()
    } else {
        crate::agent_post_reply::AUTHORITY_SORTED
            .iter()
            .map(|op| Py::str(*op))
            .collect()
    };
    act(
        rec,
        world,
        &author,
        "authority-granted",
        conversation.as_deref(),
        Some(&turn),
        None,
        Py::str(if declined {
            "the owner declined coordination for this request"
        } else {
            "carries a request addressed to nobody, which is organising work"
        }),
        Some(&which),
        vec![Py::str(&designation)],
        pyjson::dict([
            ("operations", Py::List(operations)),
            ("source", Py::str("unaddressed-request")),
            ("origin", Py::str(&designation)),
        ]),
    )?;
    let alias = crate::contribute::alias(rec, &carrier)?;
    Ok(Answer {
        status: 200,
        body: pyjson::dict([
            ("expectation", Py::str(&which)),
            ("resumed", Py::Bool(true)),
            ("act", Py::str(&resumed)),
            ("resumes", Py::str(&unresolved.id)),
            ("turn", Py::str(&turn)),
            ("conversation", opt(&conversation)),
            ("assigned", Py::Bool(true)),
            ("carrier", Py::str(&carrier)),
            ("alias", Py::str(alias)),
            ("persona", Py::str(&persona)),
            ("designation", Py::str(&designation)),
            ("assignment", Py::str(&assignment)),
            // What the door starts once this is durable: the request itself, as a first run.
            (
                "dispatches",
                Py::List(vec![pyjson::dict([
                    ("expectation", Py::str(&which)),
                    ("resumed_from", Py::None),
                ])]),
            ),
        ]),
    })
}
