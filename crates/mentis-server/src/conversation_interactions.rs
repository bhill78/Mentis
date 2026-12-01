//! The conversation interaction operations (`anchor`, `react`, `deep_dive`) at the agent door:
//! who acts and in which run come off the grant, where it may act is `_where`, and the operations
//! themselves are `anchors` (`mentis.conversation.anchors`), which the owner's Fluid commands call
//! too. The door keys each call.

use mentis_record::pyjson::{Py, dict};

use crate::anchors::{self, Clock, Doer, Held};
use crate::artifacts::{Grant, R, Rec, fwd, repr};
use crate::leases::{Answer, plain_refusal, structured_with_message};
use crate::session_grant::SESSION_SCOPE;
use crate::turns::{CONVERSATION, Who, World, admitted, rendering, who};

/// Python's door says only the refusal's words.
fn refused(refusal: &Py) -> Answer {
    plain_refusal(
        refusal
            .get("error")
            .and_then(Py::as_str)
            .unwrap_or("refused")
            .to_owned(),
    )
}

/// `{"ok": True, **out}`.
fn ok(out: Py) -> Answer {
    let mut body = dict([("ok", Py::Bool(true))]);
    if let Py::Dict(items) = out {
        for (key, value) in items {
            body.set(&key, value);
        }
    }
    Answer { status: 200, body }
}

fn doer<'a>(grant: &'a Grant, w: &'a Who) -> Doer<'a> {
    Doer {
        by: &w.actor,
        written_by: w.wrote.clone(),
        run: Some((&grant.execution, &grant.runtime)),
        caused_by: w.parent.as_deref(),
    }
}

/// `str(args.get("anchor") or "")`.
fn anchor_asked(args: &Py) -> R<&str> {
    match args.get("anchor") {
        Some(Py::Str(aid)) => Ok(aid),
        Some(other) if other.truthy() => fwd("an anchor named by something other than text"),
        _ => Ok(""),
    }
}

/// One of `anchors`' operations, run as this grant: the answer it ends with.
fn acting(
    rec: &mut Rec<'_, '_>,
    grant: &Grant,
    world: &mut World<'_>,
    op: &'static str,
    write: impl FnOnce(&mut Rec<'_, '_>, &mut Clock<'_>, &Doer<'_>, &mut anchors::MayAct<'_>) -> R<Held>,
) -> R<Result<Py, Answer>> {
    if !admitted(rec, grant, op)? {
        return fwd("an interaction not admitted by the authority in force");
    }
    let w = who(grant)?;
    let session = grant.scope == SESSION_SCOPE;
    if let Some(refusal) = anchors::participant(rec, &w.actor)? {
        return Ok(Err(refused(&refusal)));
    }
    let mut clock = Clock {
        now: world.now,
        new_id: &mut *world.new_id,
    };
    let mut may = |rec: &mut Rec<'_, '_>, conversation: Option<&str>| {
        check_where(rec, grant, conversation, session, &w, op)
    };
    Ok(match write(rec, &mut clock, &doer(grant, &w), &mut may)? {
        Held::Done(out) => Ok(out),
        Held::Refused(refusal) => Err(refused(&refusal)),
        Held::Barred(answer) => Err(answer),
    })
}

pub(crate) fn anchor(
    rec: &mut Rec<'_, '_>,
    grant: &Grant,
    args: &Py,
    world: &mut World<'_>,
) -> R<Answer> {
    let made = acting(rec, grant, world, "anchor", |rec, clock, doer, may| {
        anchors::find_or_create(rec, clock, args, doer, may)
    })?;
    match made {
        Ok(made) => Ok(ok(anchors::with_view(rec, made)?)),
        Err(answer) => Ok(answer),
    }
}

pub(crate) fn react(
    rec: &mut Rec<'_, '_>,
    grant: &Grant,
    args: &Py,
    world: &mut World<'_>,
) -> R<Answer> {
    let reacted = acting(rec, grant, world, "react", |rec, clock, doer, may| {
        anchors::react(rec, clock, anchor_asked(args)?, args, doer, may)
    })?;
    Ok(match reacted {
        Ok(out) => ok(out),
        Err(answer) => answer,
    })
}

pub(crate) fn deep_dive(
    rec: &mut Rec<'_, '_>,
    grant: &Grant,
    args: &Py,
    world: &mut World<'_>,
) -> R<Answer> {
    let opened = acting(rec, grant, world, "deep_dive", |rec, clock, doer, may| {
        anchors::deep_dive(rec, clock, anchor_asked(args)?, args, doer, may)
    })?;
    let mut out = match opened {
        Ok(out) => out,
        Err(answer) => return Ok(answer),
    };
    out.set(
        "note",
        Py::str(
            "a fresh Conversation: nothing of the one the anchor is in was carried into it. Its origin is the anchor and your reason.",
        ),
    );
    let why = args
        .get("why")
        .and_then(Py::as_str)
        .unwrap_or("")
        .trim_matches(crate::leases::is_py_space);
    out.set("rendering", rendering(rec, world, why)?);
    Ok(ok(out))
}

pub(crate) fn check_where(
    rec: &mut Rec<'_, '_>,
    grant: &Grant,
    conv: Option<&str>,
    session: bool,
    w: &Who,
    op: &'static str,
) -> R<Result<(), Answer>> {
    let Some(asked) = conv else {
        return Ok(Ok(()));
    };
    if let Some(here) = w.here.as_deref() {
        if asked == here {
            return Ok(Ok(()));
        }
    }
    let Some(dest) = rec.entry(asked)? else {
        let repr_asked = repr(asked)?;
        return Ok(Err(plain_refusal(format!(
            "{repr_asked} is not a Conversation in this record"
        ))));
    };
    if dest.def_name.as_deref() != Some(CONVERSATION) {
        let repr_asked = repr(asked)?;
        return Ok(Err(plain_refusal(format!(
            "{repr_asked} is not a Conversation in this record"
        ))));
    }

    let mine = if session {
        rec.of_execution(grant.execution.as_deref().unwrap_or(""))?
            .into_iter()
            .filter(|a| a.is("conversation-opened"))
            .filter_map(|a| a.conversation)
            .collect::<Vec<_>>()
    } else {
        rec.children(w.parent.as_deref().unwrap_or(""))?
            .into_iter()
            .filter(|a| a.is("conversation-opened"))
            .filter_map(|a| a.conversation)
            .collect::<Vec<_>>()
    };

    if mine.iter().any(|c| c == asked) {
        return Ok(Ok(()));
    }

    let here_desc = match w.here.as_deref() {
        Some(h) => repr(h)?,
        None => "None".to_owned(),
    };
    let repr_asked = repr(asked)?;
    let why = format!(
        "{repr_asked} is not a Conversation this execution was dispatched into or opened itself"
    );
    let message = format!(
        "this execution was dispatched into {here_desc} and may act there, or in a Conversation it opened itself under this request. {repr_asked} is neither. Open one, or return the need."
    );
    Ok(Err(structured_with_message(
        op,
        "place",
        why,
        vec![
            "name the Conversation you were dispatched into (or none)".to_owned(),
            "open_conversation(name) and act there".to_owned(),
            "return the need in your answer".to_owned(),
        ],
        Some("whoever may act in that Conversation, by doing it themselves or handing you work there".to_owned()),
        message,
    )))
}
