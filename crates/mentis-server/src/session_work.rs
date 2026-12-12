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

use crate::artifacts::{
    Act, Grant, R, Rec, fwd, is_finding, repr, spelled_arg, standings, text_arg,
};
use crate::contribute::{alias, authorization};
use crate::leases::{Answer, is_py_space, plain_refusal, structured};
use crate::turns::{
    EXPECTATION, FollowUp, SUPERSEDES, World, act, follow_up_checked, follow_up_for, line_up,
    links_from, owner, rendering, say, who,
};
use mentis_record::write::WriteError;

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

/// `session_identity.lineage`'s look: the runtime and claimed host of each of its session starts.
const SESSION_STARTS: &str = "SELECT DISTINCT runtime, json_extract(detail, '$.host_claimed') \
     FROM operational WHERE actor = ?1 AND act = 'manual-session-started'";

pub const STATEMENTS: [&str; 5] =
    [STARTED_A_SESSION, OFFERS_NAMING, REF_MARK, OFFERS_AFTER, SESSION_STARTS];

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

/// `session_identity.lineage(cv, pid)`: `(runtime, host label)` when `pid` is the default
/// Participant of one runtime on one host (or a later `-<n>` of it), as every session start says.
/// A start that claimed no host is labelled by this machine's name in Python: forwarded.
fn lineage(rec: &mut Rec<'_, '_>, pid: &str) -> R<Option<(String, String)>> {
    let mut pairs: Vec<(Option<String>, Option<String>)> = Vec::new();
    rec.tx.query(SESSION_STARTS, &[Param::Text(pid)], &mut |row| {
        pairs.push((
            row.value(0)?.text().map(str::to_owned),
            row.value(1)?.text().map(str::to_owned),
        ));
        Ok(Flow::Continue)
    })?;
    if pairs.len() != 1 {
        return Ok(None);
    }
    let (Some(runtime), host) = pairs.pop().unwrap() else {
        return Ok(None);
    };
    let Some(host) = host else {
        return fwd("a session start that claimed no host");
    };
    if !runtime.is_ascii() || !host.is_ascii() {
        return fwd("a runtime or host label that is not ASCII");
    }
    let label = crate::session_grant::host_label(&host);
    let base = crate::session_grant::default_alias(&runtime, &label);
    let name = alias(rec, pid)?;
    let drifted = name
        .strip_prefix(base.as_str())
        .and_then(|rest| rest.strip_prefix('-'))
        .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
    if name != base && !drifted {
        return Ok(None);
    }
    Ok(Some((runtime, label)))
}

/// `_session_side(cv, recorded_by, actor)`: the same agent only (release review A-1) -- its own
/// Participant, the shared @ManualSession of before, or an earlier identity of the same runtime
/// on the same host (`lineage`).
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
    if !is_session_participant(rec, actor)? {
        return Ok(false);
    }
    if alias(rec, by)? == SESSION_PARTICIPANT {
        return Ok(true);
    }
    let Some(mine) = lineage(rec, actor)? else {
        return Ok(false);
    };
    Ok(lineage(rec, by)? == Some(mine))
}

/// A park that holds a request (`parked_over`'s answer, as far as its refusal reads it).
pub(crate) struct Park {
    actor: Option<String>,
    because: Option<String>,
    parked_request: String,
    /// When the park was written (its act's `at`).
    pub(crate) at: f64,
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
        // only its retries and parks (`Rec::kinds_under`): a request below must not move with
        // the runs of the requests above it
        let acts = rec.kinds_under(&level.id, &[WORK_RETRIED, WORK_PARKED])?;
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
                at: p.at,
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
pub(crate) fn under_not_taken(args: &Py, op: &str) -> R<Option<Answer>> {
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
    let named = spelled_arg(args, kind)?;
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

/// `cv.ensure_writable(conversation)`'s refusal as the route answers it: 409, the refusal's words,
/// `refused: true`, `kind: ConversationNotWritable`.
pub(crate) fn not_writable(rec: &mut Rec<'_, '_>, conversation: &str) -> R<Option<Answer>> {
    match rec.tx.ensure_writable(&[conversation]) {
        Ok(()) => Ok(None),
        Err(WriteError::NotWritable {
            code,
            conversation,
            error,
            ..
        }) => Ok(Some(Answer {
            status: 409,
            body: pyjson::dict([
                ("error", Py::str(error)),
                ("code", Py::str(code)),
                ("conversation", Py::str(conversation)),
                ("refused", Py::Bool(true)),
                ("kind", Py::str("ConversationNotWritable")),
            ]),
        })),
        Err(e) => Err(e.into()),
    }
}

/// `cv.version_refusal(conversation)` raised from `say`, as the route answers it: 400, its words,
/// `kind: Refused`.
pub(crate) fn a_version(rec: &mut Rec<'_, '_>, conversation: &str) -> R<Option<Answer>> {
    Ok(version_of(rec, conversation)?.map(|root| Answer {
        status: 400,
        body: pyjson::dict([
            ("error", Py::str(version_words(conversation, &root))),
            ("kind", Py::str("Refused")),
        ]),
    }))
}

/// `version_refusal`'s words.
pub(crate) fn version_words(conversation: &str, root: &str) -> String {
    format!(
        "{conversation} is a later version of conversation {root} (its name), not a \
         conversation of its own; name {root} instead"
    )
}

/// The Conversation this is a later version of, when it is one: `corpus.history(eid)[0]`, back
/// along the newest superseding link of each version.
pub(crate) fn version_of(rec: &mut Rec<'_, '_>, conversation: &str) -> R<Option<String>> {
    let Some(e) = rec.entry(conversation)? else {
        return Ok(None);
    };
    if e.family.as_deref() != Some("entry") || e.def_name.as_deref() != Some("conversation") {
        return Ok(None);
    }
    if links_from(rec, conversation, SUPERSEDES)?.is_empty() {
        return Ok(None);
    }
    let mut root = conversation.to_owned();
    let mut seen = vec![root.clone()];
    loop {
        let mut older = None;
        for (link, to) in links_from(rec, &root, SUPERSEDES)? {
            if !rec.links_to(&link, SUPERSEDES)?.is_empty() {
                return fwd("a version line with a superseded link (history's own walk)");
            }
            older = Some(to);
        }
        match older {
            Some(o) if !seen.contains(&o) => {
                seen.push(o.clone());
                root = o;
            }
            _ => break,
        }
    }
    Ok(Some(root))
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
    let asked = spelled_arg(args, "conversation")?;
    if asked.is_empty() || !is_kind(rec, &asked, "conversation")? {
        return Ok(plain_refusal(format!(
            "{} is not a Conversation in this record",
            repr(&asked)?
        )));
    }
    let said = spelled_arg(args, "text")?;
    if said.is_empty() {
        return Ok(plain_refusal("a recorded request needs its text".into()));
    }
    let note = spelled_arg(args, "requester_note")?;
    let repository = spelled_arg(args, "repository")?;
    let branch = spelled_arg(args, "branch")?;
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
    let parent = spelled_arg(args, "parent")?;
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
    let runtime = spelled_arg(args, "runtime")?;
    // WHAT THE REQUEST WAS MADE WITH (D3c): content parts after its text, an attachment as the
    // `adm-` it is held as, so whoever carries the request is offered it (`asked_with`).
    let attached = match args.get("parts") {
        Some(given) if given.truthy() => match crate::turns::carried_parts(
            rec,
            grant,
            given,
            "a recorded request",
            false,
            world.exact,
        )? {
            Ok(parts) => parts,
            Err(refused) => return Ok(refused),
        },
        _ => Vec::new(),
    };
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
    // `say`'s own refusals, asked before it writes: the Conversation in Trash or deleted
    // (`ensure_writable`, 409), then a later version of one (`version_refusal`, 400 at the route).
    if let Some(refused) = not_writable(rec, &asked)? {
        return Ok(refused);
    }
    if let Some(refused) = a_version(rec, &asked)? {
        return Ok(refused);
    }
    let text = lines.join("\n\n");
    let mut parts = vec![pyjson::dict([("type", Py::str("text")), ("text", Py::str(&text))])];
    let turn = if attached.is_empty() {
        say(rec, world, &asked, &w.actor, parts, None, &w.wrote, Vec::new())?
    } else {
        parts.extend(attached);
        let (now, new_id) = (world.now, &mut *world.new_id);
        crate::turns::say_written(
            rec, now, new_id, &asked, &w.actor, parts, None, &w.wrote, Vec::new(), false, true,
        )?
    };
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

// -- take_up ----------------------------------------------------------------------------------------

const WORK_DISMISSED: &str = "work-dismissed";
const WORK_PURSUED: &str = "work-pursued";
const OFFERED: &str = "reconsideration-offered";
const MET: &str = "expectation-met";
const ASSIGNED: &str = "expectation-assigned";
const GRANTED: &str = "session-coordination-granted";
const REVOKED: &str = "session-coordination-revoked";
const TAKE_UP_NOTE: &str = "assigned to this session; nothing was dispatched. Close it with \
     record_outcome; side work found while doing it is recorded with record_discovered_work under it";

/// The offers naming a request in their `about`, by the reference index (`act:<act>` rows,
/// `idx_ref_index_target`).
const OFFERS_NAMING: &str = "SELECT src FROM ref_index WHERE target = ?1 \
     AND kind = 'act:reconsideration-offered'";
/// How far into the acts the reference index has read (`ref_index_mark`).
const REF_MARK: &str = "SELECT op_seq FROM ref_index_mark WHERE one = 1";
/// The offers written after the index's mark (a writer that did not keep it, a crash), by `seq`.
const OFFERS_AFTER: &str = "SELECT id FROM operational WHERE seq > ?1 \
     AND act = 'reconsideration-offered' ORDER BY seq";

/// `stable sort by at`: an act whose `at` isn't a number forwards (Python can't compare it).
fn by_at(mut acts: Vec<Act>) -> R<Vec<Act>> {
    if acts.iter().any(|a| a.at.is_nan()) {
        return fwd("an act whose `at` isn't a number");
    }
    acts.sort_by(|a, b| a.at.total_cmp(&b.at));
    Ok(acts)
}

/// `cv.assigned_carrier(expectation)`: (carrier, its assignment act), the latest by `at`.
pub(crate) fn assigned_carrier(rec: &mut Rec<'_, '_>, exp: &Act) -> R<(Option<String>, Option<String>)> {
    let mut acts = Vec::new();
    // only its assignments (`Rec::kinds_under`): who carries a request is read by the requests
    // it delegated, which must not move with its runs
    for a in rec.kinds_under(&exp.id, &[ASSIGNED])? {
        if a.about.truthy() {
            acts.push(a);
        }
    }
    let acts = by_at(acts)?;
    if let Some(last) = acts.last() {
        return Ok((carrier_of(last)?, Some(last.id.clone())));
    }
    if exp.about.truthy() {
        return Ok((carrier_of(exp)?, None));
    }
    Ok((None, None))
}

/// `about[0]`, a reference or nothing.
fn carrier_of(a: &Act) -> R<Option<String>> {
    match a.about_first()? {
        None | Some(Py::None) => Ok(None),
        Some(Py::Str(s)) => Ok(Some(s.clone())),
        Some(_) => fwd("a carrier that isn't a reference"),
    }
}

/// `_taken_up_by(cv, expectation, actor)`.
pub(crate) fn taken_up_by(rec: &mut Rec<'_, '_>, exp: &Act, actor: &str) -> R<bool> {
    let (carrier, assignment) = assigned_carrier(rec, exp)?;
    if !session_side(rec, carrier.as_deref(), actor)? {
        return Ok(false);
    }
    for a in rec.children(&exp.id)? {
        if Some(&a.id) == assignment.as_ref() && a.detail_get("taken_up")?.is_some_and(Py::truthy) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// `session_grants.granted(cv, request, participant)`: the owner's grant in force, by `at`.
pub(crate) fn granted(rec: &mut Rec<'_, '_>, request: &str, participant: &str) -> R<bool> {
    if participant.is_empty() || request.is_empty() {
        return Ok(false);
    }
    let acts: Vec<Act> = rec
        .children(request)?
        .into_iter()
        .filter(|a| a.is(GRANTED) || a.is(REVOKED))
        .collect();
    let mut revoked: Vec<Option<String>> = Vec::new();
    for a in &acts {
        if a.is(REVOKED) {
            revoked.push(match a.detail_get("grant")? {
                None | Some(Py::None) => None,
                Some(Py::Str(s)) => Some(s.clone()),
                Some(_) => return fwd("a revocation naming something odd"),
            });
        }
    }
    let standing: Vec<Act> = acts
        .into_iter()
        .filter(|a| a.is(GRANTED) && !revoked.contains(&Some(a.id.clone())))
        .collect();
    for g in standing {
        if matches!(g.detail_get("participant")?, Some(Py::Str(p)) if p == participant) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// `_session_carries(cv, expectation, actor)`.
pub(crate) fn session_carries(rec: &mut Rec<'_, '_>, expectation: &str, actor: &str) -> R<bool> {
    if let Some(exp) = rec.expectation(Some(expectation))? {
        if session_side(rec, exp.actor.as_deref(), actor)?
            && exp.detail_get("manual_session")?.is_some_and(Py::truthy)
        {
            return Ok(true);
        }
        if taken_up_by(rec, &exp, actor)? {
            return Ok(true);
        }
    }
    granted(rec, expectation, actor)
}

/// A carried request and its Conversation.
pub(crate) type Carried = (String, Option<String>);

/// `_operation`'s `under` for a session op that takes it: the carried request and its
/// Conversation, or the ownership refusal.
pub(crate) fn carried(
    rec: &mut Rec<'_, '_>,
    args: &Py,
    op: &str,
    actor: &str,
) -> R<Result<Option<Carried>, Answer>> {
    let under = text_arg(args, "under")?;
    if under.is_empty() {
        return Ok(Ok(None));
    }
    if !session_carries(rec, &under, actor)? {
        return Ok(Err(structured(
            op,
            "ownership",
            format!(
                "`under` names {}, which is not a request a hand-started session recorded, nor \
                 side work one took up",
                repr(&under)?
            ),
            vec![
                "record_request(conversation, text, authorized_by) to record the request you are \
                 working on, then pass its `expectation` as `under`"
                    .into(),
                "contribute(kind, text) to keep what you found without carrying anything".into(),
            ],
            Some("the owner, by asking for the work in Mentis".into()),
        )));
    }
    let Some(carrying) = rec.act(Some(&under))? else {
        return fwd("`under` granted on a request the record doesn't hold");
    };
    Ok(Ok(Some((under, carrying.conversation))))
}

/// `worker.SESSION_CARRIED_UNDER`: what a hand-started session does with a request as its carried
/// work, as a run does with the request it carries.
pub const SESSION_CARRIED_UNDER: [&str; 12] = [
    "respond",
    "request_decision",
    "request_input",
    "answer",
    "timer",
    "await_work",
    "return_artifact",
    "propose_revision",
    "read_artifact",
    "record_verdict",
    "workspace_objects",
    "submit_job",
];

/// `worker.session_carried_grant(cv, grant, name, args)`: the ONE place a session's carried call
/// becomes a carried call. For a hand-started session calling one of [`SESSION_CARRIED_UNDER`]:
/// with `under` verified ([`session_carries`]), the grant with that request as `expectation` and
/// its Conversation as `conversation` -- what a run dispatched to carry it holds -- and the
/// arguments without `under`, so every op reads it as it reads a run's call; without `under`, the
/// grant carrying nothing. `Ok(None)` for any other grant or op (unchanged); `Err` the ownership
/// refusal, nothing read further.
pub(crate) fn carried_grant(
    rec: &mut Rec<'_, '_>,
    grant: &Grant,
    op: &str,
    args: &Py,
) -> R<Result<Option<(Grant, Py)>, Answer>> {
    if grant.scope != "manual-session" || !SESSION_CARRIED_UNDER.contains(&op) {
        return Ok(Ok(None));
    }
    let actor = grant.participant.clone().unwrap_or_default();
    let under = match carried(rec, args, op, &actor)? {
        Ok(under) => under,
        Err(refused) => return Ok(Err(refused)),
    };
    let mut carrying = grant.clone();
    (carrying.expectation, carrying.conversation) = match &under {
        Some((request, conversation)) => (Some(request.clone()), conversation.clone()),
        None => (None, None),
    };
    let args = match args {
        Py::Dict(items) => Py::Dict(items.iter().filter(|(k, _)| k != "under").cloned().collect()),
        other => other.clone(),
    };
    Ok(Ok(Some((carrying, args))))
}

/// `discovery(cv, expectation)`: the original request and the generations of findings above.
pub(crate) fn discovery(rec: &mut Rec<'_, '_>, expectation: &str) -> R<(Option<String>, i64)> {
    let line = line_up(rec, expectation)?;
    let mut generation = 0;
    for a in &line {
        if is_finding(rec, a)? {
            generation += 1;
        }
    }
    Ok((line.last().map(|a| a.id.clone()), generation))
}

/// The decision's own `expectation-met` by the person it was asked of, chosen by `which`.
fn met_of(rec: &mut Rec<'_, '_>, decision: Option<&str>, which: &str) -> R<Option<Act>> {
    let Some(exp) = rec.act(decision)? else {
        return Ok(None);
    };
    if !exp.about.truthy() {
        return Ok(None);
    }
    let asked = match exp.about_first()? {
        Some(Py::Str(s)) => Some(s.clone()),
        Some(Py::None) | None => None,
        Some(_) => return fwd("a decision asked of something odd"),
    };
    for a in rec.children(&exp.id)? {
        if !a.is(MET) || a.actor != asked {
            continue;
        }
        let hit = match which {
            "selections" => match &a.detail {
                Py::Dict(items) => items.iter().any(|(k, _)| k == "selections"),
                d if !d.truthy() => false,
                _ => return fwd("an act whose `detail` isn't an object"),
            },
            _ => a.detail_get("withdrawn")?.is_some_and(Py::truthy),
        };
        if hit {
            return Ok(Some(a));
        }
    }
    Ok(None)
}

/// `selections.get(finding)` of a resolution.
fn selection(done: &Act, finding: &str) -> R<Option<Py>> {
    match done.detail_get("selections")? {
        Some(Py::Dict(items)) => Ok(items.iter().find(|(k, _)| k == finding).map(|(_, v)| v.clone())),
        _ => fwd("a resolution whose selections aren't an object"),
    }
}

/// The offers naming `finding`, in write order: the reference index, and what was written after
/// its mark.
pub(crate) fn offers_naming(rec: &mut Rec<'_, '_>, finding: &str) -> R<Vec<Act>> {
    let mut ids: Vec<String> = Vec::new();
    rec.tx
        .query(OFFERS_NAMING, &[Param::Text(finding)], &mut |row| {
            if let Some(id) = crate::artifacts::text_col(row, 0)? {
                ids.push(id);
            }
            Ok(Flow::Continue)
        })?;
    let mut mark: i64 = 0;
    rec.tx.query(REF_MARK, &[], &mut |row| {
        mark = row.value(0)?.integer().unwrap_or(0);
        Ok(Flow::Stop)
    })?;
    rec.tx
        .query(OFFERS_AFTER, &[Param::Integer(mark)], &mut |row| {
            if let Some(id) = crate::artifacts::text_col(row, 0)? {
                ids.push(id);
            }
            Ok(Flow::Continue)
        })?;
    let mut out: Vec<Act> = Vec::new();
    for id in ids {
        if out.iter().any(|a| a.id == id) {
            continue;
        }
        if let Some(a) = rec.act(Some(&id))?.filter(|a| a.is(OFFERED)) {
            out.push(a);
        }
    }
    out.sort_by_key(|a| a.seq);
    Ok(out)
}

/// `owner_decided(cv, finding)`: what the owner said of it that permission may not override.
pub(crate) fn owner_decided(rec: &mut Rec<'_, '_>, finding: &str) -> R<Option<&'static str>> {
    if rec.children(finding)?.iter().any(|a| a.is(WORK_DISMISSED)) {
        return Ok(Some("dismissed"));
    }
    let mut latest: Option<Py> = None;
    for offer in offers_naming(rec, finding)? {
        let named = match offer.detail_get("findings")? {
            None | Some(Py::None) => false,
            Some(Py::List(items)) => items.iter().any(|i| i.as_str() == Some(finding)),
            Some(_) => return fwd("an offer whose findings aren't a list"),
        };
        if !named {
            continue;
        }
        let decision = match offer.detail_get("decision_expectation")? {
            Some(Py::Str(s)) => Some(s.clone()),
            Some(Py::None) => None,
            _ => return fwd("an offer naming no decision"),
        };
        let Some(done) = met_of(rec, decision.as_deref(), "selections")? else {
            if met_of(rec, decision.as_deref(), "withdrawn")?.is_some() {
                latest = Some(Py::str("withdrawn"));
                continue;
            }
            return Ok(Some("awaiting the owner's decision"));
        };
        if let Some(v) = selection(&done, finding)?.filter(Py::truthy) {
            latest = Some(v);
        }
    }
    Ok(match latest.as_ref().and_then(Py::as_str) {
        Some("withdrawn") => Some("in a decision the owner withdrew"),
        Some("defer") => Some("kept deferred"),
        _ => None,
    })
}

/// `owner_selected(cv, finding)`: the owner's resolved choice to pursue it (its `work-pursued`).
pub(crate) fn owner_selected(rec: &mut Rec<'_, '_>, finding: &str) -> R<Option<String>> {
    for a in rec.children(finding)? {
        if !a.is(WORK_PURSUED) {
            continue;
        }
        let decision = match a.detail_get("decision")? {
            None | Some(Py::None) => None,
            Some(Py::Str(s)) => Some(s.clone()),
            Some(_) => return fwd("a pursuit naming something odd"),
        };
        if let Some(done) = met_of(rec, decision.as_deref(), "selections")?
            && done.actor == a.actor
            && selection(&done, finding)?.as_ref().and_then(Py::as_str) == Some("pursue")
        {
            return Ok(Some(a.id.clone()));
        }
    }
    Ok(None)
}

/// `pursuit_permitted(cv, finding)`: its origin when the owner's permission covers it.
pub(crate) fn pursuit_permitted(rec: &mut Rec<'_, '_>, finding: &Act) -> R<Option<Option<String>>> {
    if !is_finding(rec, finding)? || owner_decided(rec, &finding.id)?.is_some() {
        return Ok(None);
    }
    let (origin, generation) = discovery(rec, &finding.id)?;
    let ok = match follow_up_for(rec, &finding.id)? {
        FollowUp::Unrestricted => true,
        FollowUp::Depth(d) => i128::from(generation) <= d,
        FollowUp::Ask => false,
    };
    Ok(ok.then_some(origin))
}

/// `cv.governed_named(expectation)`: the newest assignment that says, else the request's own.
pub(crate) fn governed_named(rec: &mut Rec<'_, '_>, exp: &Act) -> R<Vec<Py>> {
    let acts = by_at(rec.children(&exp.id)?)?;
    let listed = |v: &Py| -> R<Vec<Py>> {
        match v {
            Py::None => Ok(Vec::new()),
            Py::List(items) => Ok(items.clone()),
            v if !v.truthy() => Ok(Vec::new()),
            _ => fwd("governed material that isn't a list"),
        }
    };
    // `sorted(..., key=at, reverse=True)`: newest first, equal `at`s in write order.
    let mut acts = acts;
    acts.sort_by(|x, y| y.at.total_cmp(&x.at));
    let says = |a: &Act| matches!(&a.detail, Py::Dict(items) if items.iter().any(|(k, _)| k == "governed"));
    if let Some(a) = acts.iter().find(|a| a.is(ASSIGNED) && says(a)) {
        return listed(a.detail.get("governed").unwrap_or(&Py::None));
    }
    match &exp.detail {
        Py::Dict(items) if items.iter().any(|(k, _)| k == "governed") => {
            listed(exp.detail.get("governed").unwrap_or(&Py::None))
        }
        _ => Ok(Vec::new()),
    }
}

/// `workflows_of(cv, refs)`, each with its stored name: the references whose Kind's `form`
/// declares an `activities` input.
fn workflows_of(rec: &mut Rec<'_, '_>, refs: &[Py]) -> R<Vec<Py>> {
    let mut out: Vec<(String, Py)> = Vec::new();
    for r in refs {
        let Some(id) = r.as_str().filter(|s| !s.is_empty()) else {
            continue;
        };
        let Some(e) = rec.entry(id)? else {
            continue;
        };
        if out.iter().any(|(w, _)| w == id) {
            continue;
        }
        let Some(kind) = e.def_name.clone().filter(|k| !k.is_empty()) else {
            continue;
        };
        let rows = match crate::turns::definition(rec, &kind)? {
            Some((_, body)) => match body.get("form") {
                Some(Py::Dict(items)) => items.iter().any(|(_, v)| {
                    v.is_dict() && v.get("input").and_then(Py::as_str) == Some("activities")
                }),
                _ => false,
            },
            None => false,
        };
        if rows {
            let name = match &e.body {
                Py::Dict(_) => e.body.get("name").cloned().unwrap_or(Py::None),
                _ => Py::None,
            };
            out.push((id.to_owned(), name));
        }
    }
    Ok(out
        .into_iter()
        .map(|(w, name)| pyjson::dict([("entry", Py::str(w)), ("name", name)]))
        .collect())
}

/// The `take_up` branch: discovered work the session's carried request may pursue, assigned to
/// the session, nothing dispatched.
pub(crate) fn take_up(rec: &mut Rec<'_, '_>, grant: &Grant, args: &Py, world: &mut World<'_>) -> R<Answer> {
    let w = who(grant)?;
    if grant.scope != "manual-session" {
        return fwd("take_up outside a hand-started session");
    }
    let parent = match carried(rec, args, "take_up", &w.actor)? {
        Ok(c) => c.map(|(p, _)| p),
        Err(refused) => return Ok(refused),
    };
    let picked = text_arg(args, "expectation")?;
    let Some(parent) = parent else {
        return Ok(structured(
            "take_up",
            "lineage",
            "take_up names the request this session carries in `under`, and this call names none"
                .into(),
            vec!["take_up(expectation, under=<the request you recorded with record_request>)".into()],
            None,
        ));
    };
    for line_of in [&parent, &picked] {
        if let Some(park) = parked_over(rec, line_of)? {
            let why = stop_words(rec, &park)?;
            return Ok(plain_refusal(format!("{why}; it may not be taken up")));
        }
    }
    let Some(exp) = rec.expectation(Some(&picked))? else {
        return Ok(plain_refusal(format!("{} is not a request in this record", repr(&picked)?)));
    };
    if exp.detail_get("form")?.is_some_and(Py::truthy) {
        return fwd("a question of a decision form (asked_on)");
    }
    if exp.turn.as_deref().is_none_or(str::is_empty) {
        return fwd("a request on no Turn");
    }
    if !is_finding(rec, &exp)? {
        return Ok(plain_refusal(format!(
            "{} is not discovered work in this record",
            repr(&picked)?
        )));
    }
    let mut permitted = pursuit_permitted(rec, &exp)?;
    if let Some(origin) = &permitted
        && discovery(rec, &parent)?.0 != *origin
    {
        permitted = None;
    }
    if permitted.is_none() && owner_selected(rec, &picked)?.is_none() {
        let (_, generation) = discovery(rec, &picked)?;
        let r = repr(&picked)?;
        return Ok(structured(
            "take_up",
            "governance",
            format!(
                "{r} is generation {generation} side work, and the follow-up permission on the \
                 request it was found under does not cover it, nor has the owner chosen to pursue \
                 it. It stays recorded; return to the request you carry -- the owner is asked \
                 about it once that work is finished"
            ),
            vec![
                "return to the request you carry".into(),
                format!(
                    "contribute(kind=\"proposed-work\", text, regarding=[\"{picked}\"]) to put it to \
                     the owner"
                ),
            ],
            Some("the owner, by choosing to pursue it or by granting follow-up permission on the work".into()),
        ));
    }
    // The stops, asked again in the Python's assignment transaction, are this job's own: asked
    // above, before anything was written.
    if assigned_carrier(rec, &exp)?.0.is_some() {
        return Ok(plain_refusal(format!(
            "{} is already carried; taking it up would take it from whoever has it",
            repr(&picked)?
        )));
    }
    // `owner_decided` again: in one transaction it is what `pursuit_permitted` read.
    let because = match args.get("because") {
        Some(v) if v.truthy() => match v {
            Py::Str(s) => s.clone(),
            _ => return fwd("an argument `str()` would spell"),
        },
        _ => "taken up by the session that carries its trunk".to_owned(),
    };
    let assignment = act(
        rec,
        world,
        &w.actor,
        ASSIGNED,
        exp.conversation.as_deref(),
        exp.turn.as_deref(),
        None,
        Py::str(because),
        Some(&picked),
        vec![Py::str(&w.actor)],
        pyjson::dict([
            ("picked_up_under", Py::str(&parent)),
            ("execution", Py::opt_str(grant.execution.as_deref())),
            ("manual_session", Py::Bool(true)),
            ("taken_up", Py::Bool(true)),
        ]),
    )?;
    let (_, generation) = discovery(rec, &picked)?;
    // The assignment just written says nothing governed, so what was read before it holds.
    let governed = governed_named(rec, &exp)?;
    let workflow = workflows_of(rec, &governed)?;
    Ok(Answer {
        status: 200,
        body: pyjson::dict([
            ("ok", Py::Bool(true)),
            ("expectation", Py::str(&picked)),
            ("assignment", Py::str(&assignment)),
            ("under", Py::str(&parent)),
            ("generation", Py::int(generation)),
            ("workflow", Py::List(workflow)),
            ("note", Py::str(TAKE_UP_NOTE)),
        ]),
    })
}
