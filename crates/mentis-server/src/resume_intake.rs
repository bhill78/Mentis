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
//! `"all"` is every request intake left unassigned that nobody has since carried or answered,
//! oldest first (`resumable_intake`), each carried as one alone is, in the one transaction.
//!
//! A hand-started session resumes under a request it recorded (`under`), with `coordinate` on its
//! grant, its acts annotated as the session's.
//!
//! A request Fluid routed, or one in a Magnet's Conversation, is first accepted
//! (`message_context`): refused alone, the refusal is answered and audited; among `"all"` it is
//! left out.
//!
//! Forwarded, with nothing written: what `message_context` can't word as Python does, and a Turn
//! named alone that was deleted.

use mentis_record::Flow;
use mentis_record::pyjson::{self, Py};

use crate::agent_post_intake::{self as intake, Designated};
use crate::artifacts::{Grant, R, Rec, fwd, text_arg};
use crate::leases::{Answer, structured};
use crate::message_context::{self, Accepted};
use crate::turns::{Who, World, act, admitted, link, who};

const OP: &str = "resume_intake";
const UNRESOLVED: &str = "assignment-unresolved";
const REPLIES_TO: &str = "replies-to";
/// Every assignment intake could not make, oldest first, by the act's own index.
const EVERY_UNRESOLVED: &str =
    "SELECT caused_by FROM operational WHERE act = 'assignment-unresolved' ORDER BY at, seq";

/// The statement this module adds to the door's own (`door_query_plans`).
pub const STATEMENTS: [&str; 1] = [EVERY_UNRESOLVED];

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
    let mut w = who(grant)?;
    // A HAND-STARTED SESSION RESUMES ONLY UNDER A REQUEST IT RECORDED (`under`, `_operation`'s
    // preamble: the ownership refusal, then the coordination one), and only when its grant records
    // `coordinate` (`may_coordinate`, read off the grant as Python reads it). Its acts carry the
    // session's annotations (`turns::SESSION_SERVED`); `under` names the request it carries.
    if grant.scope == crate::session_grant::SESSION_SCOPE {
        match crate::session_work::carried(rec, args, OP, &w.actor)? {
            Err(refused) => return Ok(refused),
            Ok(None) => {
                return Ok(structured(
                    OP,
                    "coordination",
                    format!(
                        "{OP} coordinates work, and a hand-started session coordinates only \
                         under a request it recorded; this call names none in `under`"
                    ),
                    vec![
                        format!(
                            "record_request(conversation, text, authorized_by) for the work you \
                             were asked to do, then call {OP}(..., under=<its expectation>)"
                        ),
                        "contribute(kind=\"proposed-work\", text) to propose the work to the \
                         owner instead"
                            .into(),
                    ],
                    Some(
                        "the owner, by asking for the work (a recorded request carries \
                         `coordinate` for this session)"
                            .into(),
                    ),
                ));
            }
            Ok(Some((parent, conversation))) => {
                w.parent = Some(parent);
                w.here = conversation;
            }
        }
        let coordinates = grant
            .operations
            .as_deref()
            .is_some_and(|ops| ops.iter().any(|op| op == "coordinate"));
        if !coordinates {
            return Ok(structured(
                OP,
                "coordination",
                "resuming a request intake could not assign is coordinating work this run does \
                 not carry, and this run's request was not granted `coordinate`"
                    .into(),
                vec!["leave it for whoever coordinates".into()],
                Some("the owner, by granting `coordinate` on the request".into()),
            ));
        }
    }
    // Coordinating: the request resumed is not the one this run carries. `permitted` holds this
    // op only for a request granted `coordinate`, as the authority in force reads it, so a run
    // admitted here coordinates (Python's own `may_coordinate` refusal is unreachable past it).
    let which = text_arg(args, "expectation")?;
    if which.is_empty() {
        return Ok(not_resumed(
            "name an expectation, or \"all\"",
            None,
            Vec::new(),
        ));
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
    let by = Designation {
        designation,
        carrier,
        persona,
    };
    if which != "all" {
        let answer = one(rec, grant, world, &w, &which, &by, false)?;
        if answer.status == RAISED {
            rec.refused = true;
        }
        return Ok(answer);
    }
    let mut asked: Vec<String> = Vec::new();
    rec.tx.query(EVERY_UNRESOLVED, &[], &mut |row| {
        if let Some(request) = row.value(0)?.text().filter(|r| !r.is_empty())
            && !asked.iter().any(|held| held == request)
        {
            asked.push(request.to_owned());
        }
        Ok(Flow::Continue)
    })?;
    // `resumable_intake` asks `_resume_refusal` of every one before any is resumed, outside any
    // transaction: a request in the record that Ask Mentis left unassigned is accepted there
    // (`record_refusal=False`), and what `accepted` raises other than `Refused` leaves
    // `resume_intake` before anything is written, keyed or not.
    for request in &asked {
        if rec.expectation(Some(request))?.is_none() || unresolved_of(rec, request)?.is_none() {
            continue;
        }
        if let Err(raised) = message_context::accepted_or_raised(rec, Some(request), None)? {
            rec.refused = true;
            return Ok(raised_answer(raised));
        }
    }
    let (mut resumed, mut dispatches) = (Vec::new(), Vec::new());
    for request in asked {
        rec.forget();
        let Answer { mut body, .. } = one(rec, grant, world, &w, &request, &by, true)?;
        if body.get("resumed") != Some(&Py::Bool(true)) {
            // What nobody can resume now is not listed.
            continue;
        }
        if let Py::Dict(items) = &mut body
            && let Some(at) = items.iter().position(|(key, _)| key == "dispatches")
                && let (_, Py::List(asked)) = items.remove(at)
            {
                dispatches.extend(asked);
            }
        resumed.push(body);
    }
    Ok(Answer {
        status: 200,
        body: pyjson::dict([
            ("resumed", Py::List(resumed)),
            ("refused", Py::List(Vec::new())),
            ("designation", Py::str(&by.designation)),
            ("dispatches", Py::List(dispatches)),
        ]),
    })
}

/// The status `_api` answers an op's raise with.
const RAISED: u16 = 400;

/// What the route answers when `resume_intake` raises: 400 `{error: str(exc), kind: <class>}`.
fn raised_answer(raised: message_context::Raised) -> Answer {
    Answer {
        status: RAISED,
        body: pyjson::dict([
            ("error", Py::str(raised.error)),
            ("kind", Py::str(raised.kind)),
        ]),
    }
}

/// `_unresolved_intake(cv, exp)`: the latest `assignment-unresolved` act under the request by
/// its own author (`max(.., key=at)`: the first of the latest), if any.
fn unresolved_of(rec: &mut Rec<'_, '_>, which: &str) -> R<Option<crate::artifacts::Act>> {
    let Some(asked) = rec.expectation(Some(which))? else {
        return Ok(None);
    };
    Ok(rec
        .children(which)?
        .into_iter()
        .filter(|a| a.is(UNRESOLVED) && a.actor == asked.actor)
        .fold(None::<crate::artifacts::Act>, |best, a| match best {
            Some(b) if b.at >= a.at => Some(b),
            _ => Some(a),
        }))
}

/// The intake designation in force.
struct Designation {
    designation: String,
    carrier: String,
    persona: String,
}

/// One request resumed, or why not. `listed`: it is one of `"all"`, so what refuses it only
/// leaves it out, and a request Python must read is one that would otherwise be resumed.
fn one(
    rec: &mut Rec<'_, '_>,
    grant: &Grant,
    world: &mut World<'_>,
    w: &Who,
    which: &str,
    by: &Designation,
    listed: bool,
) -> R<Answer> {
    let Designation {
        designation,
        carrier,
        persona,
    } = by;
    let no = |why: &str, more: Vec<(&str, Py)>| Ok(not_resumed(why, Some(which), more));
    // ALONE, IT IS ACCEPTED FIRST (`MC.accepted(cv, exp)`): a managed request that may not be
    // carried is refused in those words, and the refusal audited. What else `accepted` raises (a
    // Magnet definition Python calls unreadable, ...) leaves `resume_intake` from inside the
    // request's own transaction: nothing of it is written, and the route answers the raise.
    let accepted = if listed {
        None
    } else {
        match message_context::accepted_or_raised(rec, Some(which), None)? {
            Err(raised) => return Ok(raised_answer(raised)),
            Ok(accepted) => Some(accepted),
        }
    };
    if let Some(Accepted::Refused(refused)) = accepted {
        act(
            rec,
            world,
            &refused.actor,
            message_context::AUDIT,
            refused.conversation.as_deref(),
            Some(&refused.turn),
            None,
            Py::str(&refused.error),
            Some(which),
            Vec::new(),
            refused.detail.clone(),
        )?;
        let mut body = refused.refusal.clone();
        body.set("expectation", Py::str(which));
        body.set("resumed", Py::Bool(false));
        body.set("dispatches", Py::List(Vec::new()));
        return Ok(Answer { status: 200, body });
    }
    // EVERY REFUSAL IS ABOUT DUPLICATION (`_resume_refusal`): a request resumed twice, or resumed
    // after somebody already carried or answered it, would be answered twice.
    let Some(asked) = rec.expectation(Some(which))? else {
        return no("that is not a request in this record", Vec::new());
    };
    let turn = asked.turn.clone().filter(|t| !t.is_empty());
    // `max(.., key=at)`: the first of the latest.
    let Some(unresolved) = unresolved_of(rec, which)? else {
        return no(
            "that is not a request Ask Mentis left unassigned; only those are resumed here",
            Vec::new(),
        );
    };
    // Among `"all"`, one that may not be carried is only left out.
    if listed {
        match message_context::accepted_or_raised(rec, Some(which), None)? {
            Err(raised) => return Ok(raised_answer(raised)),
            Ok(Accepted::Refused(refused)) => return no(&refused.error, Vec::new()),
            Ok(Accepted::Context(_) | Accepted::Unmanaged) => {}
        }
    }
    let (assigned, _) = crate::session_work::assigned_carrier(rec, &asked)?;
    if let Some(assigned) = assigned.filter(|c| !c.is_empty()) {
        return no(
            "it is already assigned; resuming it would take it from whoever carries it",
            vec![("carrier", Py::str(assigned))],
        );
    }
    let own = crate::outcomes::own_acts(rec, which)?;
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
        return fwd("resuming a request with no Turn");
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
        if listed {
            return no("its Turn cannot be carried", Vec::new());
        }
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
        ("designation", Py::str(designation)),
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
        Some(which),
        vec![Py::str(&unresolved.id)],
        resumed_detail,
    )?;
    // `carry_unaddressed`: joining is idempotent, so a new Conversation needs no setting up.
    if let Some(conversation) = conversation.as_deref()
        && !intake::takes_part(rec, carrier, conversation)?
    {
        link(
            rec,
            world,
            carrier,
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
        Some(which),
        vec![Py::str(carrier)],
        pyjson::dict([
            ("designation", Py::str(designation)),
            ("persona", Py::str(persona)),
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
        Some(which),
        vec![Py::str(designation)],
        pyjson::dict([
            ("operations", Py::List(operations)),
            ("source", Py::str("unaddressed-request")),
            ("origin", Py::str(designation)),
        ]),
    )?;
    let alias = crate::contribute::alias(rec, carrier)?;
    // `carry_unaddressed` hands the post's words as recorded, and what the same person already
    // has being carried there.
    let mut words = match rec.entry(&turn)? {
        Some(post) => mentis_ops::post_search::flow_text(&post.body).unwrap_or_default(),
        None => String::new(),
    };
    words.push_str(&crate::resumption::carried_note(
        rec,
        conversation.as_deref().unwrap_or_default(),
        &author,
        which,
        &turn,
        None,
    ));
    Ok(Answer {
        status: 200,
        body: pyjson::dict([
            ("expectation", Py::str(which)),
            ("resumed", Py::Bool(true)),
            ("act", Py::str(&resumed)),
            ("resumes", Py::str(&unresolved.id)),
            ("turn", Py::str(&turn)),
            ("conversation", opt(&conversation)),
            ("assigned", Py::Bool(true)),
            ("carrier", Py::str(carrier)),
            ("alias", Py::str(alias)),
            ("persona", Py::str(persona)),
            ("designation", Py::str(designation)),
            ("assignment", Py::str(&assignment)),
            // What the door starts once this is durable: the request itself, as a first run.
            (
                "dispatches",
                Py::List(vec![pyjson::dict([
                    ("expectation", Py::str(which)),
                    ("resumed_from", Py::None),
                    (
                        "because",
                        Py::str("assigned as the carrier designated for unaddressed requests"),
                    ),
                    ("work", Py::str(words)),
                ])]),
            ),
        ]),
    })
}
