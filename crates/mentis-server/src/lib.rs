//! The Rust front. It owns the public port, answers what the route table gives it and forwards
//! everything else to Python. `docs/rust/README.md` says who builds what.

pub mod agent_post;
pub mod agent_post_chose;
pub mod agent_post_decided;
pub mod agent_post_intake;
pub mod agent_post_reply;
pub mod anchors;
pub mod artifacts;
pub mod read_access;
pub mod brief_op;
pub mod capability_host;
mod contribute;
mod decisions;
pub mod entry_writes;
mod fills;
pub mod conversation_erasure;
pub mod fluid_commands;
pub mod front;
pub mod git_read;
pub mod handlers;
mod inspect;
pub use inspect::STATEMENTS as INSPECT_STATEMENTS;
mod inputs;
pub mod operation_void;
pub mod needs_progress;
pub mod timer_writes;
mod ladder_writes;
mod response_writes;
pub use response_writes::STATEMENTS as RESPONSE_WRITE_STATEMENTS;
pub mod message_context;
pub mod objectref;
pub mod launch;
pub mod leases;
pub mod lineage;
pub mod learning;
pub mod live;
pub mod logs;
pub mod magnet_due;
pub mod magnet_scope;
pub mod mars;
pub mod object_worker_reads;
pub mod orient;
#[cfg(test)]
mod oracle;
mod outcomes;
pub mod pressure;
pub mod pypath;
mod pyurl;
mod review_writes;
pub mod add_participant;
pub mod route_table;
pub mod run_execution;
pub mod session_grant;
pub mod session_work;
pub mod governance_writes;
pub mod persona_writes;
pub mod suitability_writes;
pub mod summary_writes;
mod summon_participant;
mod follow_ups;
mod delegate;
pub mod detached;
pub mod jobs;
pub mod entry_governance_writes;
pub mod thread_placement;
mod regarding;
pub mod requirements;
pub mod resume_intake;
pub mod reconsider;
pub mod resumption;
pub mod retrieval;
pub mod versions;
mod waits;
pub mod change_workflow;
pub mod conversation_commands;
pub mod coordination;
pub mod dependency;
pub mod succession;
pub mod supervision;
pub mod conversation_interactions;
pub mod source_acquisition;
pub mod source_bindings;
pub mod source_capability;
pub mod source_declare;
pub mod source_extraction;
pub mod source_filesystem;
pub mod fillable;
pub mod set_view;
pub mod source_reads;
pub mod source_records;
pub mod source_relational;
pub mod source_runs;
pub mod source_service;
pub mod source_sweep;
pub mod source_write;
pub mod turns;
pub(crate) mod withdraw_decision;
pub mod work_api;
pub mod work_items;
pub mod work_overview_op;
pub mod work_stage;
pub mod work_routing;
pub mod worker_reads;
pub mod workspace_objects;
pub mod zone;

/// The handlers this build has. A route table can name no others. One line each.
#[rustfmt::skip]
pub const HANDLERS: &[&str] = &[
    "pulse",
    "names",
    "topics",
    "worker",
    "worker-session",
    "worker-session-end",
    "detached-report",
    "record-only-post",
    "record-only-post-compat",
    "conversation-turns",
    "conversation-turns-compat",
    "conversation-participants",
    "conversation-participants-compat",
    "conversation-instructions",
    "conversation-instructions-compat",
    "participant-rename",
    "participant-rename-compat",
    "participant-runtime-default",
    "participant-runtime-default-compat",
    "participant-designated-persona",
    "participant-designated-persona-compat",
    "personas-create",
    "personas-create-compat",
    "fluid-post-command",
    "fluid-post-command-compat",
    "fluid-reaction-withdraw",
    "fluid-reaction-withdraw-compat",
    "response-set-open",
    "response-set-ready",
    "response-set-send-back",
    "response-set-answers",
    "response-set-own-words",
    "response-set-show",
    "response-set-start-new",
    "response-set-move",
    "interpretation-confirm",
    "interpretation-change",
    "interpretation-decline",
    "timer-mark",
    "response-set-open-compat",
    "response-set-ready-compat",
    "response-set-send-back-compat",
    "response-set-answers-compat",
    "response-set-own-words-compat",
    "response-set-show-compat",
    "response-set-start-new-compat",
    "response-set-move-compat",
    "interpretation-confirm-compat",
    "interpretation-change-compat",
    "interpretation-decline-compat",
    "timer-mark-compat",
    "operation-void",
    "api-anchors-create",
    "api-anchors-create-compat",
    "fluid-work-workflow",
    "fluid-work-workflow-compat",
    "conversation-open",
    "conversation-open-compat",
    "conversation-topics",
    "conversation-topics-compat",
    "fluid-conversation-open",
    "fluid-conversation-open-compat",
    "fluid-conversation-name",
    "fluid-conversation-name-compat",
    "fluid-conversation-archive",
    "fluid-conversation-archive-compat",
    "fluid-conversation-unarchive",
    "fluid-conversation-unarchive-compat",
    "fluid-conversation-trash",
    "fluid-conversation-trash-compat",
    "fluid-conversation-restore",
    "fluid-conversation-restore-compat",
    "fluid-conversation-delete",
    "fluid-conversation-delete-compat",
    "fluid-conversation-cleanup",
    "fluid-conversation-cleanup-compat",
    "fluid-conversation-members",
    "fluid-conversation-members-compat",
    "fluid-conversation-group",
    "fluid-conversation-group-compat",
    "artifact-stage",
    "artifact-stage-compat",
    "artifact-serve",
    "result-ref",
    "continuation",
    "authority",
    "execution",
    "static",
    "posts",
    "conversation-collection",
    "thread-collection",
    "objects",
    "object",
    "references",
    "post-search",
    "object-refs",
    "document",
    "magnet-read",
    "magnet-activate",
    "magnet-collection",
    "magnet-collection-history",
    "magnet-collection-new",
    "magnet-perspectives",
    "magnet-perspective",
    "magnet-perspective-history",
    "magnet-perspective-intent",
    "magnet-perspective-create",
    "magnet-perspective-selected",
    "magnet-perspective-write",
    "stream-collection",
    "selection-collection",
    "fluid-participants",
    "latest",
    "fluid-conversations",
    "api-conversations",
    "api-participants",
    "conversation-deletion",
    "deletion-impact",
    "tombstone",
    "home-needs-you",
    "needs-you-brain",
    "needs-you-items",
    "needs-you",
    "post-anchors",
    "anchors",
    "changes",
    "response-set-history",
    "response-set-accounting",
    "response-sets",
    "response-set",
    "operations",
    "timer-about",
    "timer",
    "personas",
    "conversation-governs",
    "conversation-fields",
    "turn-view",
    "intake",
    "turns",
    "thread-view",
    "decisions",
    "needs-you-decisions",
    "needs-you-about",
    "working",
    "activity",
    "run-feed",
    "fluid-runs",
    "home-activity",
    "capacity",
    "server",
    "needs-you-progress",
    "fluid-needs-progress",
    "presentation",
    "presentation-picture",
    "conversation-export",
    "turn-export",
    "owed",
    "work",
    "ops-board",
    "work-detail",
    "fluid-work",
    "source-plan",
    "source-sweep",
    "source-revise-sweep",
    "source-list",
    "source-collection",
    "source-run",
    "source-run-cancel",
    "source-bind",
    "source-unbind",
    "source-declare",
    "source-objects",
    "source-history",
    "source-links",
    "source-collection-page",
    "source-page",
    "source-search",
    "source-provenance",
    "source-compare",
    "source-rendered",
    "source-record",
    "source-folders",
    "source-cite",
    "model-evidence",
    "governed",
    "fluid-governed",
    "governance-authoring",
    "fluid-governance-authoring",
    "governance-subjects",
    "entry-write",
    "entry-write-compat",
    "entry-delete",
    "entry-delete-compat",
    "entry-dispute",
    "entry-dispute-compat",
    "entry-derive-from",
    "entry-derive-from-compat",
    "entry-draw-on",
    "entry-draw-on-compat",
    "entry-edit",
    "entry-edit-compat",
    "entry-place",
    "entry-place-compat",
    "entry-propose-supersession",
    "entry-propose-supersession-compat",
    "entry-request-adoption",
    "entry-request-adoption-compat",
    "entry-revise",
    "entry-revise-compat",
    "entry-support",
    "entry-support-compat",
    "entry-unplace",
    "entry-unplace-compat",
    "entry-withdraw-challenge",
    "entry-withdraw-challenge-compat",
    "ladder-item",
    "ladder-items",
    "ladder-adopted",
    "ladder-browse",
    "ladder-adoption",
    "ladder-resolve",
    "ladder-summaries-missing",
    "suitability",
    "suitability-new",
    "suitability-new-compat",
    "suitability-decide",
    "suitability-decide-compat",
    "governance-history",
    "governance-standing",
    "governance-disputes",
    "governance-applies",
    "governance-conditions",
    "governance-execution",
    "governance-deliveries",
    "governance-questions",
    "governance-since",
    "governance-arrive",
    "governance-arrive-compat",
    "entry-governance",
    "entry-governance-compat",
    "ladder-summaries",
    "ladder-summaries-compat",
    "ladder-summary",
    "ladder-summary-compat",
    "kinds",
    "record-provenance",
    "record-neighborhood",
    "record-who",
    "record-operational",
    "record-entry-activities",
    "record-entry",
    "record-entry-rest",
    "brain-identity",
    "brain-overview",
    "context",
    "space",
    "space-said",
];
