//! A hand-started session's intake on the Turn-writing core's job (M3): `record_request`
//! (`worker._operation`'s branch), with the owner's stop (`operational.owner_stop.parked_over`)
//! and the continuity of a session's work across its identities (`_session_side`) read from the
//! record inside the job. Its acts carry `_session_annotations` ([`crate::turns`]).
//!
//! **Authority is the record's, in the job.** A request recorded under another (`parent`) is
//! refused when a park of the owner's holds that line (`parked_over`, by append order), when it
//! wasn't recorded by a session, and when the call would widen the owner's follow-up permission
//! (`follow_up_for`). The whole job is one transaction, so the stop Python asks again inside its
//! write's transaction is the one asked here, before anything is written.

use mentis_record::pyjson::{self, Py};
use mentis_record::{Flow, Param};

use crate::artifacts::{Act, Grant, R, Rec, fwd, repr, standings, text_arg};
use crate::contribute::{alias, authorization};
use crate::leases::{Answer, is_py_space, plain_refusal, structured};
use crate::turns::{
    EXPECTATION, FollowUp, World, act, follow_up_checked, follow_up_for, line_up, owner, rendering,
    say, who,
};

/// `stage.WORK_PARKED`.
const WORK_PARKED: &str = "work-parked";
/// `owner_stop.WORK_RETRIED`.
const WORK_RETRIED: &str = "work-retried";
/// `worker.SESSION_PARTICIPANT`.
const SESSION_PARTICIPANT: &str = "@ManualSession";
const SESSION_STARTED: &str = "manual-session-started";
const REQUEST_RECORDED: &str = "manual-session-request-recorded";

/// `is_session_participant`'s look: whether the Participant ever started a session. By
/// `idx_operational_actor`.
const STARTED_A_SESSION: &str = "SELECT 1 FROM operational WHERE actor = ?1 \
     AND act = 'manual-session-started' LIMIT 1";

pub const STATEMENTS: [&str; 1] = [STARTED_A_SESSION];

/// `cv._is_kind(id, kind)` for a Kind other than Participant.
pub(crate) fn is_kind(rec: &mut Rec<'_, '_>, id: &str, kind: &str) -> R<bool> {
    Ok(rec
        .entry(id)?
        .is_some_and(|e| e.family.as_deref() == Some("entry") && e.def_name.as_deref() == Some(kind)))
}

/// `session_identity.is_session_participant(cv, pid)`.
fn is_session_participant(rec: &mut Rec<'_, '_>, pid: &str) -> R<bool> {
    if pid.is_empty() {
        return Ok(false);
    }
    if alias(rec, pid)? == SESSION_PARTICIPANT {
        return Ok(true);
    }
    let _ = SESSION_STARTED;
    let mut any = false;
    rec.tx
        .query(STARTED_A_SESSION, &[Param::Text(pid)], &mut |_| {
            any = true;
            Ok(Flow::Stop)
        })?;
    Ok(any)
}

/// `_session_side(cv, recorded_by, actor)`: work one session recorded is carried by any of them.
pub(crate) fn session_side(rec: &mut Rec<'_, '_>, recorded_by: Option<&str>, actor: &str) -> R<bool> {
    let Some(by) = recorded_by.filter(|b| !b.is_empty()) else {
        return Ok(false);
    };
    if actor.is_empty() {
        return Ok(false);
    }
    if by == actor {
        return Ok(true);
    }
    Ok(is_session_participant(rec, by)? && is_session_participant(rec, actor)?)
}

/// A park that holds a request (`parked_over`'s answer, as far as its refusal reads it).
pub(crate) struct Park {
    actor: Option<String>,
    because: Option<String>,
    parked_request: String,
}

/// `owner_stop.parked_over(cv, expectation)`: the newest park on a level of the line written after
/// every word of the owner's at or below it (their request, their retry), by append order.
pub(crate) fn parked_over(rec: &mut Rec<'_, '_>, expectation: &str) -> R<Option<Park>> {
    if expectation.is_empty() {
        return Ok(None);
    }
    let owner = owner(rec)?;
    let levels: Vec<Act> = line_up(rec, expectation)?;
    let mut fresh: i64 = -1;
    for level in &levels {
        if owner.is_some() && level.actor == owner {
            fresh = fresh.max(level.seq);
        }
        let acts = rec.children(&level.id)?;
        for a in &acts {
            if a.is(WORK_RETRIED) && owner.is_some() && a.actor == owner {
                fresh = fresh.max(a.seq);
            }
        }
        // `max(parks, key=pos)`: the first of the greatest, and every seq is its own.
        let newest = acts
            .iter()
            .filter(|a| a.is(WORK_PARKED))
            .fold(None::<&Act>, |best, a| match best {
                Some(b) if b.seq >= a.seq => Some(b),
                _ => Some(a),
            });
        if let Some(p) = newest
            && p.seq > fresh
        {
            return Ok(Some(Park {
                actor: p.actor.clone(),
                because: p.because.clone(),
                parked_request: level.id.clone(),
            }));
        }
    }
    Ok(None)
}

/// `owner_stop.why(cv, park)`.
pub(crate) fn stop_words(rec: &mut Rec<'_, '_>, park: &Park) -> R<String> {
    let who = match park.actor.as_deref().filter(|a| !a.is_empty()) {
        Some(a) => alias(rec, a)?,
        None => "the owner".to_owned(),
    };
    let said = park.because.as_deref().unwrap_or("").trim_matches(is_py_space);
    let mut out = format!("{who} stopped this work (request {})", park.parked_request);
    if !said.is_empty() {
        out.push_str(&format!(": {said}"));
    }
    out.push_str(". Nothing restarts it by itself: only a new request of the owner's, continuing it, does");
    Ok(out)
}

/// The `under` check `_operation` makes before the branch, for an op that takes none.
fn under_not_taken(args: &Py, op: &str) -> R<Option<Answer>> {
    if text_arg(args, "under")?.is_empty() {
        return Ok(None);
    }
    Ok(Some(structured(
        op,
        "lineage",
        format!("`under` is not taken by {op}"),
        vec![format!("call {op} without `under`")],
        None,
    )))
}

/// A Persona or Workflow named to govern the request: it must be one, and stand.
fn governing(rec: &mut Rec<'_, '_>, args: &Py, kind: &str, word: &str) -> R<Result<Option<String>, Answer>> {
    let named = text_arg(args, kind)?;
    if named.is_empty() {
        return Ok(Ok(None));
    }
    if !is_kind(rec, &named, kind)? {
        return Ok(Err(plain_refusal(format!("{} is not a {word}", repr(&named)?))));
    }
    let stands = standings(rec, std::slice::from_ref(&named))?
        .get(&named)
        .is_some_and(|s| s.0);
    if !stands {
        return Ok(Err(plain_refusal(format!(
            "{word} {} does not stand, so it cannot govern a request",
            repr(&named)?
        ))));
    }
    Ok(Ok(Some(named)))
}

/// The `record_request` branch, and `_operate`'s `rendering` of its Turn.
pub(crate) fn record_request(
    rec: &mut Rec<'_, '_>,
    grant: &Grant,
    args: &Py,
    world: &mut World<'_>,
) -> R<Answer> {
    let w = who(grant)?;
    if grant.scope != "manual-session" {
        return fwd("record_request outside a hand-started session");
    }
    if let Some(refused) = under_not_taken(args, "record_request")? {
        return Ok(refused);
    }
    // `_named_conversation`.
    let asked = text_arg(args, "conversation")?;
    if asked.is_empty() || !is_kind(rec, &asked, "conversation")? {
        return Ok(plain_refusal(format!(
            "{} is not a Conversation in this record",
            repr(&asked)?
        )));
    }
    let said = text_arg(args, "text")?;
    if said.is_empty() {
        return Ok(plain_refusal("a recorded request needs its text".into()));
    }
    let note = text_arg(args, "requester_note")?;
    let repository = text_arg(args, "repository")?;
    let branch = text_arg(args, "branch")?;
    let mut lines = vec![said.clone()];
    if !note.is_empty() {
        lines.push(format!("Requester note: {note}"));
    }
    let authorized = match authorization(args.get("authorized_by"), None)? {
        Ok(a) => a,
        Err(why) => {
            return Ok(structured(
                "record_request",
                "validation",
                why,
                vec!["authorized_by = {\"source\": \"owner-in-chat\", \"note\": \"...\"}".into()],
                None,
            ));
        }
    };
    if let Some(a) = &authorized {
        let source = match a.get("source").and_then(Py::as_str) {
            Some("owner-in-chat") => "the owner in chat".to_owned(),
            Some("request") => match a.get("request") {
                Some(Py::Str(r)) => format!("request {r}"),
                _ => return fwd("an authorization naming no request"),
            },
            Some("none") => "nobody".to_owned(),
            _ => return fwd("an authorization source this can't word"),
        };
        let mut line = format!("Authorized by {source}");
        if let Some(Py::Str(n)) = a.get("note").filter(|n| n.truthy()) {
            line.push_str(&format!(" ({n})"));
        }
        line.push_str(&format!("; executed by {}.", alias(rec, &w.actor)?));
        lines.push(line);
    }
    if !repository.is_empty() {
        lines.push(format!("Repository: {repository}"));
    }
    if !branch.is_empty() {
        lines.push(format!("Branch: {branch}"));
    }
    let mut follow_up = match follow_up_checked(args.get("follow_up"))? {
        Ok(f) => f,
        Err(why) => return Ok(plain_refusal(why)),
    };
    let parent = text_arg(args, "parent")?;
    let parent = Some(parent).filter(|p| !p.is_empty());
    if let Some(p) = parent.as_deref() {
        // NOTHING NEW IS RECORDED UNDER WORK THE OWNER STOPPED, read in the write's transaction.
        if let Some(park) = parked_over(rec, p)? {
            let why = stop_words(rec, &park)?;
            return Ok(plain_refusal(format!("{why}; nothing may be recorded under it")));
        }
        let from = rec.act(Some(p))?;
        let ok = match &from {
            Some(f) if f.is(EXPECTATION) => {
                session_side(rec, f.actor.as_deref(), &w.actor)?
                    && f.detail_get("manual_session")?.is_some_and(Py::truthy)
            }
            _ => false,
        };
        if !ok {
            return Ok(plain_refusal(
                "parent must name a request recorded by this session participant".into(),
            ));
        }
        let inherited = follow_up_for(rec, p)?;
        if args.get("follow_up").is_some() && follow_up.breadth() > inherited.breadth() {
            return Ok(plain_refusal(
                "follow-up permission is the owner's; a child cannot widen the permission it was \
                 asked with"
                    .into(),
            ));
        }
        follow_up = inherited;
    }
    let persona = match governing(rec, args, "persona", "Persona")? {
        Ok(p) => p,
        Err(refused) => return Ok(refused),
    };
    let workflow = match governing(rec, args, "workflow", "Workflow")? {
        Ok(w) => w,
        Err(refused) => return Ok(refused),
    };
    let runtime = text_arg(args, "runtime")?;
    let mut detail = pyjson::dict([
        ("expects", Py::str("result")),
        ("manual_session", Py::Bool(true)),
        ("session_execution", Py::opt_str(grant.execution.as_deref())),
    ]);
    if follow_up != FollowUp::Ask {
        if matches!(follow_up, FollowUp::Depth(d) if d >= i128::from(i64::MAX)) {
            return fwd("a follow-up depth too large to hold");
        }
        detail.set("follow_up", follow_up.to_py());
    }
    if let Some(p) = &persona {
        detail.set("persona", Py::str(p));
    }
    if let Some(wf) = &workflow {
        detail.set("workflow", Py::str(wf));
        detail.set("governed", Py::List(vec![Py::str(wf)]));
    }
    if !runtime.is_empty() {
        detail.set("runtime", Py::str(&runtime));
    }
    if !note.is_empty() {
        detail.set("requester_note", Py::str(&note));
    }
    if let Some(a) = &authorized {
        detail.set("authorized_by", a.clone());
    }
    if !repository.is_empty() {
        detail.set("repository", Py::str(&repository));
    }
    if !branch.is_empty() {
        detail.set("branch", Py::str(&branch));
    }
    let text = lines.join("\n\n");
    let parts = vec![pyjson::dict([("type", Py::str("text")), ("text", Py::str(&text))])];
    let turn = say(rec, world, &asked, &w.actor, parts, None, &w.wrote, Vec::new())?;
    let because = if note.is_empty() { &said } else { &note };
    let expectation = act(
        rec,
        world,
        &w.actor,
        EXPECTATION,
        Some(&asked),
        Some(&turn),
        None,
        Py::str(because),
        parent.as_deref(),
        vec![Py::str(&w.actor)],
        detail,
    )?;
    let recorded = act(
        rec,
        world,
        &w.actor,
        REQUEST_RECORDED,
        Some(&asked),
        Some(&turn),
        Some((&grant.execution, &grant.runtime)),
        Py::str("request entered from a hand-started session"),
        Some(&expectation),
        vec![Py::str(&expectation)],
        pyjson::dict([
            ("repository", Py::opt_str(Some(repository.as_str()).filter(|r| !r.is_empty()))),
            ("branch", Py::opt_str(Some(branch.as_str()).filter(|b| !b.is_empty()))),
        ]),
    )?;
    let rendering = rendering(rec, world, &text)?;
    Ok(Answer {
        status: 200,
        body: pyjson::dict([
            ("ok", Py::Bool(true)),
            ("conversation", Py::str(&asked)),
            ("turn", Py::str(&turn)),
            ("expectation", Py::str(&expectation)),
            ("recorded", Py::str(&recorded)),
            ("rendering", rendering),
        ]),
    })
}
