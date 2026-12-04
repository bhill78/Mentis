//! Owner response-set mutations.  The record walks and refusal dictionaries come from
//! `mentis_ops::fill`; this module only owns the HTTP-command validation and the atomic writes.

use mentis_ops::fill::{self, IN_RESPONSE_SET, OWN_WORDS, SHOWN_IN};
use mentis_record::pyjson::{Py, dict};
use mentis_record::write::opkeys;
use mentis_record::{Flow, Param};
use serde_json::Value as Json;
use std::collections::HashMap;

use crate::agent_post::World;
use crate::artifacts::{InTxn, R, Rec, Stop, fwd};
use crate::fluid_commands::{
    Command, Decision, done, prior_outcome, record_keyed_outcome, refused_dict,
};
use crate::leases::is_py_space;
use crate::mars::handoff::CallerSaid;
use crate::turns::owner;
use crate::versions::{UNATTRIBUTED, append_act, append_entry, append_link};

const ROUTED_BY_OP: &str = "SELECT id, detail FROM operational INDEXED BY idx_operational_actor \
    WHERE actor = ?1 AND act = 'agent-request-routed' \
    AND json_extract(detail, '$.op') = ?2 ORDER BY seq LIMIT 1";

pub const STATEMENTS: [&str; 1] = [ROUTED_BY_OP];

fn scope<'a, 'b>(rec: &'a mut Rec<'_, 'b>) -> InTxn<'a, 'b> {
    InTxn {
        tx: &mut rec.tx,
        n: 0,
    }
}

fn got<T>(value: fill::Got<T>) -> R<Result<T, Decision>> {
    match value {
        Ok(value) => Ok(Ok(value)),
        Err(fill::Stop::Refused(body)) => Ok(Err(refused_dict(body))),
        Err(fill::Stop::Unowned(why)) => fwd(why),
        Err(fill::Stop::Op(_)) => fwd("a response-set read inside the writer failed"),
    }
}

fn strict<T>(value: fill::Got<T>, why: &'static str) -> R<T> {
    match got(value)? {
        Ok(value) => Ok(value),
        Err(_) => fwd(why),
    }
}

macro_rules! take {
    ($value:expr) => {
        match got($value)? {
            Ok(value) => value,
            Err(decision) => return Ok(decision),
        }
    };
}

fn bad(error: impl Into<String>) -> Decision {
    Decision::Refused {
        status: 400,
        body: dict([
            ("error", Py::str(error.into())),
            ("kind", Py::str("BadRequest")),
        ]),
    }
}

fn ids(body: &Json, key: &str) -> Result<Vec<String>, Decision> {
    match body.get(key) {
        None | Some(Json::Null) => Ok(Vec::new()),
        Some(Json::String(id)) if !id.trim().is_empty() => Ok(vec![id.trim().to_owned()]),
        Some(Json::Array(values)) => values
            .iter()
            .map(|value| match value {
                Json::String(id) if !id.trim().is_empty() => Ok(id.trim().to_owned()),
                _ => Err(bad(format!("\"{key}\" is an entry id or a list of them"))),
            })
            .collect(),
        _ => Err(bad(format!("\"{key}\" is an entry id or a list of them"))),
    }
}

fn owner_or_refusal(rec: &mut Rec<'_, '_>) -> R<Result<String, Decision>> {
    Ok(match owner(rec)? {
        Some(owner) => Ok(owner),
        None => Err(refused_dict(dict([(
            "error",
            Py::str(
                "this record names no owner, and these routes act only as the owner, so nothing was written",
            ),
        )]))),
    })
}

/// `commands._saving`, after a command's own field checks: its required operation key, and then
/// the owner it acts as.
fn saving_owner(rec: &mut Rec<'_, '_>, body: &Json) -> R<Result<String, Decision>> {
    if body
        .get("op")
        .and_then(Json::as_str)
        .is_none_or(|op| op.trim_matches(is_py_space).is_empty())
    {
        return Ok(Err(bad(
            "name this write's operation key in \"op\": a save the screen may send again is one occurrence however often it arrives",
        )));
    }
    owner_or_refusal(rec)
}

macro_rules! saving {
    ($rec:expr, $body:expr) => {
        match saving_owner($rec, $body)? {
            Ok(by) => by,
            Err(decision) => return Ok(decision),
        }
    };
}

fn keyed<F>(
    rec: &mut Rec<'_, '_>,
    world: &mut World<'_>,
    actor: &str,
    body: &Json,
    request: Py,
    conversation: Option<&str>,
    write: F,
) -> R<Decision>
where
    F: FnOnce(&mut Rec<'_, '_>, &mut World<'_>) -> R<Decision>,
{
    let Some(op) = body.get("op").and_then(Json::as_str) else {
        return fwd("a keyed form write without its operation key");
    };
    match prior_outcome(rec, actor, body.get("op"), &request)? {
        Some(Ok(replayed)) => return Ok(done(replayed)),
        Some(Err(refusal)) => return Ok(refused_dict(refusal)),
        None => {}
    }
    let decision = write(rec, world)?;
    if let Decision::Done(ref completed) = decision {
        record_keyed_outcome(
            rec,
            world,
            actor,
            op,
            &request,
            &completed.body,
            conversation,
        )?;
    }
    Ok(decision)
}

fn given_in(
    rec: &mut Rec<'_, '_>,
    sid: &str,
    root: &str,
    asked: Option<&str>,
) -> R<Result<Option<String>, Decision>> {
    let home = match got(fill::conversation_of(&mut scope(rec), root))? {
        Ok(value) => value,
        Err(decision) => return Ok(Err(decision)),
    };
    if asked.is_none() || asked == home.as_deref() {
        return Ok(Ok(home));
    }
    let asked = asked.expect("checked");
    let shown = match got(fill::shown_in(&mut scope(rec), sid))? {
        Ok(value) => value,
        Err(decision) => return Ok(Err(decision)),
    };
    if shown.iter().any(|id| id == asked) {
        return Ok(Ok(Some(asked.to_owned())));
    }
    Ok(Err(refused_dict(dict([
        (
            "error",
            Py::str(
                "this set is not shown in that Conversation, so nothing is given in it there; show it there first",
            ),
        ),
        ("conversation", Py::str(asked)),
        ("home", Py::opt_str(home.as_deref())),
    ]))))
}

fn own_words(rec: &mut Rec<'_, '_>, world: &mut World<'_>, sid: &str, body: &Json) -> R<Decision> {
    let Some(text) = body.get("text").and_then(Json::as_str) else {
        return Ok(bad("\"text\" is the words, as written"));
    };
    let replaces = match ids(body, "replaces") {
        Ok(v) => v,
        Err(d) => return Ok(d),
    };
    let conversation = match body.get("conversation") {
        None | Some(Json::Null) => None,
        Some(Json::String(value)) => Some(value.as_str()),
        _ => return Ok(bad("\"conversation\" is text")),
    };
    let by = saving!(rec, body);
    let by = by.as_str();
    let set = take!(fill::read_set(&mut scope(rec), sid));
    let root = set.root.clone();
    let request = dict([
        ("route", Py::str("own-words")),
        ("set", Py::str(sid)),
        ("text", Py::str(text)),
        ("replaces", Py::List(replaces.iter().map(Py::str).collect())),
        ("conversation", Py::opt_str(conversation)),
    ]);
    keyed(rec, world, by, body, request, None, |rec, world| {
        take!(fill::inert(&mut scope(rec), &root));
        if text.trim_matches(is_py_space).is_empty() {
            return Ok(refused_dict(dict([(
                "error",
                Py::str("own words are some words: the text is empty, so nothing was kept"),
            )])));
        }
        if set.mode() == Some("each") && set.holder() != Some(by) {
            return Ok(refused_dict(dict([
                (
                    "error",
                    Py::str("this response set is its holder's own; only they write in it"),
                ),
                ("holder", Py::opt_str(set.holder())),
            ])));
        }
        let where_ = match given_in(rec, sid, &root, conversation)? {
            Ok(v) => v,
            Err(d) => return Ok(d),
        };
        let every = take!(fill::members(&mut scope(rec), sid, OWN_WORDS));
        for replaced in &replaces {
            let Some(old) = every.iter().find(|word| &word.id == replaced) else {
                return Ok(refused_dict(dict([
                    (
                        "error",
                        Py::str("own words replace only own words in the same response set"),
                    ),
                    ("replaces", Py::str(replaced)),
                ])));
            };
            if old.by.as_deref() != Some(by) {
                return Ok(refused_dict(dict([
                    (
                        "error",
                        Py::str(
                            "these are somebody else's words; nobody replaces another person's words, so write your own beside them",
                        ),
                    ),
                    ("replaces", Py::str(replaced)),
                    ("by", Py::opt_str(old.by.as_deref())),
                ])));
            }
        }
        let wid = append_entry(
            rec,
            world,
            OWN_WORDS,
            dict([
                ("set", Py::str(sid)),
                ("text", Py::str(text)),
                ("replaces", Py::List(replaces.iter().map(Py::str).collect())),
                ("conversation", Py::opt_str(where_.as_deref())),
            ]),
            by,
            Some(UNATTRIBUTED),
            None,
        )?;
        append_link(
            rec,
            world,
            &wid,
            sid,
            IN_RESPONSE_SET,
            "own words in this set",
            by,
            Some(UNATTRIBUTED),
        )?;
        for old in &replaces {
            append_link(
                rec,
                world,
                &wid,
                old,
                "supersedes",
                "a later version of the same words",
                by,
                Some(UNATTRIBUTED),
            )?;
        }
        append_act(
            rec,
            world,
            by,
            "own-words-recorded",
            where_.as_deref(),
            Some(&root),
            None,
            None,
            std::iter::once(Py::str(&wid))
                .chain(std::iter::once(Py::str(sid)))
                .chain(replaces.iter().map(Py::str))
                .collect(),
            Some(dict([("set", Py::str(sid))])),
        )?;
        Ok(done(dict([
            ("words", Py::str(&wid)),
            ("set", Py::str(sid)),
            ("replaces", Py::List(replaces.iter().map(Py::str).collect())),
        ])))
    })
}

fn resume_ready(
    rec: &mut Rec<'_, '_>,
    world: &mut World<'_>,
    root: &str,
    sid: &str,
) -> R<(Vec<String>, Vec<(String, CallerSaid)>, Vec<String>)> {
    let mut resumed = Vec::new();
    let mut dispatch = Vec::new();
    let mut reconcile = Vec::new();
    for wait in rec.on_turn(root)? {
        if !wait.is("expectation-recorded")
            || wait.detail_get("expects")?.and_then(Py::as_str) != Some("input")
            || wait.detail_get("response_set")?.and_then(Py::as_str) != Some(sid)
        {
            continue;
        }
        reconcile.push(wait.id.clone());
        let Some(parent) = wait.caused_by.as_deref().filter(|v| !v.is_empty()) else {
            continue;
        };
        let event = dict([
            ("kind", Py::str("input-ready")),
            ("set", Py::str(sid)),
            ("expectation", Py::str(&wait.id)),
        ]);
        if let Some(claim) = crate::resumption::claim(rec, parent, event, world.now, world.new_id)?
        {
            let told = crate::resumption::told_in(rec, parent, &claim)?;
            resumed.push(claim.clone());
            dispatch.push((
                parent.to_owned(),
                CallerSaid {
                    because: Some(told.because),
                    work: Some(told.work),
                    question: None,
                    deadline_s: None,
                },
            ));
        }
    }
    Ok((resumed, dispatch, reconcile))
}

fn ready(
    rec: &mut Rec<'_, '_>,
    world: &mut World<'_>,
    sid: &str,
    body: &Json,
    by: &str,
) -> R<Decision> {
    let seen_named = body.get("seen").is_some_and(|v| !v.is_null());
    let seen = match body.get("seen") {
        None | Some(Json::Null) => Vec::new(),
        Some(Json::Array(values))
            if values
                .iter()
                .all(|v| v.as_str().is_some_and(|id| !id.trim().is_empty())) =>
        {
            values
                .iter()
                .filter_map(Json::as_str)
                .map(|id| id.trim().to_owned())
                .collect()
        }
        _ => return Ok(bad("\"seen\" is a list of post ids")),
    };
    let set = take!(fill::read_set(&mut scope(rec), sid));
    let root = set.root.clone();
    let request = dict([
        ("route", Py::str("marked-ready")),
        ("set", Py::str(sid)),
        (
            "seen",
            if seen_named {
                Py::List({
                    let mut v = seen.iter().map(Py::str).collect::<Vec<_>>();
                    v.sort_by(|a, b| a.dumps().cmp(&b.dumps()));
                    v
                })
            } else {
                Py::None
            },
        ),
    ]);
    let conversation = take!(fill::conversation_of(&mut scope(rec), &root));
    let op = body
        .get("op")
        .and_then(Json::as_str)
        .filter(|op| !op.trim().is_empty());
    if let Some(prior) = prior_outcome(rec, by, body.get("op"), &request)? {
        return match prior {
            Err(refusal) => Ok(refused_dict(refusal)),
            Ok(mut result) => {
                let (resumed, dispatch, reconcile) = resume_ready(rec, world, &root, sid)?;
                result.set("resumed", Py::List(resumed.iter().map(Py::str).collect()));
                Ok(Decision::Done(crate::fluid_commands::Done {
                    status: 200,
                    body: result,
                    dispatch,
                    reconcile,
                }))
            }
        };
    }
    (|| -> R<Decision> {
        take!(fill::inert(&mut scope(rec), &root));
        if set.mode() == Some("each") && set.holder() != Some(by) {
            return Ok(refused_dict(dict([(
                "error",
                Py::str("this response set is its holder's own; only they mark it ready"),
            )])));
        }
        let answers = take!(fill::members(&mut scope(rec), sid, fill::ANSWER));
        let answer_refs: Vec<_> = answers.iter().collect();
        let heads = take!(fill::heads(&answer_refs));
        let mut torn: Vec<String> = heads
            .iter()
            .filter(|(_, xs)| xs.len() > 1)
            .map(|(f, _)| f.clone())
            .collect();
        torn.sort();
        if !torn.is_empty() {
            return Ok(refused_dict(dict([
                (
                    "error",
                    Py::str(format!(
                        "these fields have two answers in conflict; answer them again first: {}",
                        torn.join(", ")
                    )),
                ),
                ("conflicts", Py::List(torn.iter().map(Py::str).collect())),
            ])));
        }
        let mut covers: Vec<String> = heads.iter().map(|(_, xs)| xs[0].id.clone()).collect();
        covers.sort();
        let mut looked = seen.clone();
        looked.sort();
        if seen_named && looked != covers {
            return Ok(refused_dict(dict([
                (
                    "error",
                    Py::str("the answers changed since you looked; nothing was marked ready"),
                ),
                ("current", Py::List(covers.iter().map(Py::str).collect())),
            ])));
        }
        let mid = append_entry(
            rec,
            world,
            fill::MARKED_READY,
            dict([
                ("set", Py::str(sid)),
                ("answers", Py::List(covers.iter().map(Py::str).collect())),
            ]),
            by,
            Some(UNATTRIBUTED),
            None,
        )?;
        append_link(
            rec,
            world,
            &mid,
            sid,
            IN_RESPONSE_SET,
            "marked ready",
            by,
            Some(UNATTRIBUTED),
        )?;
        append_act(
            rec,
            world,
            by,
            "marked-ready",
            conversation.as_deref(),
            Some(&root),
            None,
            None,
            std::iter::once(Py::str(&mid))
                .chain(std::iter::once(Py::str(sid)))
                .chain(covers.iter().map(Py::str))
                .collect(),
            None,
        )?;
        let base = dict([
            ("marked_ready", Py::str(&mid)),
            ("set", Py::str(sid)),
            ("answers", Py::List(covers.iter().map(Py::str).collect())),
        ]);
        if let Some(op) = op {
            record_keyed_outcome(rec, world, by, op, &request, &base, None)?;
        }
        let (resumed, dispatch, reconcile) = resume_ready(rec, world, &root, sid)?;
        let mut result = base;
        result.set("resumed", Py::List(resumed.iter().map(Py::str).collect()));
        Ok(Decision::Done(crate::fluid_commands::Done {
            status: 200,
            body: result,
            dispatch,
            reconcile,
        }))
    })()
}

fn handover_snapshot(state: &Py) -> R<Py> {
    let Some(words) = state.get("own_words").and_then(Py::as_list) else {
        return fwd("a response state without its own words");
    };
    let Some(proposals) = state.get("proposals").and_then(Py::as_list) else {
        return fwd("a response state without its interpretations");
    };
    let word_ids = words
        .iter()
        .map(|w| {
            w.get("words")
                .and_then(Py::as_str)
                .map(Py::str)
                .ok_or(Stop::Forward("own words without their entry"))
        })
        .collect::<R<Vec<_>>>()?;
    let proposals = proposals
        .iter()
        .map(|proposal| {
            let interpretation = proposal
                .get("interpretation")
                .and_then(Py::as_str)
                .ok_or(Stop::Forward("an interpretation view without its entry"))?;
            let reply = proposal.get("reply").filter(|r| r.truthy());
            Ok(dict([
                ("interpretation", Py::str(interpretation)),
                (
                    "state",
                    proposal
                        .get("state")
                        .cloned()
                        .ok_or(Stop::Forward("an interpretation view without its state"))?,
                ),
                (
                    "reply",
                    reply
                        .and_then(|r| r.get("reply"))
                        .cloned()
                        .unwrap_or(Py::None),
                ),
                (
                    "answer",
                    reply
                        .and_then(|r| r.get("answer"))
                        .cloned()
                        .unwrap_or(Py::None),
                ),
            ]))
        })
        .collect::<R<Vec<_>>>()?;
    Ok(dict([
        ("words", Py::List(word_ids)),
        ("proposals", Py::List(proposals)),
    ]))
}

fn routed_by_op(rec: &mut Rec<'_, '_>, actor: &str, op: &str) -> R<Option<(String, Py)>> {
    let mut found = None;
    rec.tx.query(
        ROUTED_BY_OP,
        &[Param::Text(actor), Param::Text(op)],
        &mut |row| {
            let id = row.value(0)?.text().unwrap_or("").to_owned();
            let detail = row.value(1)?.text().and_then(mentis_record::pyjson::loads);
            if let Some(detail) = detail {
                found = Some((id, detail));
            }
            Ok(Flow::Stop)
        },
    )?;
    Ok(found)
}

/// A refusal `inputs.send_back` raises itself (the retained gate, a canonical digest of what it
/// builds from): `set_send_back` answers it as it is.
fn managed_answer(answer: crate::message_context::Answer) -> Decision {
    Decision::Refused {
        status: answer.0,
        body: answer.1,
    }
}

/// An answer of the managed request door (`commands.agent_request`) as Send back gives it on:
/// `Refused({**answer, "status": status})`, then `_refused` adds `refused`. Members the answer
/// already has keep their places.
fn agent_answer(status: u16, mut body: Py) -> Decision {
    body.set("status", Py::int(i64::from(status)));
    body.set("refused", Py::Bool(true));
    Decision::Refused { status, body }
}

fn managed_refusal(answer: crate::message_context::Answer) -> Decision {
    agent_answer(answer.0, answer.1)
}

#[allow(clippy::too_many_arguments)]
fn managed_send_back(
    rec: &mut Rec<'_, '_>,
    world: &mut World<'_>,
    sid: &str,
    intent: &Json,
    by: &str,
    brain: Option<&str>,
    state: &Py,
    root: &str,
    block: &str,
    author: &str,
    answers: &[String],
    handed: &Py,
    handover_words: &str,
    conversation: &str,
    mid: &str,
) -> R<Decision> {
    let intent = crate::fluid_commands::json_py(intent).ok_or(Stop::Forward(
        "a Send back intent this can't read as Python",
    ))?;
    if let Err(answer) = crate::message_context::gate_intent(&intent)? {
        return Ok(managed_answer(answer));
    }
    // `_magnet_config`, which Send back reads while it builds the request, so before anything the
    // request door checks: a missing or unreadable definition is the POST handler's own 400.
    // (Rust doesn't lift definitions embedded in a Fluid arrangement: MAGNET-FOLLOWUPS F8.)
    if matches!(
        crate::magnet_scope::read_definition_bytes(&rec.root, mid).0,
        crate::magnet_scope::Definition::Missing
    ) {
        return Ok(Decision::Refused {
            status: 400,
            body: dict([
                (
                    "error",
                    Py::str("This Magnet configuration is missing; use recovery to recreate it."),
                ),
                ("kind", Py::str("Declined")),
            ]),
        });
    }
    let definition = match crate::message_context::snapshot(&rec.root, mid)? {
        Ok(definition) => definition,
        Err((_, body)) => return Ok(Decision::Refused { status: 400, body }),
    };
    let Some(op) = intent
        .get("op")
        .and_then(Py::as_str)
        .filter(|op| !op.trim().is_empty())
    else {
        return Ok(agent_answer(
            400,
            dict([
                (
                    "error",
                    Py::str(
                        "a request needs an operation key, \"op\": it is what makes a retry the same request",
                    ),
                ),
                ("kind", Py::str("BadRequest")),
            ]),
        ));
    };
    let version = state
        .get("version")
        .and_then(Py::as_str)
        .ok_or(Stop::Forward("a response state without its source version"))?;
    let source_parts = rec
        .entry(version)?
        .and_then(|entry| entry.body.get("parts").cloned())
        .unwrap_or_else(|| Py::List(Vec::new()));
    let source_digest = match crate::message_context::submitted_digest(&source_parts, None)? {
        Ok(digest) => digest,
        Err(answer) => return Ok(managed_answer(answer)),
    };
    let own = state
        .get("own_words")
        .and_then(Py::as_list)
        .ok_or(Stop::Forward("a response state without its own words"))?;
    let mut parts = vec![dict([("type", Py::str("turn")), ("ref", Py::str(root))])];
    for word in own {
        if word.get("by").and_then(Py::as_str) == Some(by) {
            let text = word
                .get("text")
                .and_then(Py::as_str)
                .ok_or(Stop::Forward("own words without their text"))?;
            parts.push(dict([("type", Py::str("text")), ("text", Py::str(text))]));
        }
    }
    let text = parts
        .iter()
        .filter_map(|part| part.get("text").and_then(Py::as_str))
        .collect::<String>();
    let selector = dict([
        ("version", Py::int(1)),
        ("mode", Py::str("ordinary")),
        ("configuration_digest", Py::str(&definition.digest)),
        ("perspective", Py::None),
        (
            "references",
            Py::List(vec![dict([
                ("kind", Py::str("post")),
                ("ref", Py::str(root)),
                ("version", Py::str(version)),
                ("digest", Py::str(source_digest)),
            ])]),
        ),
    ]);
    let request = dict([
        ("from", dict([("conversation", Py::str(conversation))])),
        ("author", Py::str(by)),
        ("parts", Py::List(parts.clone())),
        ("text", Py::str(&text)),
        ("replies_to", Py::str(root)),
        ("action", Py::str(crate::agent_post::ACTION)),
        (
            "dispatch",
            Py::List(vec![dict([("participant", Py::str(author))])]),
        ),
        ("op", Py::str(op)),
        ("magnet_context", selector),
    ]);
    let handover = dict([
        ("set", Py::str(sid)),
        ("post", Py::str(root)),
        ("answers", Py::List(answers.iter().map(Py::str).collect())),
        (
            "words",
            handed
                .get("words")
                .cloned()
                .unwrap_or_else(|| Py::List(Vec::new())),
        ),
        (
            "proposals",
            handed
                .get("proposals")
                .cloned()
                .unwrap_or_else(|| Py::List(Vec::new())),
        ),
        ("handover", Py::str(handover_words)),
    ]);
    // The door's own words for an unconfirmed or changed Brain, not `message_context`'s.
    if let Err((status, mut said)) = crate::message_context::confirm_brain(rec, brain)? {
        if let Py::Dict(members) = &mut said {
            members.retain(|(key, _)| key == "error");
        }
        let kind = if brain.is_none_or(str::is_empty) {
            "BrainUnconfirmed"
        } else {
            "BrainChanged"
        };
        said.set("kind", Py::str(kind));
        said.set("refused", Py::Bool(true));
        return Ok(agent_answer(status, said));
    }
    let submitted = match crate::message_context::submitted_digest(&request, Some(&handover))? {
        Ok(digest) => digest,
        Err(answer) => return Ok(managed_refusal(answer)),
    };
    let prior = routed_by_op(rec, by, op)?;
    if let Some((_, detail)) = &prior
        && detail.get("submitted_digest").and_then(Py::as_str) != Some(&submitted)
    {
        return Ok(agent_answer(
            409,
            dict([
                (
                    "error",
                    Py::str("this operation key was used for different managed intent"),
                ),
                ("refused", Py::Bool(true)),
                ("code", Py::str("conflicting-replay")),
            ]),
        ));
    }
    let mut post: Json = serde_json::from_str(&request.dumps())
        .map_err(|_| Stop::Forward("a managed Send back request this can't parse"))?;
    let post_object = post.as_object_mut().expect("built as an object");
    post_object.remove("from");
    post_object.insert("conversation".into(), Json::String(conversation.to_owned()));
    let Some(asked) = crate::agent_post::asked_managed(&post) else {
        return fwd("a managed Send back post the native post door does not own");
    };
    let prepared = if prior.is_none() {
        match crate::message_context::prepare(
            rec,
            &definition,
            &request,
            brain,
            Some(conversation),
            Some(&handover),
        )? {
            Ok(context) => Some(context),
            Err(answer) => return Ok(managed_refusal(answer)),
        }
    } else {
        None
    };
    // `_first_time` re-runs `_selections` here (409 `stale-selection`) because Python prepared
    // before its transaction opened. This `prepare` ran inside the one write transaction, so no
    // selected record can have changed since.
    let fence = if prepared.is_some() {
        Some(crate::message_context::activate(rec, world, by)?)
    } else {
        None
    };
    let posted = match crate::agent_post::decide_managed(rec, &asked, world)? {
        crate::agent_post::Decision::Posted(posted) => posted,
        crate::agent_post::Decision::Refused { status, body } => {
            // A Conversation that takes no writes is raised past the request door in Python, to
            // the POST handler, which answers it as it is.
            let unwritable = matches!(
                body.get("code").and_then(Py::as_str),
                Some("conversation-in-trash" | "conversation-deleted")
            );
            return Ok(if unwritable {
                Decision::Refused { status, body }
            } else {
                agent_answer(status, body)
            });
        }
        crate::agent_post::Decision::NeedsOffers => return Ok(Decision::NeedsOffers),
        crate::agent_post::Decision::Forward(why) => return Ok(Decision::Forward(why)),
    };
    // A post its operation key already made is not routed again (`_first_time`).
    let first_post = !posted.operation.get("replayed").is_some_and(Py::truthy);
    if let (Some(context), Some(fence), true) = (prepared, fence, first_post) {
        let turn = posted
            .operation
            .get("turn")
            .and_then(Py::as_str)
            .ok_or(Stop::Forward("a managed post answer without its Turn"))?;
        let authored_parts = Py::List(parts);
        let bound = match crate::message_context::bind(
            &context,
            &crate::message_context::Binding {
                turn,
                conversation,
                writer: Some(UNATTRIBUTED),
                op,
                origin: ("conversation", conversation),
                destination: None,
                fence: &fence,
                authored_parts: &authored_parts,
            },
        )? {
            Ok(bound) => bound,
            Err(answer) => return Ok(managed_refusal(answer)),
        };
        let route_digest = opkeys::digest(&dict([
            (
                "from",
                Py::List(vec![Py::str("conversation"), Py::str(conversation)]),
            ),
            ("destination", Py::None),
        ]));
        let starts = posted
            .dispatch
            .iter()
            .map(|(expectation, said)| {
                dict([
                    ("conversation", Py::str(conversation)),
                    ("turn", Py::str(turn)),
                    ("participant", Py::str(author)),
                    ("work", Py::opt_str(said.work.as_deref())),
                    ("runtime", Py::None),
                    ("model", Py::None),
                    ("effort", Py::None),
                    ("persona", Py::None),
                    ("new_instance", Py::Bool(false)),
                    ("difficulty", Py::str("ordinary")),
                    ("requires", Py::List(Vec::new())),
                    ("expectation", Py::str(expectation)),
                    ("because", Py::opt_str(said.because.as_deref())),
                ])
            })
            .collect();
        append_act(
            rec,
            world,
            by,
            "agent-request-routed",
            Some(conversation),
            Some(turn),
            None,
            None,
            Vec::new(),
            Some(dict([
                ("op", Py::str(op)),
                ("digest", Py::str(route_digest)),
                ("rule", Py::str("conversation")),
                ("own", Py::None),
                ("starts", Py::List(starts)),
                ("submitted_digest", Py::str(submitted)),
                ("managed_context_version", Py::int(1)),
                ("managed_context", bound),
            ])),
        )?;
    }
    let replayed = posted.operation.get("replayed").is_some_and(Py::truthy);
    let mut operation = posted.operation.clone();
    if !replayed {
        let caused_by = operation
            .get("expectations")
            .and_then(Py::as_list)
            .and_then(|items| items.first())
            .and_then(Py::as_str);
        let marked_ready = state
            .get("marked_ready")
            .filter(|v| v.truthy())
            .and_then(|v| v.get("entry"))
            .cloned()
            .unwrap_or(Py::None);
        let detail = dict([
            ("set", Py::str(sid)),
            ("post", Py::str(root)),
            ("block", Py::str(block)),
            ("to", Py::str(author)),
            ("answers", Py::List(answers.iter().map(Py::str).collect())),
            ("marked_ready", marked_ready),
            (
                "ready",
                state.get("ready").cloned().unwrap_or(Py::Bool(false)),
            ),
            (
                "conflicts",
                state
                    .get("conflicts")
                    .cloned()
                    .unwrap_or_else(|| Py::List(Vec::new())),
            ),
            (
                "words",
                handed
                    .get("words")
                    .cloned()
                    .unwrap_or_else(|| Py::List(Vec::new())),
            ),
            (
                "proposals",
                handed
                    .get("proposals")
                    .cloned()
                    .unwrap_or_else(|| Py::List(Vec::new())),
            ),
            ("expectation", Py::opt_str(caused_by)),
        ]);
        let sent = append_act(
            rec,
            world,
            by,
            "answers-sent-back",
            Some(conversation),
            operation.get("turn").and_then(Py::as_str),
            Some("sent back to the post's author, to act on now"),
            caused_by,
            std::iter::once(Py::str(sid))
                .chain(answers.iter().map(Py::str))
                .chain(
                    handed
                        .get("words")
                        .and_then(Py::as_list)
                        .unwrap_or(&[])
                        .iter()
                        .cloned(),
                )
                .collect(),
            Some(detail),
        )?;
        operation.set("sent_back", Py::str(sent));
    }
    // The section 3 boundary's closing check (`snapshot.holding`), made before this transaction
    // commits on a first send: a definition replaced since it was read refuses, nothing written.
    if prior.is_none() {
        let (_, raw) = crate::magnet_scope::read_definition_bytes(&rec.root, mid);
        if mentis_record::sha256_hex(&raw) != definition.file_sha256 {
            return Ok(agent_answer(
                409,
                dict([
                    (
                        "error",
                        Py::str(format!(
                            "the Magnet definition {mid} was replaced while this snapshot's boundary was held, so the read and the write were not serialized; nothing of it is published"
                        )),
                    ),
                    ("refused", Py::Bool(true)),
                    ("code", Py::str("definition-not-serialized")),
                ]),
            ));
        }
    }
    operation.set("set", Py::str(sid));
    operation.set("to", Py::str(author));
    operation.set("answers", Py::List(answers.iter().map(Py::str).collect()));
    operation.set(
        "words",
        handed
            .get("words")
            .cloned()
            .unwrap_or_else(|| Py::List(Vec::new())),
    );
    operation.set(
        "proposals",
        handed
            .get("proposals")
            .cloned()
            .unwrap_or_else(|| Py::List(Vec::new())),
    );
    Ok(Decision::Done(crate::fluid_commands::Done {
        status: 200,
        body: operation,
        dispatch: posted.dispatch.clone(),
        reconcile: Vec::new(),
    }))
}

fn send_back(
    rec: &mut Rec<'_, '_>,
    world: &mut World<'_>,
    sid: &str,
    body: &Json,
    by: &str,
    checker: fill::Checker<'_>,
    brain: Option<&str>,
) -> R<Decision> {
    let state = take!(fill::state(&mut scope(rec), checker, sid));
    let root = state
        .get("post")
        .and_then(Py::as_str)
        .ok_or(Stop::Forward("a response state without its post"))?
        .to_owned();
    if state.get("source_deleted").is_some_and(Py::truthy) {
        return Ok(refused_dict(dict([
            (
                "error",
                Py::str(
                    "the post this block is in was deleted, so there is nothing to send back from",
                ),
            ),
            ("source_deleted", Py::Bool(true)),
            ("set", Py::str(sid)),
        ])));
    }
    let author = crate::versions::entry_row(rec, &root)?.and_then(|row| row.attributed_to);
    let Some(author) = author.filter(|author| author != by) else {
        return Ok(refused_dict(dict([
            (
                "error",
                Py::str(
                    "you wrote the post this block is in, so there is no agent to send it back to",
                ),
            ),
            ("set", Py::str(sid)),
            ("post", Py::str(&root)),
        ])));
    };
    let mut answers = Vec::new();
    let Some(Py::Dict(fields)) = state.get("fields") else {
        return fwd("a response state without its fields");
    };
    for (_, field) in fields {
        let Some(heads) = field.get("heads").and_then(Py::as_list) else {
            return fwd("a response field without its heads");
        };
        for head in heads {
            let Some(answer) = head.get("answer").and_then(Py::as_str) else {
                return fwd("an answer head without its entry");
            };
            answers.push(answer.to_owned());
        }
    }
    answers.sort();
    let handed = handover_snapshot(&state)?;
    let words = handed
        .get("words")
        .and_then(Py::as_list)
        .ok_or(Stop::Forward("a handover without its words"))?;
    if answers.is_empty() && words.is_empty() {
        return Ok(refused_dict(dict([
            (
                "error",
                Py::str(
                    "nothing in this block has been answered yet, so there is nothing to send back",
                ),
            ),
            ("set", Py::str(sid)),
        ])));
    }
    let block = state
        .get("block")
        .and_then(Py::as_str)
        .ok_or(Stop::Forward("a response state without its block"))?;
    let readiness = if state.get("ready").is_some_and(Py::truthy) {
        "marked ready"
    } else if state.get("changed_since_ready").is_some_and(Py::truthy) {
        "changed since it was marked ready"
    } else {
        "not marked ready"
    };
    let mut lines = vec![format!(
        "Sent back to you to act on now: the answers in `{block}` (response set {sid}) on post {root}, as they stand ({readiness}):"
    )];
    let current = crate::resumption::handed_answer_words(&state)?;
    if current.is_empty() {
        lines.push("- no field answered".into());
    } else {
        lines.extend(current);
    }
    lines.extend(crate::resumption::handed_handover_words(rec, &handed)?);
    let words = lines.join("\n");
    let conversation = take!(fill::conversation_of(&mut scope(rec), &root))
        .ok_or(Stop::Forward("a response post outside a Conversation"))?;

    if let Some(mid) = crate::agent_post::claimed_magnet(rec, &conversation)? {
        return managed_send_back(
            rec,
            world,
            sid,
            body,
            by,
            brain,
            &state,
            &root,
            block,
            &author,
            &answers,
            &handed,
            &words,
            &conversation,
            &mid,
        );
    }

    let mut post = serde_json::json!({
        "conversation": conversation,
        "author": by,
        "text": words,
        "replies_to": root,
        "action": crate::agent_post::ACTION,
        "dispatch": [{"participant": author, "work": words}],
        "because": "the owner sent the answers back to the agent that asked for them",
    });
    if let Some(op) = body.get("op") {
        post["op"] = op.clone();
    }
    let Some(asked) = crate::agent_post::asked_with_dispatch_work(&post) else {
        return fwd("a Send back post the native post door does not own");
    };
    let posted = match crate::agent_post::decide(rec, &asked, world)? {
        crate::agent_post::Decision::Posted(posted) => posted,
        crate::agent_post::Decision::Refused { status, body } => {
            return Ok(Decision::Refused { status, body });
        }
        crate::agent_post::Decision::NeedsOffers => return Ok(Decision::NeedsOffers),
        crate::agent_post::Decision::Forward(why) => return Ok(Decision::Forward(why)),
    };
    let replayed = posted.operation.get("replayed").is_some_and(Py::truthy);
    let mut operation = posted.operation.clone();
    if !replayed {
        let expectations = operation
            .get("expectations")
            .and_then(Py::as_list)
            .unwrap_or(&[]);
        let caused_by = expectations.first().and_then(Py::as_str);
        let marked_ready = state
            .get("marked_ready")
            .filter(|v| v.truthy())
            .and_then(|v| v.get("entry"))
            .cloned()
            .unwrap_or(Py::None);
        let detail = dict([
            ("set", Py::str(sid)),
            ("post", Py::str(&root)),
            ("block", Py::str(block)),
            ("to", Py::str(&author)),
            ("answers", Py::List(answers.iter().map(Py::str).collect())),
            ("marked_ready", marked_ready),
            (
                "ready",
                state.get("ready").cloned().unwrap_or(Py::Bool(false)),
            ),
            (
                "conflicts",
                state
                    .get("conflicts")
                    .cloned()
                    .unwrap_or_else(|| Py::List(Vec::new())),
            ),
            (
                "words",
                handed
                    .get("words")
                    .cloned()
                    .unwrap_or_else(|| Py::List(Vec::new())),
            ),
            (
                "proposals",
                handed
                    .get("proposals")
                    .cloned()
                    .unwrap_or_else(|| Py::List(Vec::new())),
            ),
            ("expectation", Py::opt_str(caused_by)),
        ]);
        let sent = append_act(
            rec,
            world,
            by,
            "answers-sent-back",
            Some(&conversation),
            operation.get("turn").and_then(Py::as_str),
            Some("sent back to the post's author, to act on now"),
            caused_by,
            std::iter::once(Py::str(sid))
                .chain(answers.iter().map(Py::str))
                .chain(
                    handed
                        .get("words")
                        .and_then(Py::as_list)
                        .unwrap_or(&[])
                        .iter()
                        .cloned(),
                )
                .collect(),
            Some(detail.clone()),
        )?;
        operation.set("sent_back", Py::str(sent));
    }
    operation.set("set", Py::str(sid));
    operation.set("to", Py::str(&author));
    operation.set("answers", Py::List(answers.iter().map(Py::str).collect()));
    operation.set(
        "words",
        handed
            .get("words")
            .cloned()
            .unwrap_or_else(|| Py::List(Vec::new())),
    );
    operation.set(
        "proposals",
        handed
            .get("proposals")
            .cloned()
            .unwrap_or_else(|| Py::List(Vec::new())),
    );
    Ok(Decision::Done(crate::fluid_commands::Done {
        status: 200,
        body: operation,
        dispatch: posted.dispatch.clone(),
        reconcile: Vec::new(),
    }))
}

fn show(rec: &mut Rec<'_, '_>, world: &mut World<'_>, sid: &str, body: &Json) -> R<Decision> {
    let Some(conversation) = body
        .get("conversation")
        .and_then(Json::as_str)
        .map(str::trim)
        .filter(|v| !v.is_empty())
    else {
        return Ok(bad("name the \"conversation\" to show these answers in"));
    };
    let by = saving!(rec, body);
    let by = by.as_str();
    let set = take!(fill::read_set(&mut scope(rec), sid));
    let root = set.root.clone();
    let request = dict([
        ("route", Py::str("response-set-shown")),
        ("set", Py::str(sid)),
        ("conversation", Py::str(conversation)),
    ]);
    keyed(rec, world, by, body, request, None, |rec, world| {
        take!(fill::inert(&mut scope(rec), &root));
        take!(fill::one(
            &mut scope(rec),
            conversation,
            fill::CONVERSATION,
            "Conversation"
        ));
        let home = take!(fill::conversation_of(&mut scope(rec), &root));
        if home.as_deref() == Some(conversation) {
            return Ok(done(dict([
                ("set", Py::str(sid)),
                ("conversation", Py::str(conversation)),
                ("home", Py::Bool(true)),
                ("created", Py::Bool(false)),
            ])));
        }
        if take!(fill::shown_in(&mut scope(rec), sid))
            .iter()
            .any(|shown| shown == conversation)
        {
            return Ok(done(dict([
                ("set", Py::str(sid)),
                ("conversation", Py::str(conversation)),
                ("home", Py::Bool(false)),
                ("created", Py::Bool(false)),
            ])));
        }
        if !crate::anchors::included_in(rec, &root, conversation)? {
            return Ok(refused_dict(dict([
                (
                    "error",
                    Py::str(
                        "the post this block is in is not in that Conversation, so its answers cannot be shown there; include the post there first",
                    ),
                ),
                ("conversation", Py::str(conversation)),
                ("post", Py::str(&root)),
            ])));
        }
        append_link(
            rec,
            world,
            sid,
            conversation,
            SHOWN_IN,
            "the same answers, shown here",
            by,
            Some(UNATTRIBUTED),
        )?;
        append_act(
            rec,
            world,
            by,
            "response-set-shown",
            Some(conversation),
            Some(&root),
            None,
            None,
            vec![Py::str(sid), Py::str(&root), Py::str(conversation)],
            Some(dict([("set", Py::str(sid))])),
        )?;
        Ok(done(dict([
            ("set", Py::str(sid)),
            ("conversation", Py::str(conversation)),
            ("home", Py::Bool(false)),
            ("created", Py::Bool(true)),
        ])))
    })
}

fn open_set(
    rec: &mut Rec<'_, '_>,
    world: &mut World<'_>,
    body: &Json,
    checker: fill::Checker<'_>,
) -> R<Decision> {
    let (Some(post), Some(block)) = (
        body.get("post")
            .and_then(Json::as_str)
            .map(str::trim)
            .filter(|v| !v.is_empty()),
        body.get("block")
            .and_then(Json::as_str)
            .map(str::trim)
            .filter(|v| !v.is_empty()),
    ) else {
        return Ok(bad(
            "name the block: its \"post\" and its \"block\" (name=)",
        ));
    };
    let part = match body.get("part") {
        None => Py::int(0),
        Some(Json::Number(n)) if n.as_i64().is_some() => Py::int(n.as_i64().expect("checked")),
        _ => return Ok(bad("\"part\" is the text part's index")),
    };
    let by = saving!(rec, body);
    let by = by.as_str();
    let mode = match body.get("mode") {
        None => Some("shared"),
        Some(Json::String(mode)) => Some(mode.as_str()),
        _ => None,
    };
    let mode_value = body
        .get("mode")
        .and_then(|value| mentis_record::pyjson::loads(&value.to_string()))
        .unwrap_or_else(|| Py::str("shared"));
    // `_one` precedes the keyed transaction in Python.
    take!(fill::one(&mut scope(rec), by, "participant", "participant"));
    let Some(mode) = mode.filter(|mode| matches!(*mode, "shared" | "each")) else {
        return Ok(refused_dict(dict([
            (
                "error",
                Py::str("a response set's mode is 'shared' or 'each'"),
            ),
            ("mode", mode_value),
        ])));
    };
    take!(fill::one(&mut scope(rec), post, fill::CONTRIBUTION, "Turn"));
    let root = take!(fill::post_root(&mut scope(rec), post));
    let request = dict([
        ("route", Py::str("response-set")),
        ("post", Py::str(&root)),
        ("part", part.clone()),
        ("block", Py::str(block)),
        ("mode", mode_value.clone()),
    ]);
    let conversation = take!(fill::conversation_of(&mut scope(rec), &root));
    keyed(rec, world, by, body, request, None, |rec, world| {
        take!(fill::inert(&mut scope(rec), &root));
        let holder = (mode == "each").then_some(by);
        for set in take!(fill::sets_on(&mut scope(rec), &root)) {
            if set.body.get("part") == Some(&part)
                && set.body.get("block").and_then(Py::as_str) == Some(block)
                && set.body.get("mode").and_then(Py::as_str) == Some(mode)
                && set.body.get("holder").and_then(Py::as_str) == holder
                && !set.body.get("started_from").is_some_and(Py::truthy)
            {
                return Ok(done(dict([
                    ("set", Py::str(&set.id)),
                    ("created", Py::Bool(false)),
                    ("post", Py::str(&root)),
                ])));
            }
        }
        let (check, version) = take!(fill::block_check(
            &mut scope(rec),
            checker,
            &root,
            &part,
            block,
            Py::Dict(Vec::new())
        ));
        take!(fill::refuse_unsaveable(&check, block));
        let sid = append_entry(
            rec,
            world,
            fill::RESPONSE_SET,
            dict([
                ("post", Py::str(&root)),
                ("version", Py::str(&version)),
                ("part", part.clone()),
                ("block", Py::str(block)),
                ("type", check.get("type").cloned().unwrap_or(Py::None)),
                ("mode", Py::str(mode)),
                ("holder", Py::opt_str(holder)),
            ]),
            by,
            Some(UNATTRIBUTED),
            None,
        )?;
        append_link(
            rec,
            world,
            &sid,
            &root,
            fill::RESPONDS_TO,
            "responds to this post",
            by,
            Some(UNATTRIBUTED),
        )?;
        append_act(
            rec,
            world,
            by,
            "response-set-opened",
            conversation.as_deref(),
            Some(&root),
            None,
            None,
            vec![Py::str(&sid), Py::str(&root)],
            Some(dict([
                ("block", Py::str(block)),
                ("part", part.clone()),
                ("mode", Py::str(mode)),
            ])),
        )?;
        Ok(done(dict([
            ("set", Py::str(&sid)),
            ("created", Py::Bool(true)),
            ("post", Py::str(&root)),
        ])))
    })
}

fn answer(
    rec: &mut Rec<'_, '_>,
    world: &mut World<'_>,
    sid: &str,
    body: &Json,
    checker: fill::Checker<'_>,
) -> R<Decision> {
    let Some(field) = body
        .get("field")
        .and_then(Json::as_str)
        .filter(|v| !v.trim().is_empty())
    else {
        return Ok(bad("name the \"field\" this answers"));
    };
    if body.get("value").is_none() {
        return Ok(bad("say the field's \"value\""));
    }
    let value = mentis_record::pyjson::loads(&body["value"].to_string())
        .ok_or(Stop::Forward("an answer value Python has to read"))?;
    let replaces = match ids(body, "replaces") {
        Ok(v) => v,
        Err(d) => return Ok(d),
    };
    let note = match body.get("note") {
        None | Some(Json::Null) => None,
        Some(Json::String(v)) => Some(v.as_str()),
        _ => return Ok(bad("\"note\" is text")),
    };
    let conversation = match body.get("conversation") {
        None | Some(Json::Null) => None,
        Some(Json::String(v)) => Some(v.as_str()),
        _ => return Ok(bad("\"conversation\" is text")),
    };
    let by = saving!(rec, body);
    let by = by.as_str();
    let set = take!(fill::read_set(&mut scope(rec), sid));
    let request = dict([
        ("route", Py::str("answer")),
        ("set", Py::str(sid)),
        ("field", Py::str(field)),
        ("value", value.clone()),
        ("replaces", Py::List(replaces.iter().map(Py::str).collect())),
        ("note", Py::opt_str(note)),
        ("conversation", Py::opt_str(conversation)),
    ]);
    keyed(rec, world, by, body, request, None, |rec, world| {
        answer_inner(
            rec,
            world,
            &set,
            field,
            value.clone(),
            &replaces,
            note,
            conversation,
            by,
            checker,
        )
    })
}

fn fields_at_version(
    rec: &mut Rec<'_, '_>,
    checker: fill::Checker<'_>,
    version: &str,
    part: &Py,
    block: &str,
) -> R<Option<Vec<(String, Py)>>> {
    let entry = match got(fill::entry(&mut scope(rec), version))? {
        Ok(entry) => entry,
        Err(_) => return fwd("a version refusal inside move"),
    };
    let Some(entry) = entry else {
        return Ok(Some(Vec::new()));
    };
    let Some(text) = strict(
        fill::part_text(&entry.body, part),
        "a version's text part Python reads another way",
    )?
    else {
        return Ok(Some(Vec::new()));
    };
    let check = strict(
        checker.answers(&text, block, Py::Dict(Vec::new())),
        "a version's block Python checks another way",
    )?;
    if !check.get("checked").is_some_and(Py::truthy) {
        return Ok(None);
    }
    let fields = strict(
        fill::declared(&check),
        "a version's fields Python reads another way",
    )?;
    Ok(Some(
        fields
            .into_iter()
            .map(|(id, declaration)| {
                let kind = declaration.get("kind").cloned().unwrap_or(Py::None);
                (id, kind)
            })
            .collect(),
    ))
}

fn same_fields(a: &[(String, Py)], b: &[(String, Py)]) -> bool {
    a.iter().all(|(id, kind)| {
        b.iter()
            .find(|(other, _)| other == id)
            .is_some_and(|(_, held)| fill::same_value(kind, held))
    })
}

fn start_new(
    rec: &mut Rec<'_, '_>,
    world: &mut World<'_>,
    sid: &str,
    body: &Json,
    checker: fill::Checker<'_>,
) -> R<Decision> {
    let (copy_all, copy) = match body.get("copy") {
        None | Some(Json::Null) => (false, Vec::new()),
        Some(Json::Bool(true)) => (true, Vec::new()),
        Some(Json::Array(values))
            if values
                .iter()
                .all(|v| v.as_str().is_some_and(|s| !s.is_empty())) =>
        {
            (
                false,
                values
                    .iter()
                    .filter_map(Json::as_str)
                    .map(str::to_owned)
                    .collect(),
            )
        }
        _ => return Ok(bad("\"copy\" is true, or a list of the fields to copy")),
    };
    let conversation = match body.get("conversation") {
        None | Some(Json::Null) => None,
        Some(Json::String(value)) => Some(value.as_str()),
        _ => return Ok(bad("\"conversation\" is text")),
    };
    let by = saving!(rec, body);
    let by = by.as_str();
    let set = take!(fill::read_set(&mut scope(rec), sid));
    let root = set.root.clone();
    let copy_value = if copy_all {
        Py::Bool(true)
    } else {
        let mut sorted = copy.clone();
        sorted.sort();
        Py::List(sorted.iter().map(Py::str).collect())
    };
    let request = dict([
        ("route", Py::str("response-set-started")),
        ("set", Py::str(sid)),
        ("copy", copy_value),
        ("conversation", Py::opt_str(conversation)),
    ]);
    let home = take!(fill::conversation_of(&mut scope(rec), &root));
    keyed(rec, world, by, body, request, None, |rec, world| {
        take!(fill::inert(&mut scope(rec), &root));
        let where_ = conversation
            .filter(|value| !value.is_empty())
            .or(home.as_deref());
        let shown = take!(fill::shown_in(&mut scope(rec), sid))
            .iter()
            .any(|v| Some(v.as_str()) == where_);
        let included = match where_ {
            Some(v) => crate::anchors::included_in(rec, &root, v)?,
            None => false,
        };
        if where_ != home.as_deref() && !shown && !included {
            return Ok(refused_dict(dict([
                (
                    "error",
                    Py::str("the post this block is in is not in that Conversation"),
                ),
                ("conversation", Py::opt_str(where_)),
            ])));
        }
        let block = take!(set.block()).to_owned();
        let (check, version) = take!(fill::block_check(
            &mut scope(rec),
            checker,
            &root,
            &set.part(),
            &block,
            Py::Dict(Vec::new())
        ));
        take!(fill::refuse_unsaveable(&check, &block));
        let answers = take!(fill::members(&mut scope(rec), sid, fill::ANSWER));
        let refs: Vec<_> = answers.iter().collect();
        let heads = take!(fill::heads(&refs));
        let fields: Vec<String> = if copy_all {
            let mut fields: Vec<_> = heads.iter().map(|(field, _)| field.clone()).collect();
            fields.sort();
            fields
        } else {
            copy.clone()
        };
        let torn: Vec<String> = fields
            .iter()
            .filter(|field| {
                heads
                    .iter()
                    .find(|(name, _)| name == *field)
                    .is_some_and(|(_, xs)| xs.len() > 1)
            })
            .cloned()
            .collect();
        if !torn.is_empty() {
            return Ok(refused_dict(dict([
                (
                    "error",
                    Py::str(format!(
                        "these fields have answers in conflict, so there is no one value to copy: {}",
                        torn.join(", ")
                    )),
                ),
                ("conflicts", Py::List(torn.iter().map(Py::str).collect())),
            ])));
        }
        let missing: Vec<String> = fields
            .iter()
            .filter(|field| !heads.iter().any(|(name, _)| name == *field))
            .cloned()
            .collect();
        if !missing.is_empty() {
            return Ok(refused_dict(dict([
                (
                    "error",
                    Py::str(format!(
                        "nothing was answered to copy for: {}",
                        missing.join(", ")
                    )),
                ),
                ("fields", Py::List(missing.iter().map(Py::str).collect())),
            ])));
        }
        let new = append_entry(
            rec,
            world,
            fill::RESPONSE_SET,
            dict([
                ("post", Py::str(&root)),
                ("version", Py::str(&version)),
                ("part", set.part()),
                ("block", Py::str(&block)),
                ("type", set.get("type")),
                ("mode", set.get("mode")),
                (
                    "holder",
                    if set.mode() == Some("each") {
                        Py::str(by)
                    } else {
                        Py::None
                    },
                ),
                ("started_from", Py::str(sid)),
                ("conversation", Py::opt_str(where_)),
            ]),
            by,
            Some(UNATTRIBUTED),
            None,
        )?;
        append_link(
            rec,
            world,
            &new,
            &root,
            fill::RESPONDS_TO,
            "responds to this post",
            by,
            Some(UNATTRIBUTED),
        )?;
        if where_ != home.as_deref() {
            append_link(
                rec,
                world,
                &new,
                where_.unwrap_or(""),
                SHOWN_IN,
                "started here",
                by,
                Some(UNATTRIBUTED),
            )?;
        }
        let new_set = take!(fill::read_set(&mut scope(rec), &new));
        let mut copied = Vec::new();
        for field in &fields {
            let old = heads
                .iter()
                .find(|(name, _)| name == field)
                .expect("validated")
                .1[0];
            let value = old
                .body
                .get("value")
                .cloned()
                .ok_or(Stop::Forward("an answer with no value"))?;
            let note = old.body.get("note").and_then(Py::as_str);
            let decision = answer_inner(
                rec,
                world,
                &new_set,
                field,
                value,
                &[],
                note,
                where_,
                by,
                checker,
            )?;
            let Decision::Done(done) = decision else {
                return Ok(decision);
            };
            let aid = done
                .body
                .get("answer")
                .and_then(Py::as_str)
                .ok_or(Stop::Forward("a copied answer with no id"))?;
            copied.push((aid.to_owned(), Py::str(&old.id)));
        }
        append_act(
            rec,
            world,
            by,
            "response-set-started",
            where_,
            Some(&root),
            None,
            None,
            vec![Py::str(&new), Py::str(sid), Py::str(&root)],
            Some(dict([
                ("set", Py::str(&new)),
                ("from", Py::str(sid)),
                ("copied", Py::Dict(copied.clone())),
            ])),
        )?;
        Ok(done(dict([
            ("set", Py::str(&new)),
            ("started_from", Py::str(sid)),
            ("post", Py::str(&root)),
            ("conversation", Py::opt_str(where_)),
            ("copied", Py::Dict(copied)),
        ])))
    })
}

fn move_answers(
    rec: &mut Rec<'_, '_>,
    world: &mut World<'_>,
    sid: &str,
    body: &Json,
    checker: fill::Checker<'_>,
) -> R<Decision> {
    let confirm = match body.get("confirm") {
        None | Some(Json::Null) => false,
        Some(Json::Bool(value)) => *value,
        _ => return Ok(bad("\"confirm\" is true or false")),
    };
    let by = saving!(rec, body);
    let by = by.as_str();
    let set = take!(fill::read_set(&mut scope(rec), sid));
    let root = set.root.clone();
    let request = dict([
        ("route", Py::str("move")),
        ("set", Py::str(sid)),
        ("confirm", Py::Bool(confirm)),
    ]);
    keyed(rec, world, by, body, request, None, |rec, world| {
        take!(fill::inert(&mut scope(rec), &root));
        let (version, _) = take!(fill::current_version(&mut scope(rec), &root));
        let block = take!(set.block()).to_owned();
        let Some(current) = fields_at_version(rec, checker, &version, &set.part(), &block)? else {
            return Ok(refused_dict(dict([(
                "error",
                Py::str(
                    "the fields could not be read here (the render engine is not installed), so nothing is moved",
                ),
            )])));
        };
        let answers = take!(fill::members(&mut scope(rec), sid, fill::ANSWER));
        let refs: Vec<_> = answers.iter().collect();
        let heads = take!(fill::heads(&refs));
        let old: Vec<_> = heads
            .iter()
            .filter(|(_, xs)| {
                xs.len() == 1
                    && xs[0].body.get("version").and_then(Py::as_str) != Some(version.as_str())
            })
            .map(|(_, xs)| xs[0])
            .collect();
        let mut earlier: HashMap<String, Option<Vec<(String, Py)>>> = HashMap::new();
        let mut plan = Vec::new();
        for answer in &old {
            let held_version = answer
                .body
                .get("version")
                .and_then(Py::as_str)
                .ok_or(Stop::Forward("an earlier answer naming no version"))?
                .to_owned();
            if !earlier.contains_key(&held_version) {
                earlier.insert(
                    held_version.clone(),
                    fields_at_version(rec, checker, &held_version, &set.part(), &block)?,
                );
            }
            let field = answer
                .body
                .get("field")
                .and_then(Py::as_str)
                .ok_or(Stop::Forward("an answer naming no field"))?;
            let was = earlier
                .get(&held_version)
                .expect("inserted")
                .as_deref()
                .unwrap_or(&[]);
            let matches = current
                .iter()
                .find(|(id, _)| id == field)
                .zip(was.iter().find(|(id, _)| id == field))
                .is_some_and(|((_, now), (_, then))| fill::same_value(now, then));
            plan.push(dict([
                ("answer", Py::str(&answer.id)),
                ("field", Py::str(field)),
                ("matches", Py::Bool(matches)),
            ]));
        }
        let clean = earlier
            .values()
            .all(|was| was.as_deref().is_some_and(|was| same_fields(was, &current)))
            && plan
                .iter()
                .all(|p| p.get("matches") == Some(&Py::Bool(true)));
        if plan.is_empty() || (!clean && !confirm) {
            return Ok(done(dict([
                ("set", Py::str(sid)),
                ("moved", Py::Bool(false)),
                ("version", Py::str(&version)),
                ("plan", Py::List(plan)),
                ("one_step", Py::Bool(clean)),
            ])));
        }
        let mut moved = Vec::new();
        for (answer, planned) in old.iter().zip(plan.iter()) {
            if planned.get("matches") != Some(&Py::Bool(true)) {
                continue;
            }
            let field = answer
                .body
                .get("field")
                .and_then(Py::as_str)
                .expect("read above");
            let value = answer
                .body
                .get("value")
                .cloned()
                .ok_or(Stop::Forward("an answer with no value"))?;
            let note = answer.body.get("note").and_then(Py::as_str);
            let where_ = answer.body.get("conversation").and_then(Py::as_str);
            let decision = answer_inner(
                rec,
                world,
                &set,
                field,
                value,
                std::slice::from_ref(&answer.id),
                note,
                where_,
                by,
                checker,
            )?;
            let Decision::Done(done) = decision else {
                return Ok(decision);
            };
            moved.push(Py::str(
                done.body
                    .get("answer")
                    .and_then(Py::as_str)
                    .ok_or(Stop::Forward("a moved answer with no id"))?,
            ));
        }
        Ok(done(dict([
            ("set", Py::str(sid)),
            ("moved", Py::Bool(true)),
            ("version", Py::str(&version)),
            ("plan", Py::List(plan)),
            ("one_step", Py::Bool(clean)),
            ("answers", Py::List(moved)),
        ])))
    })
}

#[allow(clippy::too_many_arguments)]
fn answer_inner(
    rec: &mut Rec<'_, '_>,
    world: &mut World<'_>,
    set: &fill::Set,
    field: &str,
    value: Py,
    replaces: &[String],
    note: Option<&str>,
    conversation: Option<&str>,
    by: &str,
    checker: fill::Checker<'_>,
) -> R<Decision> {
    let sid = set.id.as_str();
    let root = set.root.as_str();
    let block = take!(set.block()).to_owned();
    take!(fill::inert(&mut scope(rec), root));
    if set.mode() == Some("each") && set.holder() != Some(by) {
        return Ok(refused_dict(dict([
            (
                "error",
                Py::str("this response set is its holder's own; only they answer in it"),
            ),
            ("holder", Py::opt_str(set.holder())),
        ])));
    }
    let where_ = match given_in(rec, sid, root, conversation)? {
        Ok(v) => v,
        Err(d) => return Ok(d),
    };
    let every = take!(fill::members(&mut scope(rec), sid, fill::ANSWER));
    for replaced in replaces {
        let Some(old) = every.iter().find(|a| &a.id == replaced) else {
            return Ok(refused_dict(dict([
                (
                    "error",
                    Py::str("an answer replaces only answers in the same response set"),
                ),
                ("replaces", Py::str(replaced)),
            ])));
        };
        if old.body.get("field").and_then(Py::as_str) != Some(field) {
            return Ok(refused_dict(dict([
                (
                    "error",
                    Py::str("an answer replaces only answers to the same field"),
                ),
                ("replaces", Py::str(replaced)),
                ("field", old.body.get("field").cloned().unwrap_or(Py::None)),
            ])));
        }
    }
    let values = dict([(field, value.clone())]);
    let (check, version) = take!(fill::block_check(
        &mut scope(rec),
        checker,
        root,
        &set.part(),
        &block,
        values
    ));
    take!(fill::refuse_unsaveable(&check, &block));
    let kept = take!(fill::recorded_check(&check, field));
    let aid = append_entry(
        rec,
        world,
        fill::ANSWER,
        dict([
            ("set", Py::str(sid)),
            ("field", Py::str(field)),
            ("value", value),
            (
                "note",
                note.filter(|v| !v.trim_matches(is_py_space).is_empty())
                    .map_or(Py::None, Py::str),
            ),
            ("replaces", Py::List(replaces.iter().map(Py::str).collect())),
            ("version", Py::str(&version)),
            ("check", kept.clone()),
            ("conversation", Py::opt_str(where_.as_deref())),
        ]),
        by,
        Some(UNATTRIBUTED),
        None,
    )?;
    append_link(
        rec,
        world,
        &aid,
        sid,
        IN_RESPONSE_SET,
        "answers in this set",
        by,
        Some(UNATTRIBUTED),
    )?;
    for old in replaces {
        append_link(
            rec,
            world,
            &aid,
            old,
            "supersedes",
            "a later answer to the same field",
            by,
            Some(UNATTRIBUTED),
        )?;
    }
    append_act(
        rec,
        world,
        by,
        "answer-recorded",
        where_.as_deref(),
        Some(root),
        None,
        None,
        std::iter::once(Py::str(&aid))
            .chain(std::iter::once(Py::str(sid)))
            .chain(replaces.iter().map(Py::str))
            .collect(),
        Some(dict([("field", Py::str(field)), ("set", Py::str(sid))])),
    )?;
    let now = take!(fill::members(&mut scope(rec), sid, fill::ANSWER));
    let refs: Vec<_> = now.iter().collect();
    let heads = take!(fill::heads(&refs));
    let mut out = dict([
        ("answer", Py::str(&aid)),
        ("set", Py::str(sid)),
        ("field", Py::str(field)),
        (
            "checked",
            kept.get("checked").cloned().unwrap_or(Py::Bool(true)),
        ),
    ]);
    if kept.get("checked").is_some_and(Py::truthy) {
        out.set(
            "problems",
            kept.get("problems")
                .cloned()
                .unwrap_or(Py::List(Vec::new())),
        );
    } else {
        out.set("says", Py::str(fill::NOT_CHECKED_HERE));
        out.set("why_not", kept.get("why_not").cloned().unwrap_or(Py::None));
    }
    if let Some((_, xs)) = heads.iter().find(|(name, _)| name == field)
        && xs.len() > 1
    {
        let mut conflict: Vec<String> = xs.iter().map(|a| a.id.clone()).collect();
        conflict.sort();
        out.set("conflict", Py::List(conflict.iter().map(Py::str).collect()));
    }
    Ok(done(out))
}

fn interpretation_reply(
    rec: &mut Rec<'_, '_>,
    world: &mut World<'_>,
    iid: &str,
    outcome: &str,
    body: &Json,
    checker: fill::Checker<'_>,
) -> R<Decision> {
    let replaces_named = body.get("replaces").is_some_and(|v| !v.is_null());
    let replaces = match ids(body, "replaces") {
        Ok(v) => v,
        Err(d) => return Ok(d),
    };
    let reason = match body.get("reason") {
        None | Some(Json::Null) => None,
        Some(Json::String(v)) => Some(v.as_str()),
        _ => return Ok(bad("\"reason\" is text")),
    };
    if body
        .get("changed_to")
        .is_some_and(|v| !v.is_null() && !v.is_object())
    {
        return Ok(bad("\"changed_to\" is the changed proposal, an object"));
    }
    let by = saving!(rec, body);
    let by = by.as_str();
    let interpretation = take!(fill::one(
        &mut scope(rec),
        iid,
        fill::INTERPRETATION,
        "interpretation"
    ));
    let Some(sid) = interpretation
        .body
        .get("set")
        .and_then(Py::as_str)
        .map(str::to_owned)
    else {
        return fwd("an interpretation naming no response set");
    };
    let Some(words_id) = interpretation
        .body
        .get("words")
        .and_then(Py::as_str)
        .map(str::to_owned)
    else {
        return fwd("an interpretation naming no own words");
    };
    let set = take!(fill::read_set(&mut scope(rec), &sid));
    let root = set.root.clone();
    let request = dict([
        ("route", Py::str("interpretation-reply")),
        ("interpretation", Py::str(iid)),
        ("outcome", Py::str(outcome)),
        (
            "value",
            body.get("value")
                .and_then(|v| mentis_record::pyjson::loads(&v.to_string()))
                .unwrap_or(Py::None),
        ),
        (
            "changed_to",
            body.get("changed_to")
                .and_then(|v| mentis_record::pyjson::loads(&v.to_string()))
                .unwrap_or(Py::None),
        ),
        (
            "replaces",
            if replaces_named {
                Py::List(replaces.iter().map(Py::str).collect())
            } else {
                Py::None
            },
        ),
        ("reason", Py::opt_str(reason)),
    ]);
    let conversation = take!(fill::conversation_of(&mut scope(rec), &root));
    keyed(rec, world, by, body, request, None, |rec, world| {
        take!(fill::inert(&mut scope(rec), &root));
        let words = take!(fill::one(
            &mut scope(rec),
            &words_id,
            fill::OWN_WORDS,
            "own words"
        ));
        if words.by.as_deref() != Some(by) {
            return Ok(refused_dict(dict([
                (
                    "error",
                    Py::str(
                        "only the person whose words these are confirms, changes or declines what was read into them",
                    ),
                ),
                ("for", Py::opt_str(words.by.as_deref())),
            ])));
        }
        for earlier in take!(fill::members(
            &mut scope(rec),
            &sid,
            fill::INTERPRETATION_REPLY
        )) {
            if earlier.body.get("interpretation").and_then(Py::as_str) == Some(iid) {
                let earlier_outcome = earlier
                    .body
                    .get("outcome")
                    .and_then(Py::as_str)
                    .unwrap_or("");
                return Ok(refused_dict(dict([
                    (
                        "error",
                        Py::str(format!(
                            "this interpretation was already {earlier_outcome}; ask for it to be read again instead"
                        )),
                    ),
                    ("reply", Py::str(&earlier.id)),
                    ("outcome", Py::str(earlier_outcome)),
                ])));
            }
        }
        let proposes = interpretation
            .body
            .get("proposes")
            .cloned()
            .ok_or(Stop::Forward("an interpretation proposing nothing"))?;
        let mut answer_id = None;
        let mut changed = Py::None;
        let mut against: Option<Vec<String>> = None;
        if outcome != "declined" {
            let fields = take!(fill::fields_now(
                &mut scope(rec),
                checker,
                &root,
                &set.part(),
                take!(set.block())
            ));
            let (stale, why) = take!(fill::out_of_date(&interpretation.body, fields.as_deref()));
            if stale == Py::Bool(true) {
                return Ok(refused_dict(dict([
                    (
                        "error",
                        Py::str(format!(
                            "{}, so this interpretation is out of date: decline it, or ask for your words to be read again",
                            why.as_str().unwrap_or("what it read changed")
                        )),
                    ),
                    ("out_of_date", Py::Bool(true)),
                ])));
            }
            match proposes.get("type").and_then(Py::as_str) {
                Some("set-field") => {
                    let field = proposes
                        .get("field")
                        .and_then(Py::as_str)
                        .ok_or(Stop::Forward("a proposed answer naming no field"))?;
                    let value = if outcome == "confirmed" {
                        proposes
                            .get("value")
                            .cloned()
                            .ok_or(Stop::Forward("a proposed answer naming no value"))?
                    } else {
                        match body.get("value") {
                            None | Some(Json::Null) => {
                                return Ok(refused_dict(dict([(
                                    "error",
                                    Py::str("a changed answer says its value"),
                                )])));
                            }
                            Some(value) => mentis_record::pyjson::loads(&value.to_string()).ok_or(
                                Stop::Forward("a changed answer value Python has to read"),
                            )?,
                        }
                    };
                    let answers = take!(fill::members(&mut scope(rec), &sid, fill::ANSWER));
                    let refs: Vec<_> = answers.iter().collect();
                    let heads = take!(fill::heads(&refs));
                    let mut current: Vec<String> = heads
                        .iter()
                        .find(|(name, _)| name == field)
                        .map(|(_, xs)| xs.iter().map(|a| a.id.clone()).collect())
                        .unwrap_or_default();
                    current.sort();
                    let mut seen = replaces.clone();
                    seen.sort();
                    if seen != current {
                        return Ok(refused_dict(dict([
                            (
                                "error",
                                Py::str(
                                    "this field's answers changed since you looked, so nothing was confirmed: look again, then confirm naming the answers it replaces",
                                ),
                            ),
                            ("field", Py::str(field)),
                            ("seen", Py::List(seen.iter().map(Py::str).collect())),
                            ("current", Py::List(current.iter().map(Py::str).collect())),
                        ])));
                    }
                    let decision = answer_inner(
                        rec, world, &set, field, value, &seen, None, None, by, checker,
                    )?;
                    let Decision::Done(done) = decision else {
                        return Ok(decision);
                    };
                    answer_id = Some(
                        done.body
                            .get("answer")
                            .and_then(Py::as_str)
                            .ok_or(Stop::Forward("an interpretation's answer naming no entry"))?
                            .to_owned(),
                    );
                    against = Some(seen);
                }
                Some("add-row") if outcome == "changed" => {
                    let Some(Json::Object(changed_to)) = body.get("changed_to") else {
                        return Ok(refused_dict(dict([(
                            "error",
                            Py::str("a changed proposal says what it is changed to"),
                        )])));
                    };
                    let Some(Json::Object(row)) = changed_to.get("row") else {
                        return Ok(refused_dict(dict([(
                            "error",
                            Py::str(
                                "a proposed row is an object of column names to text, with at least one",
                            ),
                        )])));
                    };
                    if row.is_empty()
                        || row
                            .iter()
                            .any(|(k, v)| k.is_empty() || v.as_str().is_none())
                    {
                        return Ok(refused_dict(dict([(
                            "error",
                            Py::str(
                                "a proposed row is an object of column names to text, with at least one",
                            ),
                        )])));
                    }
                    changed = dict([
                        ("type", Py::str("add-row")),
                        (
                            "row",
                            mentis_record::pyjson::loads(&Json::Object(row.clone()).to_string())
                                .unwrap_or(Py::None),
                        ),
                    ]);
                }
                Some("add-field") if outcome == "changed" => {
                    let Some(Json::Object(changed_to)) = body.get("changed_to") else {
                        return Ok(refused_dict(dict([(
                            "error",
                            Py::str("a changed proposal says what it is changed to"),
                        )])));
                    };
                    let Some(Json::Object(spec)) = changed_to.get("field") else {
                        return Ok(refused_dict(dict([(
                            "error",
                            Py::str(
                                "a proposed field says at least its id and its kind: {id, kind, label?}",
                            ),
                        )])));
                    };
                    let valid = spec
                        .get("id")
                        .and_then(Json::as_str)
                        .is_some_and(|s| !s.trim().is_empty())
                        && spec
                            .get("kind")
                            .and_then(Json::as_str)
                            .is_some_and(|s| !s.trim().is_empty());
                    if !valid {
                        return Ok(refused_dict(dict([(
                            "error",
                            Py::str(
                                "a proposed field says at least its id and its kind: {id, kind, label?}",
                            ),
                        )])));
                    }
                    let id = spec.get("id").and_then(Json::as_str).expect("validated");
                    if fields
                        .as_ref()
                        .is_some_and(|fields| fields.iter().any(|(held, _)| held == id))
                    {
                        return Ok(refused_dict(dict([
                            (
                                "error",
                                Py::str("the form already has a field with that id"),
                            ),
                            ("field", Py::str(id)),
                        ])));
                    }
                    changed = dict([
                        ("type", Py::str("add-field")),
                        (
                            "field",
                            mentis_record::pyjson::loads(&Json::Object(spec.clone()).to_string())
                                .unwrap_or(Py::None),
                        ),
                    ]);
                }
                Some("add-row" | "add-field") => {}
                _ => return fwd("an interpretation proposal Python has to read"),
            }
        }
        let rid = append_entry(
            rec,
            world,
            fill::INTERPRETATION_REPLY,
            dict([
                ("set", Py::str(&sid)),
                ("interpretation", Py::str(iid)),
                ("outcome", Py::str(outcome)),
                ("answer", Py::opt_str(answer_id.as_deref())),
                ("changed_to", changed),
                (
                    "reason",
                    reason
                        .filter(|v| !v.trim_matches(is_py_space).is_empty())
                        .map_or(Py::None, Py::str),
                ),
            ]),
            by,
            Some(UNATTRIBUTED),
            None,
        )?;
        append_link(
            rec,
            world,
            &rid,
            &sid,
            IN_RESPONSE_SET,
            &format!("interpretation {outcome}"),
            by,
            Some(UNATTRIBUTED),
        )?;
        let mut detail = dict([("set", Py::str(&sid)), ("interpretation", Py::str(iid))]);
        if let Some(against) = &against {
            detail.set("against", Py::List(against.iter().map(Py::str).collect()));
        }
        let mut about = vec![Py::str(&rid), Py::str(iid), Py::str(&sid)];
        if let Some(answer) = &answer_id {
            about.push(Py::str(answer));
        }
        append_act(
            rec,
            world,
            by,
            &format!("interpretation-{outcome}"),
            conversation.as_deref(),
            Some(&root),
            None,
            None,
            about,
            Some(detail),
        )?;
        let mut out = dict([
            ("reply", Py::str(&rid)),
            ("interpretation", Py::str(iid)),
            ("outcome", Py::str(outcome)),
            ("set", Py::str(&sid)),
        ]);
        if let Some(answer) = answer_id {
            out.set("answer", Py::str(&answer));
        }
        Ok(done(out))
    })
}

pub(crate) fn decide(
    rec: &mut Rec<'_, '_>,
    cmd: &Command,
    body: &Json,
    world: &mut World<'_>,
    checker: Option<fill::Checker<'_>>,
    brain: Option<&str>,
) -> R<Decision> {
    if !body.is_object() {
        return Ok(bad("the body is a JSON object"));
    }
    // `set_ready` and `set_send_back` name the owner first; the saving commands after their
    // own checks (`saving_owner`).
    let first = match cmd {
        Command::ResponseSet(_, verb) if verb == "ready" || verb == "send-back" => {
            match owner_or_refusal(rec)? {
                Ok(by) => by,
                Err(decision) => return Ok(decision),
            }
        }
        _ => String::new(),
    };
    match cmd {
        Command::ResponseSet(sid, verb) if verb == "own-words" => own_words(rec, world, sid, body),
        Command::ResponseSet(sid, verb) if verb == "ready" => ready(rec, world, sid, body, &first),
        Command::ResponseSet(sid, verb) if verb == "send-back" => match checker {
            Some(checker) => send_back(rec, world, sid, body, &first, checker, brain),
            None => Ok(Decision::Forward(
                "response-set send-back needs the render bundle",
            )),
        },
        Command::ResponseSet(sid, verb) if verb == "show" => show(rec, world, sid, body),
        Command::ResponseSets => match checker {
            Some(checker) => open_set(rec, world, body, checker),
            None => Ok(Decision::Forward(
                "response-set open needs the render bundle",
            )),
        },
        Command::ResponseSet(sid, verb) if verb == "answers" => match checker {
            Some(checker) => answer(rec, world, sid, body, checker),
            None => Ok(Decision::Forward(
                "response-set answer needs the render bundle",
            )),
        },
        Command::ResponseSet(sid, verb) if verb == "start-new" => match checker {
            Some(checker) => start_new(rec, world, sid, body, checker),
            None => Ok(Decision::Forward(
                "response-set start needs the render bundle",
            )),
        },
        Command::ResponseSet(sid, verb) if verb == "move" => match checker {
            Some(checker) => move_answers(rec, world, sid, body, checker),
            None => Ok(Decision::Forward(
                "response-set move needs the render bundle",
            )),
        },
        Command::Interpretation(iid, verb) => match checker {
            Some(checker) => interpretation_reply(
                rec,
                world,
                iid,
                match verb.as_str() {
                    "confirm" => "confirmed",
                    "change" => "changed",
                    _ => "declined",
                },
                body,
                checker,
            ),
            None => Ok(Decision::Forward(
                "interpretation reply needs the render bundle",
            )),
        },
        Command::ResponseSet(_, _) => Ok(Decision::Forward(
            "response-set owner mutation not moved yet",
        )),
        _ => unreachable!("only response commands enter this module"),
    }
}
