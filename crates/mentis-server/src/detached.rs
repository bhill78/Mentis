//! `arm_detached` on the M2 writer (`worker.py`'s branch around `operational.detached.arm`):
//! the run's current carrier records a detached helper on the request it carries, with its
//! deadline, where it reports and the digest of its one-time report token. **The token is answered
//! once and never persisted**: only its SHA-256 is in the record, and the operation key keeps the
//! answer without it (`opkeys::kept`). Nothing here starts, monitors or checks a process.

use std::path::Path;

use mentis_record::pyjson::{self, Py};
use mentis_record::write::{Txn, WriteError};
use sha2::{Digest, Sha256};

use crate::artifacts::{Grant, R, Rec, Stop, fwd};
use crate::leases::{Answer, Forward, is_py_space, plain_refusal};
use crate::turns::{CONTRIBUTION, Dispatch, EXPECTATION, World, act, say, who};

pub(crate) const ARMED: &str = "detached-armed";
const REPORTED: &str = "detached-reported";
/// `detached.RESULTS`.
const RESULTS: [&str; 4] = ["succeeded", "failed", "rolled_back", "unknown"];
/// `detached.DEADLINE_MOST_S`: the longest a helper is waited for.
pub(crate) const DEADLINE_MOST_S: i32 = 6 * 3600;

const NOTE: &str = "Give report_token and report_url only to this helper: report_url is this \
     server's own address, so it reports nowhere else. It can report once. If it has not \
     reported by expires_at, it no longer counts as continuing this request. Mentis does not \
     start, monitor or check it.";

/// `isinstance(value, str) and value.strip()`.
pub(crate) fn said<'a>(args: &'a Py, name: &str) -> Option<&'a str> {
    match args.get(name) {
        Some(Py::Str(s)) => Some(s.trim_matches(is_py_space)).filter(|s| !s.is_empty()),
        _ => None,
    }
}

/// The request a run arms from, and where: what `arm_detached` and `submit_job` both check.
pub(crate) struct Arming {
    pub actor: String,
    pub parent: String,
    pub conversation: Option<String>,
    pub post: String,
    pub arming_run: Py,
    /// The carried request's own asking post (`turn`), where a `submit_job` without an
    /// `arming_post` is armed (B4a), as `initiate_release` always is.
    pub request_post: Option<String>,
}

/// Who may arm on this request and from which post: only its current carrier, from its own
/// promise post in the request's own thread, on a request still open ([`armed_from`]). `op`
/// words a refusal.
pub(crate) fn arming(rec: &mut Rec<'_, '_>, grant: &Grant, op: &str) -> R<Result<Arming, Answer>> {
    let w = who(grant)?;
    let carrier_needed =
        || plain_refusal(format!("{op} needs this request's current carrier"));
    let Some(parent) = w.parent.clone().filter(|p| !p.is_empty()) else {
        return Ok(Err(carrier_needed()));
    };
    let Some(exp) = rec.act(Some(&parent))? else {
        return fwd("no such expectation, which Python words");
    };
    let (carrier, _) = crate::session_work::assigned_carrier(rec, &exp)?;
    let session_carries =
        grant.scope == "manual-session" && crate::session_work::granted(rec, &parent, &w.actor)?;
    if carrier.as_deref() != Some(w.actor.as_str()) && !session_carries {
        return Ok(Err(carrier_needed()));
    }
    if !exp.is(EXPECTATION) {
        return Ok(Err(plain_refusal(format!(
            "{op} needs the request this run carries"
        ))));
    }
    Ok(Ok(Arming {
        actor: w.actor,
        parent,
        conversation: exp.conversation.clone(),
        post: String::new(),
        arming_run: Py::None,
        request_post: exp.turn.clone(),
    }))
}

/// Where an omitted `arming_post` arms ([`armed_from`]).
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Unnamed {
    /// Refused: `arm_detached`, as its Python twin (`operational.detached.arm`) words it.
    Refused,
    /// The carried request's own asking post: `submit_job` (native only). A run whose Work
    /// grants only `submit_job` holds no `respond`, so it could never author a promise post of
    /// its own to arm from (B4a); the request it carries is the one place its report belongs.
    RequestPost,
}

/// The arming post and the request's state, checked once `what` has been: the post is the
/// carrier's own promise in the request's thread (or, where `unnamed` allows and none is named,
/// the carried request's own asking post), and the request is not met.
pub(crate) fn armed_from(
    rec: &mut Rec<'_, '_>,
    grant: &Grant,
    args: &Py,
    mut armed: Arming,
    placing: &str,
    unnamed: Unnamed,
) -> R<Result<Arming, Answer>> {
    let promise_refused = || {
        plain_refusal("arming_post must be your promise post in this request's conversation".into())
    };
    let named = args.get("arming_post");
    let post = match named {
        Some(Py::Str(post)) => {
            let Some(entry) = rec.entry(post)? else {
                return Ok(Err(promise_refused()));
            };
            if entry.family.as_deref() != Some("entry")
                || entry.def_name.as_deref() != Some(CONTRIBUTION)
                || crate::thread_placement::conversation_of(rec, post)? != armed.conversation
                || entry.attributed_to.as_deref() != Some(armed.actor.as_str())
            {
                return Ok(Err(promise_refused()));
            }
            // AND WITHIN THE THREAD OF THE REQUEST BEING ARMED: a promise post of other work
            // would put this operation's report under that work.
            if let Some(misplaced) = crate::thread_placement::placement_refusal(
                rec,
                &armed.parent,
                post,
                None,
                placing,
            )? {
                return Ok(Err(plain_refusal(misplaced)));
            }
            post.clone()
        }
        // NAMED BY NOBODY: only the request this run carries (never a post the agent chose), and
        // only where the operation allows it.
        None | Some(Py::None) if unnamed == Unnamed::RequestPost => {
            match armed.request_post.clone().filter(|p| !p.is_empty()) {
                Some(post) if armed.conversation.is_some() => post,
                _ => {
                    return Ok(Err(plain_refusal(
                        "this request has no post of its own to arm from: give arming_post, \
                         your promise post in this request's conversation"
                            .into(),
                    )));
                }
            }
        }
        _ => return Ok(Err(promise_refused())),
    };
    let own = crate::outcomes::own_acts(rec, &armed.parent)?;
    if own.iter().any(|a| a.is("expectation-met")) {
        return Ok(Err(plain_refusal(
            "cannot arm detached work on a met or withdrawn request".into(),
        )));
    }
    armed.arming_run = own
        .iter()
        .filter(|a| a.is("execution-started") && a.execution == grant.execution)
        .max_by_key(|a| a.seq)
        .map_or(Py::None, |a| Py::str(&a.id));
    armed.post = post;
    Ok(Ok(armed))
}

pub(crate) fn arm_detached(
    rec: &mut Rec<'_, '_>,
    grant: &Grant,
    args: &Py,
    world: &mut World<'_>,
) -> R<Answer> {
    const PLACING: &str = "arm a detached operation of this request from it";
    let armed = match arming(rec, grant, "arm_detached")? {
        Ok(armed) => armed,
        Err(refused) => return Ok(refused),
    };
    let (Some(what), Some(location)) = (said(args, "what"), said(args, "result_location")) else {
        return Ok(plain_refusal(
            "say what is detached and where its result will appear".into(),
        ));
    };
    let pid = match args.get("pid") {
        None | Some(Py::None) => Py::None,
        Some(Py::Int(digits)) if !digits.starts_with('-') && digits != "0" => {
            Py::Int(digits.clone())
        }
        Some(_) => return Ok(plain_refusal("pid is a positive integer if known".into())),
    };
    let most = f64::from(DEADLINE_MOST_S);
    let expires_in = match args.get("expires_in") {
        None | Some(Py::None) => Some(most),
        Some(Py::Int(digits)) => digits.parse::<f64>().ok(),
        Some(Py::Float(seconds)) => Some(*seconds),
        Some(_) => None,
    };
    let Some(expires_in) = expires_in.filter(|s| *s > 0.0 && *s <= most) else {
        return Ok(plain_refusal(format!(
            "expires_in is a number of seconds, more than 0 and at most {DEADLINE_MOST_S} \
             (6 hours)"
        )));
    };
    let report_to = world
        .report_at
        .map(|at| at.trim_matches(is_py_space))
        .filter(|at| !at.is_empty())
        .map(|at| at.trim_end_matches('/').to_owned());
    let Arming {
        actor,
        parent,
        conversation,
        post,
        arming_run,
        ..
    } = match armed_from(rec, grant, args, armed, PLACING, Unnamed::Refused)? {
        Ok(armed) => armed,
        Err(refused) => return Ok(refused),
    };
    let post = &post;
    let Some(token) = (world.token)() else {
        return fwd("no random token could be had");
    };
    let digest: String = Sha256::digest(token.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let expires_at = world.now + expires_in;
    let mut detail = vec![
        ("what", Py::str(what)),
        ("result_location", Py::str(location)),
        ("pid", pid),
        ("arming_run", arming_run),
        ("expires_at", Py::Float(expires_at)),
    ];
    if let Some(at) = &report_to {
        detail.push(("report_to", Py::str(at)));
    }
    detail.push(("token_hash", Py::str(digest)));
    let detail = Py::Dict(detail.into_iter().map(|(k, v)| (k.to_owned(), v)).collect());
    let operation = act(
        rec,
        world,
        &actor,
        ARMED,
        conversation.as_deref(),
        Some(post),
        Some((&grant.execution, &grant.runtime)),
        Py::str(what),
        Some(&parent),
        vec![Py::str(&parent), Py::str(post)],
        detail,
    )?;
    // `deadline_of` the act just written: its own expiry, never past the longest wait.
    let deadline = expires_at.min(world.now + most);
    let mut body = vec![
        ("ok", Py::Bool(true)),
        ("operation", Py::str(&operation)),
        ("expectation", Py::str(&parent)),
        ("report_token", Py::str(token)),
        (
            "report_path",
            Py::str(format!("/api/detached/{operation}/report")),
        ),
    ];
    if let Some(at) = &report_to {
        body.push((
            "report_url",
            Py::str(format!("{at}/api/detached/{operation}/report")),
        ));
    }
    body.push(("expires_at", Py::Float(deadline)));
    body.push(("note", pyjson::Py::str(NOTE)));
    Ok(Answer {
        status: 200,
        body: Py::Dict(body.into_iter().map(|(k, v)| (k.to_owned(), v)).collect()),
    })
}

/// The governed release operation is itself a detached operation of the Work that called it.
/// Unlike `arm_detached`, its placement is fixed by the operation: the request's asking post, the
/// TEST deploy log, and this front's stable report address. The report token is returned only to
/// the release supervisor, never to the agent. A switched deploy reaches the replacement front;
/// a refused deploy reaches the front that stayed serving.
#[derive(Clone)]
pub(crate) struct ReleaseArm {
    pub operation: String,
    pub token: String,
    pub report_url: String,
}

pub(crate) fn arm_release(
    rec: &mut Rec<'_, '_>,
    grant: &Grant,
    release: &str,
    result_location: &str,
    world: &mut World<'_>,
) -> R<Result<ReleaseArm, Answer>> {
    let armed = match arming(rec, grant, "initiate_release")? {
        Ok(armed) => armed,
        Err(refused) => return Ok(Err(refused)),
    };
    let Some(exp) = rec.act(Some(&armed.parent))? else {
        return fwd("a release whose request is not in the record");
    };
    let (Some(conversation), Some(post), Some(report_to), Some(token)) = (
        exp.conversation.clone(),
        exp.turn.clone(),
        world
            .report_at
            .map(|at| at.trim_matches(is_py_space).trim_end_matches('/'))
            .filter(|at| !at.is_empty()),
        (world.token)(),
    ) else {
        return fwd("a release whose report cannot be placed or addressed");
    };
    let digest: String = Sha256::digest(token.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let what = format!("deploy TEST release {release}");
    let operation = act(
        rec,
        world,
        &armed.actor,
        ARMED,
        Some(&conversation),
        Some(&post),
        Some((&grant.execution, &grant.runtime)),
        Py::str(&what),
        Some(&armed.parent),
        vec![Py::str(&armed.parent), Py::str(&post)],
        pyjson::dict([
            ("what", Py::str(&what)),
            ("result_location", Py::str(result_location)),
            ("pid", Py::None),
            ("arming_run", Py::opt_str(grant.run.as_deref())),
            (
                "expires_at",
                Py::Float(world.now + f64::from(DEADLINE_MOST_S)),
            ),
            ("report_to", Py::str(report_to)),
            ("token_hash", Py::str(digest)),
            ("release", Py::str(release)),
        ]),
    )?;
    Ok(Ok(ReleaseArm {
        report_url: format!("{report_to}/api/detached/{operation}/report"),
        operation,
        token,
    }))
}

/// What a helper's report did: its answer, and the resumed work the door starts once it is
/// durable.
pub struct Reported {
    pub answer: Answer,
    pub dispatch: Option<Dispatch>,
}

/// `detached.report`, the route `POST /api/detached/{op}/report`: one token, one verdict, one
/// reply, and the resumption it claims in the same transaction, so a restart cannot leave a spent
/// token without its resumption decision. The token is the whole of the caller's authority. A
/// forward is the job's error, so nothing of it is written.
pub fn report(
    tx: &mut Txn<'_>,
    root: &Path,
    operation: &str,
    body: &Py,
    world: &mut World<'_>,
) -> Result<Reported, WriteError> {
    let mut dispatch = None;
    let decided = {
        let mut rec = Rec::new(tx, root);
        match reported(&mut rec, operation, body, world, &mut dispatch) {
            Ok(answer) => Ok(Ok(answer)),
            Err(Stop::Forward(why)) => Ok(Err(Forward(why))),
            Err(Stop::Write(error)) => Err(error),
        }
    };
    let answer = crate::leases::rolled_back(decided)?;
    Ok(Reported { answer, dispatch })
}

/// A `ValueError` of the route, on a POST.
fn invalid(text: &str) -> Answer {
    Answer {
        status: 400,
        body: pyjson::dict([("error", Py::str(text)), ("kind", Py::str("ValueError"))]),
    }
}

fn reported(
    rec: &mut Rec<'_, '_>,
    operation: &str,
    body: &Py,
    world: &mut World<'_>,
    dispatch: &mut Option<Dispatch>,
) -> R<Answer> {
    if !body.is_dict() {
        return fwd("a report that isn't an object");
    }
    let no_operation = || plain_refusal("no armed operation with this report token".into());
    let Some(arm) = rec.act(Some(operation))?.filter(|a| a.is(ARMED)) else {
        return Ok(no_operation());
    };
    let Some(Py::Str(token)) = body.get("token") else {
        return Ok(no_operation());
    };
    // A job (`jobs.rs`) has no token: only this server reports it.
    let Some(held) = arm.detail_get("token_hash")?.and_then(Py::as_str) else {
        if arm.detail_get("job")?.is_some() {
            return Ok(no_operation());
        }
        return fwd("an armed operation with no token digest");
    };
    let digest: String = Sha256::digest(token.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    if !same(held.as_bytes(), digest.as_bytes()) {
        return Ok(no_operation());
    }
    let (Some(parent), Some(conversation), Some(actor), Some(post)) = (
        arm.caused_by.clone(),
        arm.conversation.clone(),
        arm.actor.clone(),
        arm.turn.clone(),
    ) else {
        return fwd("an armed operation this can't place");
    };
    for a in rec.children(&parent)? {
        if a.is(REPORTED) && a.detail_get("operation")?.and_then(Py::as_str) == Some(operation) {
            return Ok(plain_refusal(
                "this operation has already reported; the token is spent".into(),
            ));
        }
    }
    let result = body
        .get("result")
        .and_then(Py::as_str)
        .filter(|result| RESULTS.contains(result));
    let summary = said(body, "summary");
    let (Some(result), Some(summary)) = (result, summary) else {
        return Ok(invalid(
            "report result is succeeded|failed|rolled_back|unknown, with a summary",
        ));
    };
    let evidence: Option<Vec<String>> = match body.get("evidence") {
        None => Some(Vec::new()),
        Some(Py::List(items)) => items
            .iter()
            .map(|item| item.as_str().map(str::to_owned))
            .collect(),
        Some(_) => None,
    };
    let Some(evidence) = evidence else {
        return Ok(invalid(
            "evidence is a list of paths, commits or record ids",
        ));
    };
    let placed = Placed {
        parent,
        conversation,
        actor,
        post,
    };
    write_report(
        rec,
        operation,
        placed,
        Verdict {
            result,
            summary,
            evidence: &evidence,
            words: None,
            more: None,
            reported_by: "operation-token",
        },
        world,
        dispatch,
    )
}

/// Where an armed operation reports: its request, Conversation, carrier and arming post.
pub(crate) struct Placed {
    pub parent: String,
    pub conversation: String,
    pub actor: String,
    pub post: String,
}

/// What a report says.
pub(crate) struct Verdict<'a> {
    pub result: &'a str,
    pub summary: &'a str,
    pub evidence: &'a [String],
    /// The reply's words, where the reporter has more to say than the summary and evidence.
    pub words: Option<String>,
    /// More of the report's detail (a job's outcome under `job`).
    pub more: Option<(&'static str, Py)>,
    pub reported_by: &'a str,
}

/// The armed operation `operation` and where it reports, or `None` when it is no armed
/// operation, cannot be placed or has already reported.
pub(crate) fn armed(rec: &mut Rec<'_, '_>, operation: &str) -> R<Option<(Placed, Py)>> {
    let Some(arm) = rec.act(Some(operation))?.filter(|a| a.is(ARMED)) else {
        return Ok(None);
    };
    let (Some(parent), Some(conversation), Some(actor), Some(post)) = (
        arm.caused_by.clone(),
        arm.conversation.clone(),
        arm.actor.clone(),
        arm.turn.clone(),
    ) else {
        return Ok(None);
    };
    for a in rec.children(&parent)? {
        if a.is(REPORTED) && a.detail_get("operation")?.and_then(Py::as_str) == Some(operation) {
            return Ok(None);
        }
    }
    let job = arm.detail_get("job")?.cloned().unwrap_or(Py::None);
    Ok(Some((
        Placed {
            parent,
            conversation,
            actor,
            post,
        },
        job,
    )))
}

/// The report of `operation`: the reply under its arming post, the `detached-reported` act, and
/// the resumption it claims, in one transaction.
pub(crate) fn write_report(
    rec: &mut Rec<'_, '_>,
    operation: &str,
    placed: Placed,
    verdict: Verdict<'_>,
    world: &mut World<'_>,
    dispatch: &mut Option<Dispatch>,
) -> R<Answer> {
    let Placed {
        parent,
        conversation,
        actor,
        post,
    } = placed;
    let Verdict {
        result,
        summary,
        evidence,
        words,
        more,
        reported_by,
    } = verdict;
    let words = words.unwrap_or_else(|| format!(
        "Detached operation {operation} on request {parent}: {result}

{summary}

{}",
        evidence.join(
            "
"
        )
    ));
    let turn = say(
        rec,
        world,
        &conversation,
        &actor,
        vec![pyjson::dict([
            ("type", Py::str("text")),
            ("text", Py::str(words)),
        ])],
        Some(&post),
        &Some("detached-report".to_owned()),
        Vec::new(),
    )?;
    let mut detail = vec![
        ("operation", Py::str(operation)),
        ("result", Py::str(result)),
        ("summary", Py::str(summary)),
        ("evidence", Py::List(evidence.iter().map(Py::str).collect())),
        ("arming_post", Py::str(&post)),
        ("expectation", Py::str(&parent)),
        ("reported_by", Py::str(reported_by)),
    ];
    if let Some(more) = more {
        detail.push(more);
    }
    let detail = Py::Dict(detail.into_iter().map(|(k, v)| (k.to_owned(), v)).collect());
    let report = act(
        rec,
        world,
        &actor,
        REPORTED,
        Some(&conversation),
        Some(&turn),
        None,
        Py::str(summary),
        Some(&parent),
        vec![Py::str(operation), Py::str(&parent), Py::str(&post)],
        detail,
    )?;
    rec.forget();
    let event = pyjson::dict([
        ("kind", Py::str(REPORTED)),
        ("operation", Py::str(operation)),
        ("report", Py::str(&report)),
        ("arming_post", Py::str(&post)),
        ("expectation", Py::str(&parent)),
    ]);
    let resumed = crate::resumption::claim(rec, &parent, event, world.now, &mut *world.new_id)?;
    // Python commits the report and the claim, then `_resume` reads the words of each request
    // `resume_dispatch` tells (`request_words`): a managed one that may not be carried raises out
    // of the route after the commit, so the report and the claim stand, no run starts, and the
    // POST answers the raise 400 `{error, kind}` (no refusal of `accepted` says the Conversation
    // is not writable, so never the 409 of one that does).
    if let Some(act) = resumed.as_deref()
        && let Some(raised) = crate::resumption::resume_raised(rec, &parent, act)?
    {
        return Ok(Answer {
            status: 400,
            body: pyjson::dict([
                ("error", Py::str(raised.error)),
                ("kind", Py::str(raised.kind)),
            ]),
        });
    }
    *dispatch = resumed.as_ref().map(|act| Dispatch {
        expectation: parent.clone(),
        resumed_from: Some(act.clone()),
        said: Default::default(),
        child_of: None,
    });
    Ok(Answer {
        status: 200,
        body: pyjson::dict([
            ("ok", Py::Bool(true)),
            ("operation", Py::str(operation)),
            ("report", Py::str(&report)),
            ("turn", Py::str(&turn)),
            ("expectation", Py::str(&parent)),
            ("resumed", Py::opt_str(resumed.as_deref())),
        ]),
    })
}

/// `hmac.compare_digest`: every byte is read whatever differs.
fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |all, (x, y)| all | (x ^ y)) == 0
}
