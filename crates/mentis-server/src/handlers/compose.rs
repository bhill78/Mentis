//! The composer's reads (lane npcompose).
//!
//! `GET /api/continuation?replies_to=<turn>&participant=<id>` (`web/__init__.py`, "WHAT A REPLY
//! WOULD CONTINUE"): the same read `posting.continuation` decides by
//! ([`crate::agent_post_reply::candidates`], `ordinary=False`; for Ask Mentis,
//! [`crate::agent_post_intake::follow_up_target`] over `in_reply_to`), with what each candidate's work
//! may do now: `authority_in_force` ([`crate::turns`]), `consent.of_request`
//! (`mentis_ops::asked::request_consent`), `follow_up_for` and its label ([`crate::learning`]) and
//! whether a run of it is live ([`crate::resumption::live_runs`] over `outcomes::own_acts`).
//!
//! `GET /fluid/api/result-ref?ref=<id>` (`fluid/__init__.py`, `rest == "result-ref"`): one exact
//! launch reference, through the owner's read door and the same resolver as Work and Needs You
//! (`inspect._Resolver(st).of`), with the Brain that answered and the change cursor it was read
//! at. No Work association is invented.
//!
//! Reused: [`super::window::ids_named`] (`_read._ids`), [`crate::inspect::Resolver`] (with the kept
//! current work's `found`, as `GET /api/work` gives it), [`crate::front::brain::key`]
//! (`inspect.brain_key`), `mentis_ops::window::reads::change_cursor`.

use mentis_ops::current_work::WAIT;
use mentis_ops::pyjson::{Py, dict};
use mentis_ops::window::reads::change_cursor;
use mentis_record::ReadClass;

use super::query::{Query, bad_request};
use super::window::ids_named;
use super::{Ask, Context, Door, Reply, Route};
use crate::artifacts::Rec;

pub const CONTINUATION: Route = Route {
    name: "continuation",
    door: Door::Api,
    answer: continuation,
};

/// `GET /api/execution`. It reads MARS's catalogue, which a handler cannot wait for, so a front
/// that holds MARS answers it at its connection, behind this route's door (`front/execution.rs`);
/// one that holds none leaves it to Python.
pub const EXECUTION: Route = Route {
    name: "execution",
    door: Door::Api,
    answer: |_, _| Reply::NotOwned,
};

/// `GET /api/authority` (batch E, E-1): what an owner may grant a Work, as the server enforces it --
/// the organising set "May coordinate this work" grants (`worker.AUTHORITY`) and each governed
/// operation with the words that say what it allows ([`mentis_ops::rules::permitted::governed`]). Quiet
/// offers exactly these, so an operation added to the governed set appears there with its words
/// and needs no change in the page. Reads nothing from the record.
pub const AUTHORITY: Route = Route {
    name: "authority",
    door: Door::Api,
    answer: authority,
};

fn authority(_: &Context, ask: &Ask) -> Reply {
    if ask.path != "/api/authority" || ask.method != "GET" {
        return Reply::NotOwned;
    }
    Reply::Answer {
        status: 200,
        content_type: "application/json",
        body: authority_body().into_bytes(),
    }
}

fn authority_body() -> String {
    use mentis_ops::rules::permitted;
    dict([
        (
            "organising",
            Py::List(permitted::authority().iter().map(Py::str).collect()),
        ),
        (
            "governed",
            Py::List(
                permitted::governed()
                    .into_iter()
                    .map(|(op, name, allows)| {
                        dict([
                            ("operation", Py::str(op)),
                            ("name", Py::str(name)),
                            ("allows", Py::str(allows)),
                        ])
                    })
                    .collect(),
            ),
        ),
    ])
    .dumps()
}

pub const RESULT_REF: Route = Route {
    name: "result-ref",
    door: Door::FluidGet,
    answer: result_ref,
};

/// `inspect.brain_of(corpus)` from `brain_key`'s `<corpus_id>@<instance>`.
fn brain_of(key: Option<&str>) -> Py {
    match key.and_then(|key| key.rsplit_once('@')) {
        Some((corpus, instance)) => dict([
            ("corpus_id", Py::str(corpus)),
            ("instance", Py::str(instance)),
        ]),
        None => dict([("corpus_id", Py::None), ("instance", Py::None)]),
    }
}

fn result_ref(context: &Context, ask: &Ask) -> Reply {
    if ask.path.trim_end_matches('/') != "/fluid/api/result-ref" {
        return Reply::NotOwned;
    }
    let Some(query) = Query::parse(&ask.query) else {
        return Reply::NotOwned;
    };
    let refs = match ids_named(query.first("ref"), "ref") {
        Ok(refs) => refs,
        Err(reply) => return reply,
    };
    if refs.len() != 1 {
        return bad_request("name one reference: ?ref=<id>");
    }
    match answer(context, &refs[0]) {
        Some(body) => Reply::Answer {
            status: 200,
            content_type: "application/json",
            body: body.into_bytes(),
        },
        None => Reply::NotOwned,
    }
}

/// The body, or `None` where Python says it (a reference the resolver leaves to Python, which
/// lists what it can't read as `unreadable`).
fn answer(context: &Context, reference: &str) -> Option<String> {
    let record = &*context.record;
    let relations = context
        .current_work
        .current(record, WAIT, |model| model.relations.clone())
        .ok()?;
    let found = |id: &str| relations.found(id);
    let key = crate::front::brain::key(&context.brain, record).ok()?;
    let mut scope = record.read_scope(ReadClass::Foreground).ok()?;
    // `at`, taken before the read, so a change landing during it is reported again.
    let at = change_cursor(scope.position());
    let mut rec = Rec::reading(scope.as_mut(), &context.brain);
    let inspection = crate::inspect::Resolver::new(&found)
        .of(&mut rec, reference)
        .ok()?;
    Some(
        dict([
            ("inspection", inspection),
            ("brain", brain_of(key.as_deref())),
            ("cursor", at),
        ])
        .dumps(),
    )
}

fn continuation(context: &Context, ask: &Ask) -> Reply {
    if ask.path != "/api/continuation" {
        return Reply::NotOwned;
    }
    let Some(query) = Query::parse(&ask.query) else {
        return Reply::NotOwned;
    };
    let replying_to = query.first("replies_to").filter(|v| !v.is_empty());
    let who = query.first("participant").filter(|v| !v.is_empty());
    let record = &*context.record;
    let Ok(mut scope) = record.read_scope(ReadClass::Foreground) else {
        return Reply::Unavailable;
    };
    let mut rec = Rec::reading(scope.as_mut(), &context.brain);
    match candidates_of(&mut rec, replying_to, who) {
        Ok(found) => Reply::Answer {
            status: 200,
            content_type: "application/json",
            body: dict([("candidates", Py::List(found))]).dumps().into_bytes(),
        },
        Err(_) => Reply::NotOwned,
    }
}

const CONSENT_KEYS: [&str; 6] = ["mode", "workspaces", "categories", "source", "granted_at", "label"];

fn candidates_of(
    rec: &mut Rec<'_, '_>,
    replying_to: Option<&str>,
    who: Option<&str>,
) -> crate::artifacts::R<Vec<Py>> {
    let owner = crate::turns::owner(rec)?;
    let (Some(replying_to), Some(who), Some(owner)) = (replying_to, who, owner) else {
        return Ok(Vec::new());
    };
    let found: Vec<(String, Option<i64>)> = if who == "ask-mentis" {
        // AN ASK MENTIS REPLY is handed to the one open request it follows up, where there is
        // exactly one (`posting.follow_up_target`).
        let requests = match crate::agent_post_reply::in_reply_to(rec, replying_to)? {
            Some(replied) => match replied.get("requests") {
                Some(Py::List(requests)) => requests.clone(),
                _ => Vec::new(),
            },
            None => Vec::new(),
        };
        // `follow_up_target` keeps nothing from no requests, whatever the Conversation.
        if requests.is_empty() {
            return Ok(Vec::new());
        }
        let conversation = crate::thread_placement::conversation_of(rec, replying_to)?;
        let Some(conversation) = conversation else {
            return crate::artifacts::fwd("requests of a post in no Conversation");
        };
        match crate::agent_post_intake::follow_up_target(rec, &requests, &conversation, &owner)? {
            Some((target, _)) => {
                let turn = rec.act(Some(&target))?.and_then(|a| a.turn);
                let number = match turn {
                    Some(turn) => crate::agent_post_reply::turn_number(rec, &turn)?,
                    None => return crate::artifacts::fwd("a request on no Turn"),
                };
                vec![(target, number)]
            }
            None => Vec::new(),
        }
    } else {
        crate::agent_post_reply::candidates(rec, replying_to, (&owner, who, false))?
            .into_iter()
            .map(|c| (c.expectation, c.number))
            .collect()
    };
    let mut out = Vec::with_capacity(found.len());
    for (exp, number) in found {
        let operations = crate::turns::authority_in_force(rec, &exp)?;
        let consent = {
            let mut scope = rec.scope();
            mentis_ops::asked::request_consent(&mut scope, &exp)
                .map_err(|_| crate::artifacts::Stop::Forward("a consent Python reads"))?
        };
        let follow = crate::turns::follow_up_for(rec, &exp)?;
        let own = crate::outcomes::own_acts(rec, &exp)?;
        let live = !crate::resumption::live_runs(&own).is_empty();
        out.push(dict([
            ("expectation", Py::str(&exp)),
            ("number", number.map_or(Py::None, Py::int)),
            ("coordinate", Py::Bool(operations.iter().any(|op| op == "coordinate"))),
            ("authority", Py::List(operations.iter().map(Py::str).collect())),
            (
                "consent",
                dict(CONSENT_KEYS.map(|k| (k, consent.get(k).cloned().unwrap_or(Py::None)))),
            ),
            ("follow_up", follow.to_py()),
            ("follow_up_label", Py::str(crate::learning::follow_up_label(follow))),
            ("live", Py::Bool(live)),
        ]));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// batch E (E-1): the page is told the organising set and every governed operation with its
    /// words, so it can grant one without naming operations itself.
    #[test]
    fn the_authority_catalogue_names_the_organising_set_and_each_governed_operation() {
        let body: serde_json::Value = serde_json::from_str(&authority_body()).unwrap();
        let organising: Vec<&str> = body["organising"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|v| v.as_str())
            .collect();
        assert!(organising.contains(&"coordinate") && organising.contains(&"respond"));
        assert!(!organising.contains(&"submit_job"));
        let governed: Vec<&str> = body["governed"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|v| v["operation"].as_str())
            .collect();
        assert_eq!(governed, ["initiate_release", "submit_job"]);
        assert!(body["governed"][0]["allows"].as_str().unwrap().contains("TEST"));
    }

    #[test]
    fn the_brain_is_named_as_brain_of_names_it() {
        assert_eq!(
            brain_of(Some("c-1@abcd")).dumps(),
            r#"{"corpus_id": "c-1", "instance": "abcd"}"#
        );
        assert_eq!(
            brain_of(None).dumps(),
            r#"{"corpus_id": null, "instance": null}"#
        );
    }
}
