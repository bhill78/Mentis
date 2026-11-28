//! `request_input` on the Turn-writing core's job (M3): the carried work waits for the owner's
//! input on a block. One `kind="input"` expectation of the owner (or, with no owner recorded, of
//! the requester) on the block's post, caused by the carried request and naming the response set
//! and the marked-ready entries it already holds, and the `input-requested` act. No Turn.
//!
//! **Forwarded before anything is written** (the job rolls back regardless): a set that would be
//! opened (`responses.open_set` checks the block's rules with the render engine first), a post
//! with versions or a deletion on its line (`post_root`, `inert_refusal`), a post whose block part
//! the set's `state` could not read, a `part` that isn't a plain whole number, an earlier wait of
//! the request on the same set (`expectation_state(...)["response_present"]` decides whether it is
//! answered), a carried request that isn't an expectation, and a `because` that isn't text.

use mentis_record::pyjson::{self, Py};
use mentis_record::{Flow, Param};

use crate::artifacts::{Grant, R, Rec, fwd, repr, text_arg};
use crate::leases::{Answer, plain_refusal, structured};
use crate::turns::{
    EXPECTATION, IN_CONVERSATION, SUPERSEDES, World, act, links_from, owner, who,
};

const RESPONSE_SET: &str = "response-set";
const ANSWER: &str = "answer";
const MARKED_READY: &str = "marked-ready";
const RESPONDS_TO: &str = "responds-to";
const IN_RESPONSE_SET: &str = "in-response-set";
const INPUT: &str = "input";
const CONVERSATION_OPENED: &str = "conversation-opened";

/// An entry's `recorded_at`, for `_members`' order.
const RECORDED_AT: &str = "SELECT recorded_at FROM entry WHERE id = ?1";

pub const STATEMENTS: [&str; 1] = [RECORDED_AT];

fn recorded_at(rec: &mut Rec<'_, '_>, id: &str) -> R<f64> {
    let mut at = f64::NAN;
    rec.tx.query(RECORDED_AT, &[Param::Text(id)], &mut |row| {
        at = match row.value(0)? {
            mentis_record::Value::Real(x) => x,
            mentis_record::Value::Integer(n) => n as f64,
            _ => f64::NAN,
        };
        Ok(Flow::Stop)
    })?;
    if at.is_nan() {
        return fwd("an entry whose recorded_at isn't a number");
    }
    Ok(at)
}

/// `cv.conversation_of(turn)`.
fn conversation_of(rec: &mut Rec<'_, '_>, turn: &str) -> R<Option<String>> {
    Ok(links_from(rec, turn, IN_CONVERSATION)?.into_iter().next().map(|(_, to)| to))
}

/// Whether a post stands alone on its line: no version and no deletion of it, so it is its own
/// root (`post_root`) and nothing makes it inert (`inert_refusal`).
fn alone(rec: &mut Rec<'_, '_>, post: &str) -> R<bool> {
    Ok(links_from(rec, post, SUPERSEDES)?.is_empty() && rec.links_to(post, SUPERSEDES)?.is_empty())
}

/// `responses._members(corpus, sid, kind)`: (id, body, by, at), by `recorded_at`, then link order.
/// A member of a set: (id, body, attributed_to, recorded_at).
type Member = (String, Py, Option<String>, f64);

fn members(rec: &mut Rec<'_, '_>, sid: &str, kind: &str) -> R<Vec<Member>> {
    let mut out = Vec::new();
    for (i, (_, from)) in rec.links_to(sid, IN_RESPONSE_SET)?.into_iter().enumerate() {
        let Some(from) = from else { continue };
        let Some(e) = rec.entry(&from)? else { continue };
        if e.family.as_deref() != Some("entry") || e.def_name.as_deref() != Some(kind) {
            continue;
        }
        let at = recorded_at(rec, &from)?;
        out.push((i, (from, e.body, e.attributed_to, at)));
    }
    out.sort_by(|a, b| a.1.3.total_cmp(&b.1.3).then(a.0.cmp(&b.0)));
    Ok(out.into_iter().map(|(_, m)| m).collect())
}

fn strings(v: Option<&Py>) -> R<Vec<String>> {
    match v {
        None | Some(Py::None) => Ok(Vec::new()),
        Some(Py::List(items)) => items
            .iter()
            .map(|i| match i {
                Py::Str(s) => Ok(s.clone()),
                _ => fwd("a list of references holding something else"),
            })
            .collect(),
        Some(v) if !v.truthy() => Ok(Vec::new()),
        Some(_) => fwd("references that aren't a list"),
    }
}

/// `responses.state(cv, sid)`, as far as `ready` and `marked_ready` read it.
fn ready_now(rec: &mut Rec<'_, '_>, sid: &str) -> R<Option<Py>> {
    let answers = members(rec, sid, ANSWER)?;
    let mut replaced: Vec<String> = Vec::new();
    for (_, body, _, _) in &answers {
        replaced.extend(strings(body.get("replaces"))?);
    }
    // `heads`: per field, in first-seen order, the answers nothing replaces.
    let mut heads: Vec<(Py, Vec<String>)> = Vec::new();
    for (id, body, _, _) in &answers {
        if replaced.contains(id) {
            continue;
        }
        let field = match body.get("field") {
            Some(f @ (Py::Str(_) | Py::None)) => f.clone(),
            _ => return fwd("an answer whose field this can't key"),
        };
        match heads.iter_mut().find(|(f, _)| *f == field) {
            Some((_, xs)) => xs.push(id.clone()),
            None => heads.push((field, vec![id.clone()])),
        }
    }
    let readies = members(rec, sid, MARKED_READY)?;
    let Some((last, body, by, at)) = readies.last().cloned() else {
        return Ok(None);
    };
    let mut covers: Vec<String> = heads
        .iter()
        .filter(|(_, xs)| xs.len() == 1)
        .map(|(_, xs)| xs[0].clone())
        .collect();
    covers.sort();
    let listed = body.get("answers").cloned().unwrap_or(Py::None);
    let mut said = match &listed {
        Py::List(_) => strings(Some(&listed))?,
        _ => return fwd("a marked-ready whose answers aren't a list"),
    };
    said.sort();
    let conflict = heads.iter().any(|(_, xs)| xs.len() > 1);
    if said != covers || conflict {
        return Ok(None);
    }
    Ok(Some(pyjson::dict([
        ("entry", Py::str(last)),
        ("by", Py::opt_str(by.as_deref())),
        ("at", Py::Float(at)),
        ("answers", listed),
    ])))
}

/// `_where(asked)` for a dispatched run: its own Conversation, or one opened under its request.
/// A hand-started session carries no request here, so it is refused before this.
fn where_refused(
    rec: &mut Rec<'_, '_>,
    asked: &str,
    here: Option<&str>,
    parent: &str,
) -> R<Option<Answer>> {
    if here == Some(asked) {
        return Ok(None);
    }
    let is = rec.entry(asked)?.is_some_and(|e| {
        e.family.as_deref() == Some("entry") && e.def_name.as_deref() == Some("conversation")
    });
    if !is {
        return Ok(Some(plain_refusal(format!(
            "{} is not a Conversation in this record",
            repr(asked)?
        ))));
    }
    let mine = rec
        .children(parent)?
        .iter()
        .any(|a| a.is(CONVERSATION_OPENED) && a.conversation.as_deref() == Some(asked));
    if mine {
        return Ok(None);
    }
    // Python says this one in its own sentence beside the structured words.
    fwd("a Conversation this run may not act in (its place refusal)")
}

/// The `request_input` branch.
pub(crate) fn request_input(
    rec: &mut Rec<'_, '_>,
    grant: &Grant,
    args: &Py,
    world: &mut World<'_>,
) -> R<Answer> {
    let w = who(grant)?;
    if !text_arg(args, "under")?.is_empty() {
        return Ok(if grant.scope == "manual-session" {
            structured(
                "request_input",
                "lineage",
                "`under` is not taken by request_input".into(),
                vec!["call request_input without `under`".into()],
                None,
            )
        } else {
            crate::artifacts::under_refused(args, "request_input")?.expect("under was named")
        });
    }
    let Some(parent) = w.parent.clone() else {
        return Ok(plain_refusal(
            "this execution carries no expectation, so there is no work to wait".into(),
        ));
    };
    let mut sid = text_arg(args, "set")?;
    let part = match args.get("part") {
        None | Some(Py::None) => 0i64,
        Some(Py::Int(n)) => match n.parse::<i64>() {
            Ok(n) => n,
            Err(_) => return fwd("a part too large to hold"),
        },
        Some(_) => return fwd("a part that isn't a plain whole number"),
    };
    let root = if !sid.is_empty() {
        let Some(s) = rec.entry(&sid)?.filter(|e| e.def_name.as_deref() == Some(RESPONSE_SET)) else {
            return Ok(plain_refusal(format!("{} is not a response set", repr(&sid)?)));
        };
        match s.body.get("post") {
            Some(Py::Str(p)) => p.clone(),
            _ => return fwd("a response set naming no post"),
        }
    } else {
        let post = text_arg(args, "post")?;
        let block = text_arg(args, "block")?;
        if post.is_empty() || block.is_empty() {
            return Ok(plain_refusal(
                "name the block: its post and its name=, or its response set".into(),
            ));
        }
        if rec.entry(&post)?.is_some() && !alone(rec, &post)? {
            return fwd("a post with versions or a deletion on its line (post_root)");
        }
        post
    };
    let Some(conversation) = conversation_of(rec, &root)? else {
        return Ok(plain_refusal(format!("{} is not a post in a Conversation", repr(&root)?)));
    };
    if let Some(refused) = where_refused(rec, &conversation, w.here.as_deref(), &parent)? {
        return Ok(refused);
    }
    if !alone(rec, &root)? {
        return fwd("a post with versions or a deletion on its line (inert_refusal)");
    }
    if sid.is_empty() {
        // `open_set` finds the shared set for this block, or opens one.
        let post_is_turn = rec.entry(&root)?.is_some_and(|e| {
            e.family.as_deref() == Some("entry") && e.def_name.as_deref() == Some("contribution")
        });
        if !post_is_turn {
            return fwd("a block on something that isn't a Turn (open_set's words)");
        }
        let block = text_arg(args, "block")?;
        let mut found = None;
        for (_, from) in rec.links_to(&root, RESPONDS_TO)? {
            let Some(from) = from else { continue };
            let Some(e) = rec.entry(&from)? else { continue };
            if e.def_name.as_deref() != Some(RESPONSE_SET) {
                continue;
            }
            let b = &e.body;
            let same = matches!(b.get("part"), Some(Py::Int(p)) if p.parse::<i64>().ok() == Some(part))
                && b.get("block").and_then(Py::as_str) == Some(block.as_str())
                && b.get("mode").and_then(Py::as_str) == Some("shared")
                && matches!(b.get("holder"), None | Some(Py::None))
                && !b.get("started_from").is_some_and(Py::truthy);
            if same {
                found = Some(from);
                break;
            }
        }
        let Some(found) = found else {
            return fwd("a response set to open (the block's rules are the render engine's)");
        };
        sid = found;
    }
    let Some(set) = rec.entry(&sid)? else {
        return fwd("a response set the record doesn't hold");
    };
    let sb = set.body;
    let Some(request) = rec.expectation(Some(&parent))? else {
        return fwd("a carried request that isn't an expectation (expectation_state raises)");
    };
    let asked_by = request.actor.clone();
    let owner = owner(rec)?;
    let of = owner.clone().or_else(|| asked_by.clone());
    if sb.get("mode").and_then(Py::as_str) == Some("each") {
        let holder = sb.get("holder").and_then(Py::as_str);
        if holder != of.as_deref() {
            return Ok(plain_refusal(
                "that response set is somebody else's own, so the owner cannot mark it ready; \
                 name the owner's set or a shared one"
                    .into(),
            ));
        }
    }
    for a in rec.children(&parent)? {
        if a.is(EXPECTATION)
            && a.detail_get("expects")?.and_then(Py::as_str) == Some(INPUT)
            && a.detail_get("response_set")?.and_then(Py::as_str) == Some(sid.as_str())
        {
            return fwd("an earlier wait on this set (whether it is answered is expectation_state's)");
        }
    }
    // `state(sid)` reads the block's part on the post's current version after the commit: a part
    // it can't read would fail there, so it forwards here.
    let set_part = match sb.get("part") {
        None => 0,
        Some(Py::Int(p)) => p.parse::<usize>().map_err(|_| crate::artifacts::Stop::Forward("a set's odd part"))?,
        Some(_) => return fwd("a set's part that isn't a whole number"),
    };
    let text_part = rec.entry(&root)?.is_some_and(|e| match e.body.get("parts") {
        Some(Py::List(parts)) => parts.get(set_part).is_some_and(|p| {
            p.is_dict() && p.get("type").and_then(Py::as_str) == Some("text")
        }),
        _ => false,
    });
    if !text_part || !sb.get("block").is_some_and(|b| matches!(b, Py::Str(_))) {
        return fwd("a set whose block state() can't read");
    }
    let before: Vec<Py> = members(rec, &sid, MARKED_READY)?
        .into_iter()
        .map(|(id, _, _, _)| Py::Str(id))
        .collect();
    let because = match args.get("because") {
        Some(v) if v.truthy() => match v {
            Py::Str(s) => Py::Str(s.clone()),
            _ => return fwd("a because that isn't text"),
        },
        _ => Py::str("input only the owner can give"),
    };
    let block = sb.get("block").cloned().unwrap_or(Py::None);
    let detail = pyjson::dict([
        ("response_set", Py::str(&sid)),
        ("block", block.clone()),
        ("part", sb.get("part").cloned().unwrap_or(Py::None)),
        ("ready_before", Py::List(before)),
        ("requester", Py::opt_str(asked_by.as_deref())),
        ("expects", Py::str(INPUT)),
    ]);
    let exp = act(
        rec,
        world,
        &w.actor,
        EXPECTATION,
        Some(&conversation),
        Some(&root),
        None,
        because,
        Some(&parent),
        of.iter().map(Py::str).collect(),
        detail,
    )?;
    act(
        rec,
        world,
        &w.actor,
        "input-requested",
        Some(&conversation),
        Some(&root),
        Some((&grant.execution, &grant.runtime)),
        Py::None,
        Some(&parent),
        vec![Py::str(&exp), Py::str(&sid)],
        Py::Dict(Vec::new()),
    )?;
    let ready = ready_now(rec, &sid)?;
    let mut note = if owner.is_some() {
        "recorded as owed BY the owner".to_owned()
    } else {
        "recorded as owed BY the requester, because this record names no owner".to_owned()
    };
    note.push_str(
        "; this work resumes by itself, once, when they mark it ready (Done) from now on, and is \
         handed the answers they marked. A reply does not count. End this run without claiming \
         the work met",
    );
    if ready.is_some() {
        note.push_str(
            "; it is ALREADY marked ready as it stands (ready_now): read it, and wait only if you \
             need them to mark it again",
        );
    }
    let mut body = pyjson::dict([
        ("ok", Py::Bool(true)),
        ("expectation", Py::str(&exp)),
        ("set", Py::str(&sid)),
        ("post", Py::str(&root)),
        ("block", block),
        ("of", Py::opt_str(of.as_deref())),
        ("requester", Py::opt_str(asked_by.as_deref())),
    ]);
    if let Some(r) = ready {
        body.set("ready_now", r);
    }
    body.set("note", Py::str(note));
    Ok(Answer { status: 200, body })
}
