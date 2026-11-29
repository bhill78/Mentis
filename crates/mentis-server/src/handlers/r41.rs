//! R4.1's remaining durable Fluid reads.  Query parsing lives here; the record work is shared
//! through `mentis-ops` and every cursor is minted from that operation's own read position.

use std::time::{Duration, Instant};

use mentis_ops::annotations::{Anchors, AnchorsArgs};
use mentis_ops::changes::{Changes, ChangesArgs};
use mentis_ops::needs_you::{NeedsYou, NeedsYouArgs, NeedsYouMode};
use mentis_ops::pyjson::{Py, dict};
use mentis_ops::response_sets::{ResponseRead, ResponseSets};
use mentis_ops::window::collections::PyRow;
use mentis_ops::window::reads::change_cursor;
use mentis_ops::{OpError, ReadAnswer, ReadClass, ReadRequest};
use mentis_record::{READ_SCOPE_LIMIT, RecordError};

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
pub const NEEDS_YOU: Route = Route {
    name: "needs-you",
    door: Door::FluidGet,
    answer: needs_you,
};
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

/// How long a Rust-owned read waits on Rust's own record before it gives up (M0). Under load the
/// foreground pool is full for moments at a time; waiting for a place there is far cheaper than
/// sending the read to a Python that is slow for the same reason.
pub const READ_PATIENCE: Duration = Duration::from_secs(8);
/// An attempt that fails faster than this met a full pool rather than ran out of time.
const FAILED_FAST: Duration = Duration::from_millis(50);
/// A read that ran out of its scope's time is tried once more, on a fresh scope.
const RETRIES_OUT_OF_TIME: u32 = 1;

/// `op` on the foreground pool, patiently (M0): a full pool or a read that ran out of its scope's
/// time is tried again, each attempt with its own [`READ_SCOPE_LIMIT`] and the scope limit never
/// raised, until [`READ_PATIENCE`] is spent. A full pool is waited out; running out of time is
/// tried [`RETRIES_OUT_OF_TIME`] more times. Every other answer is the first attempt's.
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
    patiently(READ_PATIENCE, || {
        mentis_ops::run(
            op,
            &*context.record,
            ReadClass::Foreground,
            &request(args.clone(), limit),
        )
    })
}

fn gave_up(error: &OpError) -> bool {
    matches!(
        error,
        OpError::Busy { .. } | OpError::Record(RecordError::ScopeExpired)
    )
}

pub(super) fn patiently<T>(
    patience: Duration,
    mut attempt: impl FnMut() -> Result<T, OpError>,
) -> Result<T, OpError> {
    let began = Instant::now();
    let mut pause = Duration::from_millis(5);
    let mut out_of_time = 0;
    loop {
        let tried = Instant::now();
        let error = match attempt() {
            Err(error) if gave_up(&error) => error,
            done => return done,
        };
        if tried.elapsed() >= FAILED_FAST {
            out_of_time += 1;
            if out_of_time > RETRIES_OUT_OF_TIME {
                return Err(error);
            }
        }
        if began.elapsed() + pause >= patience {
            return Err(error);
        }
        std::thread::sleep(pause);
        pause = (pause * 2).min(Duration::from_millis(200));
    }
}

/// What a read couldn't answer is Python's, but for the route's own refusal. A read that is still
/// out of time or busy after [`read`]'s patience forwards rather than say so.
pub(super) fn failed(error: OpError) -> Reply {
    match error {
        OpError::BadRequest { .. } => from_error(error),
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
                ("age_ms", mark.age_ms.map_or(Py::None, |ms| Py::int(ms))),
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
    run(
        context,
        &NeedsYou,
        NeedsYouArgs {
            mode,
            views: context.needs_you.clone(),
        },
        Some(lim),
        true,
    )
}

fn needs_you_items(context: &Context, ask: &Ask) -> Reply {
    if Query::parse(&ask.query).is_none() {
        return Reply::NotOwned;
    }
    run(
        context,
        &NeedsYou,
        NeedsYouArgs {
            mode: NeedsYouMode::Items,
            views: context.needs_you.clone(),
        },
        None,
        true,
    )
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
        return run(
            context,
            &NeedsYou,
            NeedsYouArgs {
                mode: NeedsYouMode::Asks { ids },
                views: context.needs_you.clone(),
            },
            None,
            false,
        );
    }
    let Some(post) = q.first("post") else {
        return bad_request("name the post: ?post=<id>, or ?ids=");
    };
    run(
        context,
        &NeedsYou,
        NeedsYouArgs {
            mode: NeedsYouMode::On {
                post: post.to_owned(),
            },
            views: context.needs_you.clone(),
        },
        None,
        true,
    )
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
    fn only_the_route_s_own_refusal_is_answered_when_a_read_fails() {
        match failed(OpError::BadRequest { why: "no".into() }) {
            Reply::Answer { status: 400, .. } => {}
            other => panic!("{other:?}"),
        }
        for error in [
            OpError::Record(RecordError::ScopeExpired),
            OpError::Busy { why: "busy".into() },
            OpError::NotFound { what: "x".into() },
            OpError::NotOwned { why: "x".into() },
        ] {
            assert_eq!(failed(error), Reply::NotOwned);
        }
    }

    fn pool_full() -> OpError {
        OpError::Busy {
            why: "the foreground readers are all in use".into(),
        }
    }

    #[test]
    fn a_full_pool_is_waited_out_rather_than_forwarded() {
        let mut tries = 0;
        let got = patiently(READ_PATIENCE, || {
            tries += 1;
            if tries < 6 {
                Err(pool_full())
            } else {
                Ok(tries)
            }
        });
        assert_eq!(got, Ok(6));
    }

    #[test]
    fn a_full_pool_is_given_up_once_the_patience_is_spent() {
        let began = Instant::now();
        let got: Result<(), _> = patiently(Duration::from_millis(300), || Err(pool_full()));
        assert_eq!(got, Err(pool_full()));
        let took = began.elapsed();
        assert!(took < Duration::from_millis(600), "{took:?}");
    }

    #[test]
    fn a_read_out_of_time_is_tried_once_more_and_no_more() {
        let mut tries = 0;
        let got: Result<(), _> = patiently(READ_PATIENCE, || {
            tries += 1;
            std::thread::sleep(FAILED_FAST);
            Err(OpError::Record(RecordError::ScopeExpired))
        });
        assert_eq!(got, Err(OpError::Record(RecordError::ScopeExpired)));
        assert_eq!(tries, 1 + RETRIES_OUT_OF_TIME);
        let mut tries = 0;
        let got = patiently(READ_PATIENCE, || {
            tries += 1;
            std::thread::sleep(FAILED_FAST);
            if tries == 1 {
                Err(OpError::Busy {
                    why: "turns-view ran past its deadline".into(),
                })
            } else {
                Ok(tries)
            }
        });
        assert_eq!(got, Ok(2));
    }

    #[test]
    fn every_other_answer_is_the_first_attempt_s() {
        let mut tries = 0;
        let got: Result<(), _> = patiently(READ_PATIENCE, || {
            tries += 1;
            Err(OpError::NotFound { what: "x".into() })
        });
        assert!(matches!(got, Err(OpError::NotFound { .. })));
        assert_eq!(tries, 1);
    }
}
