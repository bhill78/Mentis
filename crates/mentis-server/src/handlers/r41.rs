//! R4.1's remaining durable Fluid reads.  Query parsing lives here; the record work is shared
//! through `mentis-ops` and every cursor is minted from that operation's own read position.

use std::time::Instant;

use mentis_ops::annotations::{Anchors, AnchorsArgs};
use mentis_ops::changes::{Changes, ChangesArgs};
use mentis_ops::needs_you::{NeedsYou, NeedsYouArgs, NeedsYouMode};
use mentis_ops::pyjson::{Py, dict};
use mentis_ops::response_sets::{ResponseRead, ResponseSets};
use mentis_ops::window::collections::PyRow;
use mentis_ops::window::reads::change_cursor;
use mentis_ops::{OpError, ReadAnswer, ReadClass, ReadRequest};
use mentis_record::READ_SCOPE_LIMIT;

use crate::pressure;

use crate::front::snapshot::LiveRead;
use crate::live::Liveness;

use super::query::{Query, bad_request, from_error, limit};
use super::window::ids_named;
use super::{Ask, Context, Door, Reply, Route};

pub const HOME_NEEDS_YOU: Route = Route {
    name: "home-needs-you",
    door: Door::FluidGet,
    answer: home_needs_you,
};
pub const NEEDS_YOU_ITEMS: Route = Route {
    name: "needs-you-items",
    door: Door::FluidGet,
    answer: needs_you_items,
};
pub const NEEDS_YOU_BRAIN: Route = Route {
    name: "needs-you-brain",
    door: Door::FluidGet,
    answer: needs_you_brain,
};
pub const NEEDS_YOU: Route = Route {
    name: "needs-you",
    door: Door::FluidGet,
    answer: needs_you,
};

/// Which Brain this page is bound to, from the exact key native writes compare with
/// `X-Mentis-Brain`. Python's `brain_of` returns the two components separately.
fn needs_you_brain(context: &Context, ask: &Ask) -> Reply {
    if ask.path != "/fluid/api/needs-you/brain" {
        return Reply::NotOwned;
    }
    let brain = match &context.brain_key {
        Ok(Some(key)) => {
            let Some((corpus, instance)) = key.rsplit_once('@') else {
                return Reply::Unavailable;
            };
            dict([
                ("corpus_id", Py::str(corpus)),
                ("instance", Py::str(instance)),
            ])
        }
        Ok(None) => dict([("corpus_id", Py::None), ("instance", Py::None)]),
        Err(_) => return Reply::Unavailable,
    };
    Reply::Answer {
        status: 200,
        content_type: "application/json",
        body: dict([("brain", brain)]).dumps().into_bytes(),
    }
}
pub const POST_ANCHORS: Route = Route {
    name: "post-anchors",
    door: Door::FluidGet,
    answer: post_anchors,
};
pub const ANCHORS: Route = Route {
    name: "anchors",
    door: Door::FluidGet,
    answer: anchors,
};
pub const CHANGES: Route = Route {
    name: "changes",
    door: Door::FluidGet,
    answer: changes,
};
pub const RESPONSE_HISTORY: Route = Route {
    name: "response-set-history",
    door: Door::FluidGet,
    answer: response_history,
};
pub const RESPONSE_ACCOUNTING: Route = Route {
    name: "response-set-accounting",
    door: Door::FluidGet,
    answer: response_accounting,
};

pub(super) fn request<A>(args: A, limit: Option<u32>) -> ReadRequest<A> {
    ReadRequest {
        args,
        cursor: None,
        limit,
        deadline: Instant::now() + READ_SCOPE_LIMIT,
    }
}

/// `op` on the foreground pool, patiently (`crate::pressure`): a full pool or a read that ran out
/// of its scope's time is tried again, each attempt with its own [`READ_SCOPE_LIMIT`] and the scope
/// limit never raised, within the asking lane's patience. Every other answer is the first attempt's.
pub(super) fn read<O>(
    context: &Context,
    op: &O,
    args: &O::Args,
    limit: Option<u32>,
) -> Result<ReadAnswer<O::Row>, OpError>
where
    O: mentis_ops::ReadOp,
    O::Args: Clone,
{
    read_fresh(context, op, || args.clone(), limit)
}

/// [`read`] with freshly built arguments too, for operations whose prepared assets are cloneable
/// but whose argument wrapper deliberately is not. The operation still gets one whole new scope
/// and deadline per attempt.
pub(super) fn read_fresh<O>(
    context: &Context,
    op: &O,
    mut args: impl FnMut() -> O::Args,
    limit: Option<u32>,
) -> Result<ReadAnswer<O::Row>, OpError>
where
    O: mentis_ops::ReadOp,
{
    pressure::patiently(pressure::patience(), || {
        mentis_ops::run(
            op,
            &*context.record,
            ReadClass::Foreground,
            &request(args(), limit),
        )
    })
}

/// What a read couldn't answer. The route's own refusal is answered; **a read still busy or out
/// of time after [`read`]'s patience is answered busy, never forwarded** (owner, 2026-11-29); a
/// record Rust can't read is Python's (availability); every other case is Python's too
/// (compatibility).
pub(super) fn failed(error: OpError) -> Reply {
    match error {
        OpError::BadRequest { .. } => from_error(error),
        error if pressure::under_pressure(&error) => Reply::Busy,
        OpError::Record(_) => Reply::Unavailable,
        _ => Reply::NotOwned,
    }
}

/// `live: {state, age_ms}` on an answer whose live half came from a snapshot that wasn't fresh, or
/// couldn't speak for the read, as a pulse says it. A fresh, coherent answer is Python's shape.
pub(super) fn marked(value: &mut Py, live: Option<&LiveRead>) {
    if let Some(mark) = live.and_then(LiveRead::mark) {
        let state = match mark.state {
            Liveness::Fresh => "fresh",
            Liveness::Stale => "stale",
            Liveness::Unavailable => "unavailable",
        };
        value.set(
            "live",
            dict([
                ("state", Py::str(state)),
                ("age_ms", mark.age_ms.map_or(Py::None, Py::int)),
            ]),
        );
    }
}

/// One read's answer, with the cursor that read's own position gives it where the route says one,
/// and marked with what its live half was read from, where it has one.
pub(super) fn reply_live(
    done: Result<ReadAnswer<PyRow>, OpError>,
    cursor: bool,
    live: Option<&LiveRead>,
) -> Reply {
    match done {
        Ok(mut read) => {
            let PyRow(mut value) = read.rows.pop().expect("one R4.1 answer");
            if cursor {
                value.set("cursor", change_cursor(read.as_of));
            }
            marked(&mut value, live);
            Reply::Answer {
                status: 200,
                content_type: "application/json",
                body: value.dumps().into_bytes(),
            }
        }
        Err(error) => failed(error),
    }
}

pub(super) fn run<A, O>(
    context: &Context,
    op: &O,
    args: A,
    limit: Option<u32>,
    cursor: bool,
) -> Reply
where
    A: Clone,
    O: mentis_ops::ReadOp<Args = A, Row = PyRow>,
{
    run_live(context, op, args, limit, cursor, None)
}

/// [`run`] for a read with a live half, from `live`, its answer marked as [`marked`] says.
pub(super) fn run_live<A, O>(
    context: &Context,
    op: &O,
    args: A,
    limit: Option<u32>,
    cursor: bool,
    live: Option<&LiveRead>,
) -> Reply
where
    A: Clone,
    O: mentis_ops::ReadOp<Args = A, Row = PyRow>,
{
    reply_live(read(context, op, &args, limit), cursor, live)
}

fn home_needs_you(context: &Context, ask: &Ask) -> Reply {
    let Some(q) = Query::parse(&ask.query) else {
        return Reply::NotOwned;
    };
    let lim = match limit(q.first("limit"), 30, 200) {
        Ok(v) => v,
        Err(r) => return r,
    };
    let mode = NeedsYouMode::Page {
        before: q.first("before").map(str::to_owned),
    };
    run(context, &NeedsYou, args(context, mode), Some(lim), true)
}

/// A Needs You read's arguments, with the held run state a question's `live_execution` shows.
fn args(context: &Context, mode: NeedsYouMode) -> NeedsYouArgs {
    NeedsYouArgs {
        mode,
        views: context.needs_you.clone(),
        overlay: context.snapshots.for_read().overlay,
    }
}

fn needs_you_items(context: &Context, ask: &Ask) -> Reply {
    if Query::parse(&ask.query).is_none() {
        return Reply::NotOwned;
    }
    let live = context.snapshots.for_read();
    let asked = NeedsYouArgs {
        mode: NeedsYouMode::Items,
        views: context.needs_you.clone(),
        overlay: live.overlay.clone(),
    };
    run_live(context, &NeedsYou, asked, None, true, Some(&live))
}

fn needs_you(context: &Context, ask: &Ask) -> Reply {
    let Some(q) = Query::parse(&ask.query) else {
        return Reply::NotOwned;
    };
    if q.first("ids").is_some() {
        let ids = match ids_named(q.first("ids"), "ids") {
            Ok(v) => v,
            Err(r) => return r,
        };
        let mode = NeedsYouMode::Asks { ids };
        return run(context, &NeedsYou, args(context, mode), None, false);
    }
    let Some(post) = q.first("post") else {
        return bad_request("name the post: ?post=<id>, or ?ids=");
    };
    let mode = NeedsYouMode::On {
        post: post.to_owned(),
    };
    run(context, &NeedsYou, args(context, mode), None, true)
}

fn post_segment<'a>(ask: &'a Ask, suffix: &str) -> Option<&'a str> {
    ask.path
        .strip_prefix("/fluid/api/posts/")?
        .strip_suffix(suffix)
}

fn post_anchors(context: &Context, ask: &Ask) -> Reply {
    let Some(post) = post_segment(ask, "/anchors") else {
        return Reply::NotOwned;
    };
    match read(
        context,
        &Anchors,
        &AnchorsArgs {
            posts: vec![post.to_owned()],
        },
        None,
    ) {
        Ok(mut read) => {
            let PyRow(value) = read.rows.pop().expect("one anchors read");
            if value
                .get("missing")
                .and_then(mentis_ops::pyjson::Py::as_list)
                .is_some_and(|v| !v.is_empty())
            {
                return Reply::NotOwned;
            }
            let anchors = value
                .get("posts")
                .and_then(|v| v.get(post))
                .cloned()
                .unwrap_or_else(|| mentis_ops::pyjson::Py::List(vec![]));
            let out = mentis_ops::pyjson::dict([
                ("post", mentis_ops::pyjson::Py::str(post)),
                ("anchors", anchors),
                ("cursor", change_cursor(read.as_of)),
            ]);
            Reply::Answer {
                status: 200,
                content_type: "application/json",
                body: out.dumps().into_bytes(),
            }
        }
        Err(error) => failed(error),
    }
}

fn anchors(context: &Context, ask: &Ask) -> Reply {
    let Some(q) = Query::parse(&ask.query) else {
        return Reply::NotOwned;
    };
    let posts = match ids_named(q.first("posts"), "posts") {
        Ok(v) => v,
        Err(r) => return r,
    };
    run(context, &Anchors, AnchorsArgs { posts }, None, true)
}

fn changes(context: &Context, ask: &Ask) -> Reply {
    let Some(q) = Query::parse(&ask.query) else {
        return Reply::NotOwned;
    };
    run(
        context,
        &Changes,
        ChangesArgs {
            since: q.first("since").map(str::to_owned),
            threads: q.first("threads") == Some("1"),
        },
        None,
        false,
    )
}

fn sid<'a>(ask: &'a Ask, tail: &str) -> Option<&'a str> {
    ask.path
        .strip_prefix("/fluid/api/response-sets/")?
        .strip_suffix(tail)
}

fn response_history(context: &Context, ask: &Ask) -> Reply {
    let Some(set) = sid(ask, "/history") else {
        return Reply::NotOwned;
    };
    let Some(q) = Query::parse(&ask.query) else {
        return Reply::NotOwned;
    };
    let mode = if q.first("words") == Some("1") {
        ResponseRead::WordsHistory {
            set: set.to_owned(),
            by: q.first("by").map(str::to_owned),
        }
    } else if let Some(field) = q.first("field") {
        ResponseRead::FieldHistory {
            set: set.to_owned(),
            field: field.to_owned(),
        }
    } else {
        return bad_request("name the field: ?field=<id>, or ?words=1 for the own words");
    };
    run(context, &ResponseSets, mode, None, true)
}

fn response_accounting(context: &Context, ask: &Ask) -> Reply {
    let Some(set) = sid(ask, "/accounting") else {
        return Reply::NotOwned;
    };
    run(
        context,
        &ResponseSets,
        ResponseRead::Accounting {
            set: set.to_owned(),
        },
        None,
        true,
    )
}

#[cfg(test)]
mod tests {
    use mentis_record::RecordError;

    use super::*;

    #[test]
    fn a_read_that_fails_is_answered_busy_or_its_refusal_and_only_a_case_or_the_record_forwards() {
        match failed(OpError::BadRequest { why: "no".into() }) {
            Reply::Answer { status: 400, .. } => {}
            other => panic!("{other:?}"),
        }
        for pressed in [
            OpError::Record(RecordError::ScopeExpired),
            OpError::Busy { why: "busy".into() },
        ] {
            assert_eq!(failed(pressed), Reply::Busy);
        }
        assert_eq!(
            failed(OpError::Record(RecordError::Sqlite {
                detail: "disk I/O error".into()
            })),
            Reply::Unavailable
        );
        for error in [
            OpError::NotFound { what: "x".into() },
            OpError::NotOwned { why: "x".into() },
        ] {
            assert_eq!(failed(error), Reply::NotOwned);
        }
    }
}
