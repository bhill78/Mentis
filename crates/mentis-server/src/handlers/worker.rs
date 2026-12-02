//! `POST /api/worker`. Its door reads a body and answers through the tail, which is the connection's
//! to do, so this is only the name a route table gives it: `front/door.rs` has the rest.

use super::{Ask, Context, Door, Reply, Route};

pub const ROUTE: Route = Route {
    name: "worker",
    door: Door::Worker,
    answer,
};

/// A hand-started session's grant. The connection owns its body and answer; this route exists so
/// the no-Python table can name the exact path before its unavailable capability wildcard.
pub const SESSION: Route = Route {
    name: "worker-session",
    door: Door::Worker,
    answer,
};

/// Ending a hand-started session's grant, through the same connection-owned door.
pub const SESSION_END: Route = Route {
    name: "worker-session-end",
    door: Door::Worker,
    answer,
};

/// A detached helper's report. The connection checks its one-time token and streams its body.
pub const DETACHED_REPORT: Route = Route {
    name: "detached-report",
    door: Door::Worker,
    answer,
};

fn answer(_context: &Context, _ask: &Ask) -> Reply {
    Reply::NotOwned
}
