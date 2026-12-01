//! `GET /api/capacity`. Its answer asks MARS, which a handler cannot wait for, so a front that
//! holds MARS answers it at its connection, behind this route's door (`front/capacity.rs`); one
//! that holds none leaves it to Python.

use super::{Ask, Context, Door, Reply, Route};

pub const ROUTE: Route = Route {
    name: "capacity",
    door: Door::Api,
    answer,
};

fn answer(_: &Context, _: &Ask) -> Reply {
    Reply::NotOwned
}
