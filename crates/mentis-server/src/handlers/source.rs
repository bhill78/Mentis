//! Route identities for the native existing-folder Source slice.
//!
//! POST bodies are owned by `front::source`, because ordinary handlers never consume a body.
//! These route values keep the door and route-table identity in the same checked registry.

use super::{Ask, Context, Door, Reply, Route};

pub const PLAN: Route = Route {
    name: "source-plan",
    door: Door::Api,
    answer: not_a_get,
};

pub const SWEEP: Route = Route {
    name: "source-sweep",
    door: Door::Api,
    answer: not_a_get,
};

pub const REVISE_SWEEP: Route = Route {
    name: "source-revise-sweep",
    door: Door::Api,
    answer: not_a_get,
};

pub const RUN: Route = Route {
    name: "source-run",
    door: Door::Api,
    answer: not_a_get,
};

pub const CANCEL: Route = Route {
    name: "source-run-cancel",
    door: Door::Api,
    answer: not_a_get,
};

pub const BIND: Route = Route {
    name: "source-bind",
    door: Door::Api,
    answer: not_a_get,
};

pub const UNBIND: Route = Route {
    name: "source-unbind",
    door: Door::Api,
    answer: not_a_get,
};

fn not_a_get(_context: &Context, _ask: &Ask) -> Reply {
    Reply::NotOwned
}
