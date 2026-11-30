//! `arm_detached` on the M2 writer (`worker.py`'s branch around `operational.detached.arm`):
//! the run's current carrier records a detached helper on the request it carries, with its
//! deadline, where it reports and the digest of its one-time report token. **The token is answered
//! once and never persisted**: only its SHA-256 is in the record, and the operation key keeps the
//! answer without it (`opkeys::kept`). Nothing here starts, monitors or checks a process.

use mentis_record::pyjson::{self, Py};
use sha2::{Digest, Sha256};

use crate::artifacts::{Grant, R, Rec, fwd};
use crate::leases::{Answer, is_py_space, plain_refusal};
use crate::turns::{CONTRIBUTION, EXPECTATION, World, act, who};

const ARMED: &str = "detached-armed";
/// `detached.DEADLINE_MOST_S`: the longest a helper is waited for.
const DEADLINE_MOST_S: i32 = 6 * 3600;

const NOTE: &str = "Give report_token and report_url only to this helper: report_url is this \
     server's own address, so it reports nowhere else. It can report once. If it has not \
     reported by expires_at, it no longer counts as continuing this request. Mentis does not \
     start, monitor or check it.";

/// `isinstance(value, str) and value.strip()`.
fn said<'a>(args: &'a Py, name: &str) -> Option<&'a str> {
    match args.get(name) {
        Some(Py::Str(s)) => Some(s.trim_matches(is_py_space)).filter(|s| !s.is_empty()),
        _ => None,
    }
}

pub(crate) fn arm_detached(
    rec: &mut Rec<'_, '_>,
    grant: &Grant,
    args: &Py,
    world: &mut World<'_>,
) -> R<Answer> {
    let w = who(grant)?;
    let carrier_needed = || plain_refusal("arm_detached needs this request's current carrier".into());
    let Some(parent) = w.parent.clone().filter(|p| !p.is_empty()) else {
        return Ok(carrier_needed());
    };
    let Some(exp) = rec.act(Some(&parent))? else {
        return fwd("no such expectation, which Python words");
    };
    let (carrier, _) = crate::session_work::assigned_carrier(rec, &exp)?;
    if carrier.as_deref() != Some(w.actor.as_str()) {
        return Ok(carrier_needed());
    }
    if !exp.is(EXPECTATION) {
        return Ok(plain_refusal(
            "arm_detached needs the request this run carries".into(),
        ));
    }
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
    let promise_refused = || {
        plain_refusal(
            "arming_post must be your promise post in this request's conversation".into(),
        )
    };
    let Some(Py::Str(post)) = args.get("arming_post") else {
        return Ok(promise_refused());
    };
    let Some(entry) = rec.entry(post)? else {
        return Ok(promise_refused());
    };
    if entry.family.as_deref() != Some("entry")
        || entry.def_name.as_deref() != Some(CONTRIBUTION)
        || crate::thread_placement::conversation_of(rec, post)? != exp.conversation
        || entry.attributed_to.as_deref() != Some(w.actor.as_str())
    {
        return Ok(promise_refused());
    }
    // AND WITHIN THE THREAD OF THE REQUEST BEING ARMED: a promise post of other work would put
    // this operation's report under that work.
    if let Some(misplaced) = crate::thread_placement::placement_refusal(
        rec,
        &parent,
        post,
        None,
        "arm a detached operation of this request from it",
    )? {
        return Ok(plain_refusal(misplaced));
    }
    let own = crate::outcomes::own_acts(rec, &parent)?;
    if own.iter().any(|a| a.is("expectation-met")) {
        return Ok(plain_refusal(
            "cannot arm detached work on a met or withdrawn request".into(),
        ));
    }
    let arming_run = own
        .iter()
        .filter(|a| a.is("execution-started") && a.execution == grant.execution)
        .max_by_key(|a| a.seq)
        .map_or(Py::None, |a| Py::str(&a.id));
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
        &w.actor,
        ARMED,
        exp.conversation.as_deref(),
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
