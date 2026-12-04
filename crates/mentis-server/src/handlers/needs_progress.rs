//! `GET /fluid/api/needs-you/progress`: the owner's progress through Needs You (`crate::needs_progress`).
//! Its `POST` streams a body, so the connection answers it (`front::needs_progress`); that entry names
//! the route for the table and answers "not owned" anywhere else.

use super::{Ask, Context, Door, Reply, Route};

pub const READ: Route = Route {
    name: "needs-you-progress",
    door: Door::FluidGet,
    answer: read,
};

pub const WRITE: Route = Route {
    name: "fluid-needs-progress",
    door: Door::FluidPost,
    answer: not_here,
};

fn read(context: &Context, ask: &Ask) -> Reply {
    if ask.path != "/fluid/api/needs-you/progress" {
        return Reply::NotOwned;
    }
    Reply::Answer {
        status: 200,
        content_type: "application/json",
        body: serde_json::to_vec(&crate::needs_progress::read(&context.brain)).expect("JSON"),
    }
}

fn not_here(_context: &Context, _ask: &Ask) -> Reply {
    Reply::NotOwned
}
