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

/// Placing a Conversation instruction, `POST /api/conversations/{}/instructions` (`front::persona`).
pub const CONVERSATION_INSTRUCTIONS: Route = Route {
    name: "conversation-instructions",
    door: Door::Api,
    answer,
};

/// The same where a request Rust does not own forwards to the compatibility backend.
pub const CONVERSATION_INSTRUCTIONS_COMPAT: Route = Route {
    name: "conversation-instructions-compat",
    door: Door::Api,
    answer,
};

/// Renaming a Participant, `POST /api/participants/{}/rename` (`front::persona`).
pub const PARTICIPANT_RENAME: Route = Route {
    name: "participant-rename",
    door: Door::Api,
    answer,
};

/// The same where a request Rust does not own forwards to the compatibility backend.
pub const PARTICIPANT_RENAME_COMPAT: Route = Route {
    name: "participant-rename-compat",
    door: Door::Api,
    answer,
};

/// Declaring a Participant's default runtime, `POST /api/participants/{}/runtime-default`
/// (`front::persona`).
pub const PARTICIPANT_RUNTIME_DEFAULT: Route = Route {
    name: "participant-runtime-default",
    door: Door::Api,
    answer,
};

/// The same where a request Rust does not own forwards to the compatibility backend.
pub const PARTICIPANT_RUNTIME_DEFAULT_COMPAT: Route = Route {
    name: "participant-runtime-default-compat",
    door: Door::Api,
    answer,
};

/// Designating a Participant's Persona, `POST /api/participants/{}/designated-persona`
/// (`front::persona`).
pub const PARTICIPANT_DESIGNATED_PERSONA: Route = Route {
    name: "participant-designated-persona",
    door: Door::Api,
    answer,
};

/// The same where a request Rust does not own forwards to the compatibility backend.
pub const PARTICIPANT_DESIGNATED_PERSONA_COMPAT: Route = Route {
    name: "participant-designated-persona-compat",
    door: Door::Api,
    answer,
};

/// Defining or proposing a Persona, `POST /api/personas` (`front::persona`).
pub const PERSONAS_CREATE: Route = Route {
    name: "personas-create",
    door: Door::Api,
    answer,
};

/// The same where a request Rust does not own forwards to the compatibility backend.
pub const PERSONAS_CREATE_COMPAT: Route = Route {
    name: "personas-create-compat",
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

/// Opening a response set (`POST /fluid/api/response-sets`).
pub const RESPONSE_SET_OPEN: Route = Route {
    name: "response-set-open",
    door: Door::FluidPost,
    answer,
};

/// Response-set state changes handled by `front::connection` and `response_writes`.
pub const RESPONSE_SET_READY: Route = Route {
    name: "response-set-ready",
    door: Door::FluidPost,
    answer,
};
pub const RESPONSE_SET_SEND_BACK: Route = Route {
    name: "response-set-send-back",
    door: Door::FluidPost,
    answer,
};
pub const RESPONSE_SET_ANSWERS: Route = Route {
    name: "response-set-answers",
    door: Door::FluidPost,
    answer,
};
pub const RESPONSE_SET_OWN_WORDS: Route = Route {
    name: "response-set-own-words",
    door: Door::FluidPost,
    answer,
};
pub const RESPONSE_SET_SHOW: Route = Route {
    name: "response-set-show",
    door: Door::FluidPost,
    answer,
};
pub const RESPONSE_SET_START_NEW: Route = Route {
    name: "response-set-start-new",
    door: Door::FluidPost,
    answer,
};
pub const RESPONSE_SET_MOVE: Route = Route {
    name: "response-set-move",
    door: Door::FluidPost,
    answer,
};

/// Interpretation decisions handled by `front::connection` and `response_writes`.
pub const INTERPRETATION_CONFIRM: Route = Route {
    name: "interpretation-confirm",
    door: Door::FluidPost,
    answer,
};
pub const INTERPRETATION_CHANGE: Route = Route {
    name: "interpretation-change",
    door: Door::FluidPost,
    answer,
};
pub const INTERPRETATION_DECLINE: Route = Route {
    name: "interpretation-decline",
    door: Door::FluidPost,
    answer,
};

/// Marking an owner's timer (`POST /api/timers/{post}/{name}/marks`).
pub const TIMER_MARK: Route = Route {
    name: "timer-mark",
    door: Door::Api,
    answer,
};

macro_rules! compat_route {
    ($constant:ident, $name:literal, $door:expr) => {
        pub const $constant: Route = Route {
            name: $name,
            door: $door,
            answer,
        };
    };
}

compat_route!(RESPONSE_SET_OPEN_COMPAT, "response-set-open-compat", Door::FluidPost);
compat_route!(RESPONSE_SET_READY_COMPAT, "response-set-ready-compat", Door::FluidPost);
compat_route!(RESPONSE_SET_SEND_BACK_COMPAT, "response-set-send-back-compat", Door::FluidPost);
compat_route!(RESPONSE_SET_ANSWERS_COMPAT, "response-set-answers-compat", Door::FluidPost);
compat_route!(RESPONSE_SET_OWN_WORDS_COMPAT, "response-set-own-words-compat", Door::FluidPost);
compat_route!(RESPONSE_SET_SHOW_COMPAT, "response-set-show-compat", Door::FluidPost);
compat_route!(RESPONSE_SET_START_NEW_COMPAT, "response-set-start-new-compat", Door::FluidPost);
compat_route!(RESPONSE_SET_MOVE_COMPAT, "response-set-move-compat", Door::FluidPost);
compat_route!(INTERPRETATION_CONFIRM_COMPAT, "interpretation-confirm-compat", Door::FluidPost);
compat_route!(INTERPRETATION_CHANGE_COMPAT, "interpretation-change-compat", Door::FluidPost);
compat_route!(INTERPRETATION_DECLINE_COMPAT, "interpretation-decline-compat", Door::FluidPost);
compat_route!(TIMER_MARK_COMPAT, "timer-mark-compat", Door::Api);

/// The owner's decision-submission safety valve (`POST /api/operations/void`).
pub const OPERATION_VOID: Route = Route {
    name: "operation-void",
    door: Door::Api,
    answer,
};

/// Creating or finding an anchor (`POST /api/anchors`) in the Python-free core.
pub const API_ANCHORS_CREATE: Route = Route {
    name: "api-anchors-create",
    door: Door::Api,
    answer,
};

/// Creating or finding an anchor where unowned shapes forward to Python.
pub const API_ANCHORS_CREATE_COMPAT: Route = Route {
    name: "api-anchors-create-compat",
    door: Door::Api,
    answer,
};

/// Owner changing a Work's Workflow (`POST /fluid/api/work/{}/workflow`) in the Python-free core.
pub const FLUID_WORK_WORKFLOW: Route = Route {
    name: "fluid-work-workflow",
    door: Door::FluidPost,
    answer,
};

/// Owner changing a Work's Workflow where unowned shapes forward to Python.
pub const FLUID_WORK_WORKFLOW_COMPAT: Route = Route {
    name: "fluid-work-workflow-compat",
    door: Door::FluidPost,
    answer,
};

/// `POST /api/conversations`: production opens a Conversation.
pub const CONVERSATION_OPEN: Route = Route { name: "conversation-open", door: Door::Api, answer };
/// Production open where unowned shapes forward to Python.
pub const CONVERSATION_OPEN_COMPAT: Route = Route { name: "conversation-open-compat", door: Door::Api, answer };
/// `POST /api/conversations/{}/topics`: production opens a Topic.
pub const CONVERSATION_TOPICS: Route = Route { name: "conversation-topics", door: Door::Api, answer };
/// Production Topic open where unowned shapes forward to Python.
pub const CONVERSATION_TOPICS_COMPAT: Route = Route { name: "conversation-topics-compat", door: Door::Api, answer };
/// `POST /fluid/api/conversations`: Fluid opens a Conversation.
pub const FLUID_CONVERSATION_OPEN: Route = Route { name: "fluid-conversation-open", door: Door::FluidPost, answer };
/// Fluid open where unowned shapes forward to Python.
pub const FLUID_CONVERSATION_OPEN_COMPAT: Route = Route { name: "fluid-conversation-open-compat", door: Door::FluidPost, answer };
/// `POST /fluid/api/conversations/{}/name`.
pub const FLUID_CONVERSATION_NAME: Route = Route { name: "fluid-conversation-name", door: Door::FluidPost, answer };
/// Fluid name where unowned shapes forward to Python.
pub const FLUID_CONVERSATION_NAME_COMPAT: Route = Route { name: "fluid-conversation-name-compat", door: Door::FluidPost, answer };
/// `POST /fluid/api/conversations/{}/archive`.
pub const FLUID_CONVERSATION_ARCHIVE: Route = Route { name: "fluid-conversation-archive", door: Door::FluidPost, answer };
/// Fluid archive where unowned shapes forward to Python.
pub const FLUID_CONVERSATION_ARCHIVE_COMPAT: Route = Route { name: "fluid-conversation-archive-compat", door: Door::FluidPost, answer };
/// `POST /fluid/api/conversations/{}/unarchive`.
pub const FLUID_CONVERSATION_UNARCHIVE: Route = Route { name: "fluid-conversation-unarchive", door: Door::FluidPost, answer };
/// Fluid unarchive where unowned shapes forward to Python.
pub const FLUID_CONVERSATION_UNARCHIVE_COMPAT: Route = Route { name: "fluid-conversation-unarchive-compat", door: Door::FluidPost, answer };
/// `POST /fluid/api/conversations/{}/trash`.
pub const FLUID_CONVERSATION_TRASH: Route = Route { name: "fluid-conversation-trash", door: Door::FluidPost, answer };
/// Fluid trash where unowned shapes forward to Python.
pub const FLUID_CONVERSATION_TRASH_COMPAT: Route = Route { name: "fluid-conversation-trash-compat", door: Door::FluidPost, answer };
/// `POST /fluid/api/conversations/{}/restore`.
pub const FLUID_CONVERSATION_RESTORE: Route = Route { name: "fluid-conversation-restore", door: Door::FluidPost, answer };
/// Fluid restore where unowned shapes forward to Python.
pub const FLUID_CONVERSATION_RESTORE_COMPAT: Route = Route { name: "fluid-conversation-restore-compat", door: Door::FluidPost, answer };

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

/// `POST /fluid/api/conversations/{}/members`.
pub const FLUID_CONVERSATION_MEMBERS: Route = Route {
    name: "fluid-conversation-members",
    door: Door::FluidPost,
    answer,
};

/// `POST /fluid/api/conversations/{}/members`. Unowned shapes forward to Python.
pub const FLUID_CONVERSATION_MEMBERS_COMPAT: Route = Route {
    name: "fluid-conversation-members-compat",
    door: Door::FluidPost,
    answer,
};

/// `POST /fluid/api/conversations/group`.
pub const FLUID_CONVERSATION_GROUP: Route = Route {
    name: "fluid-conversation-group",
    door: Door::FluidPost,
    answer,
};

/// `POST /fluid/api/conversations/group`. Unowned shapes forward to Python.
pub const FLUID_CONVERSATION_GROUP_COMPAT: Route = Route {
    name: "fluid-conversation-group-compat",
    door: Door::FluidPost,
    answer,
};

fn answer(_context: &Context, _ask: &Ask) -> Reply {
    Reply::NotOwned
}
