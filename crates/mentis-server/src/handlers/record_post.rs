//! The record-only post routes. `POST /fluid/api/posts` streams its body, so the connection answers it
//! (`front::connection`, `front::post`) before any handler runs; these entries name the routes for the
//! table and answer "not owned" anywhere else, as [`super::worker`] does.

use super::{Ask, Context, Door, Reply, Route};

/// The Rust core's own record-only post (no compatibility forward).
pub const ROUTE: Route = Route {
    name: "record-only-post",
    door: Door::FluidPost,
    answer,
};

/// The same post where a shape Rust does not own forwards to the compatibility backend.
pub const COMPAT: Route = Route {
    name: "record-only-post-compat",
    door: Door::FluidPost,
    answer,
};

/// The production post door: `POST /api/conversations/{}/turns`.
pub const CONVERSATION_TURNS: Route = Route {
    name: "conversation-turns",
    door: Door::Api,
    answer,
};

/// The same post door where a shape Rust does not own forwards to the compatibility backend.
pub const CONVERSATION_TURNS_COMPAT: Route = Route {
    name: "conversation-turns-compat",
    door: Door::Api,
    answer,
};

/// Bringing a Participant into a Conversation, `POST /api/conversations/{}/participants`
/// (`front::participants`).
pub const CONVERSATION_PARTICIPANTS: Route = Route {
    name: "conversation-participants",
    door: Door::Api,
    answer,
};

/// The same where a request Rust does not own forwards to the compatibility backend.
pub const CONVERSATION_PARTICIPANTS_COMPAT: Route = Route {
    name: "conversation-participants-compat",
    door: Door::Api,
    answer,
};

/// Staging a browser's bytes (`POST /api/artifacts`, `front::stage`) in the Python-free core.
pub const ARTIFACT_STAGE: Route = Route {
    name: "artifact-stage",
    door: Door::Api,
    answer,
};

/// The same where a front with Python attached has not been opted in.
pub const ARTIFACT_STAGE_COMPAT: Route = Route {
    name: "artifact-stage-compat",
    door: Door::Api,
    answer,
};

/// The bytes behind a held Admission (`GET /api/artifacts/<ref>`, `front::artifact_serve`): the
/// connection answers it, since its headers are its own.
pub const ARTIFACT_SERVE: Route = Route {
    name: crate::front::artifact_serve::HANDLER,
    door: Door::Artifact,
    answer,
};

/// Fluid's post commands (`POST /fluid/api/posts/{}/{}`) in the Python-free core.
pub const FLUID_POST_COMMAND: Route = Route {
    name: "fluid-post-command",
    door: Door::FluidPost,
    answer,
};

/// Fluid's post commands where unowned shapes forward to Python.
pub const FLUID_POST_COMMAND_COMPAT: Route = Route {
    name: "fluid-post-command-compat",
    door: Door::FluidPost,
    answer,
};

/// Fluid's reaction withdrawal (`POST /fluid/api/reactions/{}/withdraw`) in the Python-free core.
pub const FLUID_REACTION_WITHDRAW: Route = Route {
    name: "fluid-reaction-withdraw",
    door: Door::FluidPost,
    answer,
};

/// Fluid's reaction withdrawal where unowned shapes forward to Python.
pub const FLUID_REACTION_WITHDRAW_COMPAT: Route = Route {
    name: "fluid-reaction-withdraw-compat",
    door: Door::FluidPost,
    answer,
};

fn answer(_context: &Context, _ask: &Ask) -> Reply {
    Reply::NotOwned
}
