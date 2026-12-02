//! The agent follow-up write (`attach_follow_up`) on the M2 writer.
//!
//! Hands an owner follow-up request to the open work it is about.
//! Authority and coordination boundaries are checked at the door (`admitted`),
//! and the `follow-up-attached` act and `expectation-met` act commit in one transaction
//! with the operation key.

use mentis_record::pyjson::{self, Py};

use crate::artifacts::{Grant, R, Rec, fwd, repr};
use crate::leases::{Answer, is_py_space, plain_refusal, structured};
use crate::turns::{EXPECTATION, World, act, admitted, who};

pub(crate) fn attach_follow_up(
    rec: &mut Rec<'_, '_>,
    grant: &Grant,
    args: &Py,
    world: &mut World<'_>,
) -> R<Answer> {
    if !admitted(rec, grant, "attach_follow_up")? {
        return fwd("attach_follow_up not admitted by the authority in force");
    }
    let w = who(grant)?;
    let session = grant.scope == crate::session_grant::SESSION_SCOPE;

    let parent: Option<String>;
    let _here: Option<String>;
    if session {
        let carried = match crate::session_work::carried(rec, args, "attach_follow_up", &w.actor)? {
            Ok(c) => c,
            Err(refusal) => return Ok(refusal),
        };
        let Some((c_parent, c_conv)) = carried else {
            return Ok(structured(
                "attach_follow_up",
                "coordination",
                "attach_follow_up coordinates work, and a hand-started session coordinates only under a request it recorded; this call names none in `under`".into(),
                vec![
                    "record_request(conversation, text, authorized_by) for the work you were asked to do, then call attach_follow_up(..., under=<its expectation>)".into(),
                    "contribute(kind=\"proposed-work\", text) to propose the work to the owner instead".into(),
                ],
                Some("the owner, by asking for the work (a recorded request carries `coordinate` for this session)".into()),
            ));
        };
        parent = Some(c_parent);
        _here = c_conv;
    } else {
        parent = w.parent;
        _here = w.here;
    }

    let Some(parent_id) = parent.as_deref().filter(|s| !s.is_empty()) else {
        return Ok(structured(
            "attach_follow_up",
            "lineage",
            "this execution carries no request to hand on".into(),
            vec!["say which work it is about in your reply".into()],
            None,
        ));
    };

    let work_string = match args.get("work") {
        None | Some(Py::None) => String::new(),
        Some(Py::Str(s)) => s.trim_matches(is_py_space).to_owned(),
        Some(Py::Int(i)) => i.to_string(),
        Some(other) => pyjson::dump(other),
    };

    let parent_repr = repr(parent_id)?;
    let Some(req) = rec.act(Some(parent_id))? else {
        return Ok(plain_refusal(format!("{parent_repr} is not a request")));
    };
    if !req.is(EXPECTATION) {
        return Ok(plain_refusal(format!("{parent_repr} is not a request")));
    }

    let work_repr = repr(&work_string)?;
    let Some(wk) = rec.act(Some(&work_string))? else {
        return Ok(plain_refusal(format!("{work_repr} is not a request")));
    };
    if !wk.is(EXPECTATION) {
        return Ok(plain_refusal(format!("{work_repr} is not a request")));
    }

    if parent_id == work_string {
        return Ok(plain_refusal("a request is not a follow-up to itself".into()));
    }

    for side in [parent_id, &work_string] {
        if let Some(held) = crate::session_work::parked_over(rec, side)? {
            let why = crate::session_work::stop_words(rec, &held)?;
            return Ok(plain_refusal(format!("{why}; a follow-up is not handed to or from it")));
        }
    }

    if req.caused_by.is_some() || wk.caused_by.is_some() {
        return Ok(plain_refusal(
            "only a request somebody asked for can be handed to one, not work delegated under it".into(),
        ));
    }

    if req.conversation != wk.conversation || req.actor != wk.actor {
        return Ok(plain_refusal(
            "a follow-up is handed to work the same person asked for in the same Conversation".into(),
        ));
    }

    let ws_own = crate::outcomes::own_acts(rec, &work_string)?;
    if ws_own.iter().any(|a| a.is("expectation-met")) {
        return Ok(plain_refusal(
            "that work is already claimed met or withdrawn, so there is nothing carrying it to hand this to: carry it as its own".into(),
        ));
    }

    let (carrier, _) = crate::session_work::assigned_carrier(rec, &wk)?;
    let Some(carrier) = carrier else {
        return Ok(plain_refusal("nobody carries that work, so there is nobody to hand this to".into()));
    };

    let coordinates = grant
        .operations
        .as_ref()
        .is_some_and(|ops| ops.iter().any(|op| op == "coordinate"));
    if !coordinates && carrier != w.actor {
        return Ok(structured(
            "attach_follow_up",
            "coordination",
            "that work is carried by another Participant, and handing a follow-up to another carrier's work is coordinating; this run's request was not granted `coordinate`".into(),
            vec![
                "carry it as its own".into(),
                "say which work it is about in your reply".into(),
            ],
            Some("the owner, by granting `coordinate` on the request".into()),
        ));
    }

    let rs_own = crate::outcomes::own_acts(rec, parent_id)?;
    if rs_own.iter().any(|a| a.is("expectation-met")) {
        return Ok(plain_refusal("this request is already claimed met or withdrawn".into()));
    }

    let parent_children = rec.children(parent_id)?;
    let has_follow_ups = parent_children.iter().any(|a| a.is("follow-up-attached"));
    let has_work = parent_children.iter().any(|a| a.is(EXPECTATION) || a.is("work-awaited"));
    if has_follow_ups || has_work {
        return Ok(plain_refusal(
            "this request already has work of its own under way -- follow-ups, work handed out, questions or waits -- so it is carried as its own; say in its reply which work it is about".into(),
        ));
    }

    // The owner's Permission Mode on the follow-up governs the work from here, and a live run of
    // it is rechecked against it (`consent._after_set`): the commit moves the consent stamp.
    if req.detail_get("consent")?.is_some_and(|mode| *mode != Py::None) {
        crate::mars::permissions::consent_changed();
    }

    let because_text = match args.get("because") {
        Some(Py::Str(s)) if !s.trim_matches(is_py_space).is_empty() => s.as_str(),
        _ => "the owner's follow-up about work already being carried",
    };

    let req_turn_py = req.turn.as_deref().map_or(Py::None, Py::str);
    let attached_about = vec![Py::str(parent_id), req_turn_py.clone()];
    let attached_detail = pyjson::dict([
        ("request", Py::str(parent_id)),
        ("turn", req_turn_py),
        ("work", Py::str(&work_string)),
        ("carrier", Py::str(&carrier)),
    ]);

    let attached_id = act(
        rec,
        world,
        &w.actor,
        "follow-up-attached",
        req.conversation.as_deref(),
        req.turn.as_deref(),
        Some((&grant.execution, &grant.runtime)),
        Py::str(because_text),
        Some(&work_string),
        attached_about,
        attached_detail,
    )?;

    let met_detail = pyjson::dict([
        ("carried_under", Py::str(&work_string)),
        ("attached", Py::str(&attached_id)),
        ("result_kind", Py::str("follow-up")),
    ]);

    let met_id = act(
        rec,
        world,
        &w.actor,
        "expectation-met",
        req.conversation.as_deref(),
        req.turn.as_deref(),
        Some((&grant.execution, &grant.runtime)),
        Py::str("handed to the work it follows up, whose carrier carries it"),
        Some(parent_id),
        vec![Py::str(&work_string)],
        met_detail,
    )?;

    let all_p = crate::session_grant::participants(rec)?;
    let carrier_alias = all_p
        .iter()
        .find(|p| p.id == carrier)
        .map(|p| p.alias.clone())
        .unwrap_or_else(|| carrier.clone());

    // THE OWNER'S LATEST WORD RESUMES THE WORK WHATEVER IT WAITS ON (`claim_resumption`), once,
    // unless a run of it is live or about to start, when it is handed over as that run ends.
    rec.forget();
    let event = pyjson::dict([
        ("kind", Py::str("follow-up")),
        ("request", Py::str(parent_id)),
        ("attached", Py::str(&attached_id)),
    ]);
    let resumed = crate::resumption::claim(rec, &work_string, event, world.now, &mut *world.new_id)?;
    // `resume_dispatch` reads the words of the requests it tells: one that may not be carried
    // raises its refusal out of the op, after the attach and the resumption were written outside
    // any transaction of the op's own (kept, unless the call is keyed), and the route answers
    // the raise: 400 `{error, kind}` (`Refused`, or what else `accepted` raised).
    if let Some(act) = resumed.as_deref()
        && let Some(raised) = crate::resumption::resume_raised(rec, &work_string, act)?
    {
        rec.raised = true;
        return Ok(Answer {
            status: 400,
            body: pyjson::dict([
                ("error", Py::str(raised.error)),
                ("kind", Py::str(raised.kind)),
            ]),
        });
    }
    // What the door starts once this is durable, never part of what a resend is answered with:
    // the same work, to whoever carries it now, with its `work-resumed` act as the hand-off.
    let dispatches = Py::List(
        resumed
            .iter()
            .map(|act| {
                pyjson::dict([
                    ("expectation", Py::str(&work_string)),
                    ("resumed_from", Py::str(act)),
                ])
            })
            .collect(),
    );
    let when = resumed.is_none().then(|| {
        Py::str(
            "its carrier is running or about to run now, so the follow-up is shown to that run if it hands work on, and handed over when it ends",
        )
    });
    let resumed = Py::opt_str(resumed.as_deref());

    let mut body_pairs = vec![
        ("ok", Py::Bool(true)),
        ("attached", Py::str(&attached_id)),
        ("met", Py::str(&met_id)),
        ("work", Py::str(&work_string)),
        ("carrier", Py::str(&carrier)),
        ("carrier_alias", Py::str(&carrier_alias)),
        ("resumed", resumed),
    ];
    if let Some(w) = when {
        body_pairs.push(("when", w));
    }
    body_pairs.push(("dispatches", dispatches));
    body_pairs.push(("next", Py::str("stop here: the work's carrier coordinates it")));

    Ok(Answer {
        status: 200,
        body: Py::Dict(
            body_pairs
                .into_iter()
                .map(|(k, v)| (k.to_owned(), v))
                .collect(),
        ),
    })
}
