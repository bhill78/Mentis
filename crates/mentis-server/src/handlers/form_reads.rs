//! Owner reads paired with durable response, timer and keyed-operation writes.

use mentis_ops::fill::{self, Checker, Stop};
use mentis_ops::pyjson::{self, Py, dict};
use mentis_ops::python::{self, PythonInt};
use mentis_ops::timers::{self, Asked, Zone};
use mentis_ops::window::classify::owner_of;
use mentis_ops::window::reads::{change_cursor, text};
use mentis_ops::{OpError, ReadClass};
use mentis_record::{Flow, Param, ReadScope, Value};

use crate::front::answers::python_repr;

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
pub const TIMER: Route = Route {
    name: "timer",
    door: Door::Api,
    answer: timer,
};
pub const TIMER_ABOUT: Route = Route {
    name: "timer-about",
    door: Door::Api,
    answer: timer,
};

const EXPECTATIONS: &str = "SELECT detail FROM operational WHERE turn=?1 \
    AND +act='expectation-recorded' ORDER BY seq";
pub const STATEMENTS: [&str; 2] = [EXPECTATIONS, crate::agent_post::PRIOR_KEY];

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
    match fill::state(scope.as_mut(), checker(context, &bundle, &bundle_path), sid) {
        Ok(mut state) => {
            state.set("cursor", change_cursor(scope.position()));
            answer(&state)
        }
        Err(stop) => stopped(stop, sid),
    }
}

pub(super) fn response_accounting(context: &Context, ask: &Ask) -> Reply {
    let Some(sid) = ask
        .path
        .strip_prefix("/fluid/api/response-sets/")
        .and_then(|rest| rest.strip_suffix("/accounting"))
    else {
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
    match fill::accounting(
        scope.as_mut(),
        checker(context, &bundle, &bundle_path),
        sid,
    ) {
        Ok(mut accounting) => {
            accounting.set("cursor", change_cursor(scope.position()));
            answer(&accounting)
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
    let mut unreadable = false;
    let read = scope.query(
        crate::agent_post::PRIOR_KEY,
        &[Param::Text(author), Param::Text(op)],
        &mut |row| {
            let at = match row.value(1)? {
                Value::Real(value) => Py::Float(value),
                Value::Integer(value) => Py::Float(value as f64),
                _ => {
                    unreadable = true;
                    return Ok(Flow::Stop);
                }
            };
            got = text(row, 2)?
                .and_then(|raw| pyjson::loads(&raw))
                .map(|detail| (at, detail));
            unreadable = got.is_none();
            Ok(Flow::Stop)
        },
    );
    if let Err(error) = read {
        return failed(error.into());
    }
    if unreadable {
        return Reply::NotOwned;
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
            detail.get("result").cloned().unwrap_or_else(|| dict([])),
        );
        out.set("at", at);
    }
    answer(&out)
}

fn number(query: &Query, key: &str, default: i64) -> Result<i64, Reply> {
    let Some(raw) = query.first(key) else {
        return Ok(default);
    };
    match python::int(raw) {
        PythonInt::Value(value) => i64::try_from(value).map_err(|_| Reply::NotOwned),
        PythonInt::NotInt => Err(bad_request(&format!(
            "{key} is a whole number, not {}",
            python_repr(raw)
        ))),
        PythonInt::Unsure => Err(Reply::NotOwned),
    }
}

fn timer_stopped(stop: Stop, mut extra: impl FnMut(&mut Py)) -> Reply {
    match stop {
        Stop::Refused(mut refusal) => {
            extra(&mut refusal);
            refusal.set("refused", Py::Bool(true));
            answer(&refusal)
        }
        Stop::Unowned(_) => Reply::NotOwned,
        Stop::Op(error) => failed(error),
    }
}

fn timer(context: &Context, ask: &Ask) -> Reply {
    let Some(query) = Query::parse(&ask.query) else {
        return Reply::NotOwned;
    };
    let Some(rest) = ask.path.strip_prefix("/api/timers/") else {
        return Reply::NotOwned;
    };
    let parts: Vec<&str> = rest.split('/').collect();
    if parts.len() != 2 || parts.iter().any(|part| part.is_empty()) {
        return Reply::NotOwned;
    }
    let part = match number(&query, "part", 0) {
        Ok(part) => Py::int(part),
        Err(reply) => return reply,
    };
    let utc_offset = match number(&query, "utc_offset", 0) {
        Ok(offset) => Py::int(offset),
        Err(reply) => return reply,
    };
    let zone = Zone {
        tz: query.first("tz").map_or(Py::None, Py::str),
        midnight: query.first("midnight").map_or(Py::None, Py::str),
        utc_offset,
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
    let owner = match owner_of(scope.as_mut()) {
        Ok(owner) => owner,
        Err(error) => return failed(error.into()),
    };
    let holder = query
        .first("holder")
        .map(str::to_owned)
        .or_else(|| owner.clone());
    let Some(holder) = holder else {
        let what = if parts[0] == "about" {
            "time to add up"
        } else {
            "timer to read"
        };
        return bad_request(&format!(
            "this record names no owner: name whose {what}, ?holder=<participant>"
        ));
    };
    let check = checker(context, &bundle, &bundle_path);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0.0, |duration| duration.as_secs_f64());
    if parts[0] == "about" {
        return match timers::time_spent(scope.as_mut(), check, parts[1], &holder, now, &zone) {
            Ok(mut spent) => {
                spent.set("you", Py::opt_str(owner.as_deref()));
                answer(&spent)
            }
            Err(stop) => timer_stopped(stop, |_| {}),
        };
    }
    match timers::timer_state(
        scope.as_mut(),
        check,
        &Asked {
            post: parts[0],
            block: parts[1],
            holder: &holder,
            part: &part,
        },
        now,
        &zone,
    ) {
        Ok(mut state) => {
            state.set("you", Py::opt_str(owner.as_deref()));
            answer(&state)
        }
        Err(stop) => timer_stopped(stop, |_| {}),
    }
}
