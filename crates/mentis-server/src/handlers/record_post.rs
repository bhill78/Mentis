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

/// `POST /api/conversations`: production opens a Conversation.
pub const CONVERSATION_OPEN: Route = Route {
    name: "conversation-open",
    door: Door::Api,
    answer,
};

/// `POST /api/conversations`: production opens a Conversation. Unowned shapes forward to Python.
pub const CONVERSATION_OPEN_COMPAT: Route = Route {
    name: "conversation-open-compat",
    door: Door::Api,
    answer,
};

/// `POST /api/conversations/{}/topics`: production opens a Topic.
pub const CONVERSATION_TOPICS: Route = Route {
    name: "conversation-topics",
    door: Door::Api,
    answer,
};

/// `POST /api/conversations/{}/topics`: production opens a Topic. Unowned shapes forward to Python.
pub const CONVERSATION_TOPICS_COMPAT: Route = Route {
    name: "conversation-topics-compat",
    door: Door::Api,
    answer,
};

/// `POST /fluid/api/conversations`: Fluid opens a Conversation.
pub const FLUID_CONVERSATION_OPEN: Route = Route {
    name: "fluid-conversation-open",
    door: Door::FluidPost,
    answer,
};

/// `POST /fluid/api/conversations`: Fluid opens a Conversation. Unowned shapes forward to Python.
pub const FLUID_CONVERSATION_OPEN_COMPAT: Route = Route {
    name: "fluid-conversation-open-compat",
    door: Door::FluidPost,
    answer,
};

/// `POST /fluid/api/conversations/{}/name`.
pub const FLUID_CONVERSATION_NAME: Route = Route {
    name: "fluid-conversation-name",
    door: Door::FluidPost,
    answer,
};

/// `POST /fluid/api/conversations/{}/name`. Unowned shapes forward to Python.
pub const FLUID_CONVERSATION_NAME_COMPAT: Route = Route {
    name: "fluid-conversation-name-compat",
    door: Door::FluidPost,
    answer,
};

/// `POST /fluid/api/conversations/{}/archive`.
pub const FLUID_CONVERSATION_ARCHIVE: Route = Route {
    name: "fluid-conversation-archive",
    door: Door::FluidPost,
    answer,
};

/// `POST /fluid/api/conversations/{}/archive`. Unowned shapes forward to Python.
pub const FLUID_CONVERSATION_ARCHIVE_COMPAT: Route = Route {
    name: "fluid-conversation-archive-compat",
    door: Door::FluidPost,
    answer,
};

/// `POST /fluid/api/conversations/{}/unarchive`.
pub const FLUID_CONVERSATION_UNARCHIVE: Route = Route {
    name: "fluid-conversation-unarchive",
    door: Door::FluidPost,
    answer,
};

/// `POST /fluid/api/conversations/{}/unarchive`. Unowned shapes forward to Python.
pub const FLUID_CONVERSATION_UNARCHIVE_COMPAT: Route = Route {
    name: "fluid-conversation-unarchive-compat",
    door: Door::FluidPost,
    answer,
};

/// `POST /fluid/api/conversations/{}/trash`.
pub const FLUID_CONVERSATION_TRASH: Route = Route {
    name: "fluid-conversation-trash",
    door: Door::FluidPost,
    answer,
};

/// `POST /fluid/api/conversations/{}/trash`. Unowned shapes forward to Python.
pub const FLUID_CONVERSATION_TRASH_COMPAT: Route = Route {
    name: "fluid-conversation-trash-compat",
    door: Door::FluidPost,
    answer,
};

/// `POST /fluid/api/conversations/{}/restore`.
pub const FLUID_CONVERSATION_RESTORE: Route = Route {
    name: "fluid-conversation-restore",
    door: Door::FluidPost,
    answer,
};

/// `POST /fluid/api/conversations/{}/restore`. Unowned shapes forward to Python.
pub const FLUID_CONVERSATION_RESTORE_COMPAT: Route = Route {
    name: "fluid-conversation-restore-compat",
    door: Door::FluidPost,
    answer,
};

/// `POST /fluid/api/conversations/{}/delete`: the owner's permanent deletion (`front::erasure`).
pub const FLUID_CONVERSATION_DELETE: Route = Route {
    name: "fluid-conversation-delete",
    door: Door::FluidPost,
    answer,
};

/// `POST /fluid/api/conversations/{}/delete` with Python attached: Python's unless opted in.
pub const FLUID_CONVERSATION_DELETE_COMPAT: Route = Route {
    name: "fluid-conversation-delete-compat",
    door: Door::FluidPost,
    answer,
};

/// `POST /fluid/api/conversations/{}/cleanup`: the owner's Finish cleanup (`front::erasure`).
pub const FLUID_CONVERSATION_CLEANUP: Route = Route {
    name: "fluid-conversation-cleanup",
    door: Door::FluidPost,
    answer,
};

/// `POST /fluid/api/conversations/{}/cleanup` with Python attached: Python's unless opted in.
pub const FLUID_CONVERSATION_CLEANUP_COMPAT: Route = Route {
    name: "fluid-conversation-cleanup-compat",
    door: Door::FluidPost,
    answer,
};

fn answer(_context: &Context, _ask: &Ask) -> Reply {
    Reply::NotOwned
}
