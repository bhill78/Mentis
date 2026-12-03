//! Owner reads paired with durable response, timer and keyed-operation writes.

use mentis_ops::fill::{self, Checker, Stop};
use mentis_ops::pyjson::{self, Py, dict};
use mentis_ops::window::classify::owner_of;
use mentis_ops::window::reads::{change_cursor, text};
use mentis_ops::{OpError, ReadClass};
use mentis_record::{Flow, Param, ReadScope, Value};

use super::query::{Query, bad_request};
use super::r41::failed;
use super::{Ask, Context, Door, Reply, Route};

pub const RESPONSE_SETS: Route = Route {
    name: "response-sets",
    door: Door::FluidGet,
    answer: response_sets,
};
pub const RESPONSE_SET: Route = Route {
    name: "response-set",
    door: Door::FluidGet,
    answer: response_set,
};
pub const OPERATIONS: Route = Route {
    name: "operations",
    door: Door::Api,
    answer: operations,
};

const EXPECTATIONS: &str = "SELECT detail FROM operational WHERE turn=?1 \
    AND +act='expectation-recorded' ORDER BY seq";

fn answer(value: &Py) -> Reply {
    Reply::Answer {
        status: 200,
        content_type: "application/json",
        body: value.dumps().into_bytes(),
    }
}

fn unresolved(address: &str, why: &str) -> Reply {
    let body = dict([
        ("error", Py::str(why)),
        ("kind", Py::str("Unresolved")),
        ("address", Py::str(address)),
        ("resolves", Py::Bool(false)),
        ("why", Py::str(why)),
    ]);
    Reply::Answer {
        status: 404,
        content_type: "application/json",
        body: body.dumps().into_bytes(),
    }
}

fn stopped(stop: Stop, address: &str) -> Reply {
    match stop {
        Stop::Refused(refusal) => unresolved(
            address,
            refusal
                .get("error")
                .and_then(Py::as_str)
                .unwrap_or("the record holds no such response set"),
        ),
        Stop::Unowned(_) => Reply::NotOwned,
        Stop::Op(error) => failed(error),
    }
}

fn checker<'a>(
    context: &'a Context,
    bundle: &'a mentis_extract::Bundle,
    path: &'a str,
) -> Checker<'a> {
    Checker {
        engines: context.window.engines(),
        bundle,
        path,
    }
}

fn response_set(context: &Context, ask: &Ask) -> Reply {
    let Some(sid) = ask.path.strip_prefix("/fluid/api/response-sets/") else {
        return Reply::NotOwned;
    };
    if sid.is_empty() || sid.contains('/') {
        return Reply::NotOwned;
    }
    let bundle = match context.window.bundle() {
        Ok(bundle) => bundle,
        Err(error) => return failed(error),
    };
    let bundle_path = context.window.bundle_text();
    let mut scope = match context.record.read_scope(ReadClass::Foreground) {
        Ok(scope) => scope,
        Err(error) => return failed(error.into()),
    };
    match fill::state(
        scope.as_mut(),
        checker(context, &bundle, &bundle_path),
        sid,
    ) {
        Ok(mut state) => {
            state.set("cursor", change_cursor(scope.position()));
            answer(&state)
        }
        Err(stop) => stopped(stop, sid),
    }
}

fn awaited(scope: &mut dyn ReadScope, post: &str) -> Result<Vec<String>, OpError> {
    let mut sets = Vec::new();
    scope.query(EXPECTATIONS, &[Param::Text(post)], &mut |row| {
        let Some(detail) = text(row, 0)?.and_then(|raw| pyjson::loads(&raw)) else {
            return Err(mentis_record::RecordError::Sqlite {
                detail: "an expectation detail is not readable JSON".into(),
            });
        };
        if detail.get("expects").and_then(Py::as_str) == Some("input") {
            if let Some(set) = detail.get("response_set").and_then(Py::as_str) {
                sets.push(set.to_owned());
            }
        }
        Ok(Flow::Continue)
    })?;
    Ok(sets)
}

fn response_sets(context: &Context, ask: &Ask) -> Reply {
    let Some(query) = Query::parse(&ask.query) else {
        return Reply::NotOwned;
    };
    let Some(post) = query.first("post") else {
        return bad_request("name the post: ?post=<id>");
    };
    let bundle = match context.window.bundle() {
        Ok(bundle) => bundle,
        Err(error) => return failed(error),
    };
    let bundle_path = context.window.bundle_text();
    let mut scope = match context.record.read_scope(ReadClass::Foreground) {
        Ok(scope) => scope,
        Err(error) => return failed(error.into()),
    };
    let root = match fill::post_root(scope.as_mut(), post) {
        Ok(root) => root,
        Err(stop) => return stopped(stop, post),
    };
    let sets = match fill::sets_on(scope.as_mut(), &root) {
        Ok(sets) => sets,
        Err(stop) => return stopped(stop, post),
    };
    let owner = match owner_of(scope.as_mut()) {
        Ok(owner) => owner,
        Err(error) => return failed(error.into()),
    };
    let entry = match fill::entry(scope.as_mut(), &root) {
        Ok(Some(entry)) => entry,
        Ok(None) => return unresolved(post, "the record holds no such post"),
        Err(stop) => return stopped(stop, post),
    };
    let names = match fill::Names::of(scope.as_mut(), [entry.by.as_deref()]) {
        Ok(names) => names,
        Err(stop) => return stopped(stop, post),
    };
    let waiting = match awaited(scope.as_mut(), &root) {
        Ok(waiting) => waiting,
        Err(error) => return failed(error),
    };
    let mut states = Vec::new();
    for set in sets {
        match fill::state(
            scope.as_mut(),
            checker(context, &bundle, &bundle_path),
            &set.id,
        ) {
            Ok(mut state) => {
                state.set("awaited", Py::Bool(waiting.contains(&set.id)));
                states.push(state);
            }
            Err(stop) => return stopped(stop, post),
        }
    }
    let mut out = dict([
        ("post", Py::str(&root)),
        ("you", Py::opt_str(owner.as_deref())),
        ("author", Py::opt_str(entry.by.as_deref())),
        ("author_alias", names.alias(entry.by.as_deref())),
        ("sets", Py::List(states)),
    ]);
    out.set("cursor", change_cursor(scope.position()));
    answer(&out)
}

fn operations(context: &Context, ask: &Ask) -> Reply {
    let Some(query) = Query::parse(&ask.query) else {
        return Reply::NotOwned;
    };
    let (Some(op), Some(author)) = (query.first("op"), query.first("author")) else {
        return answer(&dict([(
            "error",
            Py::str("name the operation key and its author: ?op=&author="),
        )]));
    };
    let mut scope = match context.record.read_scope(ReadClass::Foreground) {
        Ok(scope) => scope,
        Err(error) => return failed(error.into()),
    };
    let mut got = None;
    let read = scope.query(
        crate::agent_post::PRIOR_KEY,
        &[Param::Text(author), Param::Text(op)],
        &mut |row| {
            let at = match row.value(1)? {
                Value::Real(value) => Py::Float(value),
                Value::Integer(value) => Py::Float(value as f64),
                _ => Py::None,
            };
            got = text(row, 2)?
                .and_then(|raw| pyjson::loads(&raw))
                .map(|detail| (at, detail));
            Ok(Flow::Stop)
        },
    );
    if let Err(error) = read {
        return failed(error.into());
    }
    let voided = got
        .as_ref()
        .and_then(|(_, detail)| detail.get("digest"))
        .and_then(Py::as_str)
        == Some("voided-by-its-author");
    let mut out = dict([
        ("op", Py::str(op)),
        ("author", Py::str(author)),
        ("recorded", Py::Bool(got.is_some() && !voided)),
        ("voided", Py::Bool(voided)),
    ]);
    if let Some((at, detail)) = got.filter(|_| !voided) {
        out.set(
            "result",
            detail
                .get("result")
                .cloned()
                .unwrap_or_else(|| dict([])),
        );
        out.set("at", at);
    }
    answer(&out)
}
