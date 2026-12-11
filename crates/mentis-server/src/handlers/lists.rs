//! R4.1 durable Fluid list adapters.

use mentis_ops::lists::{
    ConversationMode, Conversations as ConversationsOp, ConversationsArgs, ListState,
};
use mentis_ops::lists::{
    Latest as LatestOp, LatestArgs, Participants as ParticipantsOp, ParticipantsArgs,
    Selection as SelectionOp, SelectionArgs, Stream as StreamOp, StreamArgs,
};
use mentis_ops::window::collections::PyRow;

use super::query::{Query, limit, offset};
use super::r41::{read, reply_live, run, run_live};
use super::window::ids_named;
use super::{Ask, Context, Door, Reply, Route};

pub const STREAM: Route = Route {
    name: "stream-collection",
    door: Door::FluidGet,
    answer: stream,
};
pub const SELECTION: Route = Route {
    name: "selection-collection",
    door: Door::FluidGet,
    answer: selection,
};
pub const PARTICIPANTS: Route = Route {
    name: "fluid-participants",
    door: Door::FluidGet,
    answer: participants,
};
pub const LATEST: Route = Route {
    name: "latest",
    door: Door::FluidGet,
    answer: latest,
};
pub const FLUID_CONVERSATIONS: Route = Route {
    name: "fluid-conversations",
    door: Door::FluidGet,
    answer: fluid_conversations,
};
pub const API_CONVERSATIONS: Route = Route {
    name: "api-conversations",
    door: Door::Api,
    answer: api_conversations,
};
pub const API_PARTICIPANTS: Route = Route {
    name: "api-participants",
    door: Door::Api,
    answer: api_participants,
};

fn stream(context: &Context, ask: &Ask) -> Reply {
    let Some(q) = Query::parse(&ask.query) else {
        return Reply::NotOwned;
    };
    let limit = match limit(q.first("limit"), 50, 200) {
        Ok(v) => v,
        Err(r) => return r,
    };
    let args = StreamArgs {
        before: q.first("before").map(str::to_owned),
        after: q.first("after").map(str::to_owned),
        start: q.first("from").map(str::to_owned),
    };
    run(context, &StreamOp, args, Some(limit), true)
}

fn selection(context: &Context, ask: &Ask) -> Reply {
    let Some(q) = Query::parse(&ask.query) else {
        return Reply::NotOwned;
    };
    let ids = match ids_named(q.first("ids"), "ids") {
        Ok(v) => v,
        Err(r) => return r,
    };
    run(context, &SelectionOp, SelectionArgs { ids }, None, true)
}

fn participants(context: &Context, ask: &Ask) -> Reply {
    let Some(q) = Query::parse(&ask.query) else {
        return Reply::NotOwned;
    };
    let limit = match limit(q.first("limit"), 100, 500) {
        Ok(v) => v,
        Err(r) => return r,
    };
    let offset = match offset(q.first("offset")) {
        Ok(v) => v,
        Err(r) => return r,
    };
    let args = ParticipantsArgs {
        q: q.first("q").map(str::to_owned),
        runtimes: q.first("runtimes") == Some("1"),
        api: false,
        offset,
    };
    let op = ParticipantsOp { window: None };
    run(context, &op, args, Some(limit), false)
}

fn latest(context: &Context, ask: &Ask) -> Reply {
    let Some(q) = Query::parse(&ask.query) else {
        return Reply::NotOwned;
    };
    let limit = match limit(q.first("limit"), 10, 50) {
        Ok(v) => v,
        Err(r) => return r,
    };
    let args = LatestArgs {
        conversation: q.first("conversation").map(str::to_owned),
        agent_work: matches!(q.first("agent_work"), Some("1" | "true" | "yes")),
    };
    run(context, &LatestOp, args, Some(limit), true)
}

fn conversations(context: &Context, mode: ConversationMode, limit: Option<u32>) -> Reply {
    let live = context.snapshots.for_read();
    let activity = matches!(&mode, ConversationMode::Activity { .. });
    let args = ConversationsArgs {
        mode,
        overlay: live.overlay.clone(),
        runs: context.runs.clone(),
        needs_you: context.needs_you.clone(),
    };
    if !activity {
        return run_live(context, &ConversationsOp, args, limit, false, Some(&live));
    }
    let done = read(context, &ConversationsOp, &args, limit);
    reply_live(
        done.map(|mut read| {
            for PyRow(value) in &mut read.rows {
                value.set("key", mentis_ops::pyjson::Py::str("conversations"));
            }
            read
        }),
        true,
        Some(&live),
    )
}

fn api_conversations(context: &Context, _ask: &Ask) -> Reply {
    conversations(context, ConversationMode::Api, None)
}

fn fluid_conversations(context: &Context, ask: &Ask) -> Reply {
    let Some(q) = Query::parse(&ask.query) else {
        return Reply::NotOwned;
    };
    // Tombstones of permanently deleted Conversations (`fluid.route`), asked before anything
    // else, with or without `activity=` or `ids=`.
    if q.first("state") == Some("deleted") {
        let live = context.snapshots.for_read();
        let args = ConversationsArgs {
            mode: ConversationMode::Tombstones,
            overlay: live.overlay.clone(),
            runs: context.runs.clone(),
            needs_you: context.needs_you.clone(),
        };
        return run_live(context, &ConversationsOp, args, None, true, Some(&live));
    }
    if q.first("ids").is_some() {
        let ids = match ids_named(q.first("ids"), "ids") {
            Ok(v) => v,
            Err(r) => return r,
        };
        return conversations(context, ConversationMode::Ids(ids), None);
    }
    if q.first("activity").is_some() {
        let limit = match limit(q.first("limit"), 100, 500) {
            Ok(v) => v,
            Err(r) => return r,
        };
        // `state=one("state") or None`: none or blank lists every Conversation.
        let state = match q.first("state").filter(|s| !s.is_empty()) {
            None => None,
            Some(words) => match ListState::named(words) {
                Some(state) => Some(state),
                None => {
                    return super::query::bad_request("state is active, archived or trashed");
                }
            },
        };
        return conversations(
            context,
            ConversationMode::Activity {
                after: q.first("cursor").map(str::to_owned),
                q: q.first("q").map(str::to_owned),
                state,
            },
            Some(limit),
        );
    }
    super::query::bad_request("ask for ?ids=<id>,<id> or ?activity=1")
}

fn api_participants(context: &Context, ask: &Ask) -> Reply {
    let Some(q) = Query::parse(&ask.query) else {
        return Reply::NotOwned;
    };
    let lim = match q.first("limit") {
        Some(v) => match v.parse::<u32>() {
            Ok(n) => Some(n),
            Err(_) => return Reply::NotOwned,
        },
        None => None,
    };
    // `max(0, int(offset))`; anything `int` trips on is Python's.
    let offset = match q.first("offset") {
        Some(v) => match v.parse::<i64>() {
            Ok(n) => usize::try_from(n.max(0)).unwrap_or(0),
            Err(_) => return Reply::NotOwned,
        },
        None => 0,
    };
    let args = ParticipantsArgs {
        q: q.first("q").map(str::to_owned),
        runtimes: true,
        api: true,
        offset,
    };
    let op = ParticipantsOp {
        window: Some(&*context.window),
    };
    run(context, &op, args, lim, false)
}

/// `fluid.commands._conversation_projection(st, cid)`: the Conversation exactly as Fluid's entity
/// read (`?ids=`) projects it now, or `None` where that read answers an error row or nothing. Read
/// after a command's commit, so the projection includes it.
pub(crate) fn conversation_projection(context: &Context, cid: &str) -> Option<mentis_ops::pyjson::Py> {
    conversation_row(context, cid).ok().flatten()
}

/// [`conversation_projection`], a read that failed kept apart from a Conversation with no row.
pub(crate) fn conversation_row(
    context: &Context,
    cid: &str,
) -> Result<Option<mentis_ops::pyjson::Py>, String> {
    let live = context.snapshots.for_read();
    let args = ConversationsArgs {
        mode: ConversationMode::Ids(vec![cid.to_owned()]),
        overlay: live.overlay.clone(),
        runs: context.runs.clone(),
        needs_you: context.needs_you.clone(),
    };
    let done = read(context, &ConversationsOp, &args, None).map_err(|e| format!("{e:?}"))?;
    let row = done.rows.into_iter().next().and_then(|PyRow(answer)| {
        match answer.get("conversations") {
            Some(mentis_ops::pyjson::Py::List(rows)) => rows.first().cloned(),
            _ => None,
        }
    });
    Ok(row.filter(|row| row.get("error").is_none()))
}
