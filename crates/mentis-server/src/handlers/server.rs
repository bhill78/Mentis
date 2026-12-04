//! `GET /api/server`: what is running. It speaks of the serving process, its drain and the
//! owner's session, which a handler cannot see, so a front with no Python behind it answers at its
//! connection, behind this route's door (`front/server.rs`); one with Python attached leaves it to
//! Python, whose own identity it then is.

use super::{Ask, Context, Door, Reply, Route};

pub const ROUTE: Route = Route {
    name: "server",
    door: Door::Api,
    answer,
};

fn answer(_: &Context, _: &Ask) -> Reply {
    Reply::NotOwned
}
