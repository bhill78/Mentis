//! What the front answers itself. Each route is one file here, one line of [`ROUTES`], and one
//! line of [`crate::HANDLERS`], and a route table names it by that name.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use mentis_ops::window::Window;
use mentis_record::RecordReader;

use crate::front::snapshot::Snapshots;

pub mod brain;
mod brain_overview;
mod capacity;
mod erasure;
mod server;
mod compose;
pub mod export;
mod context;
pub mod evidence;
pub mod form_reads;
mod governance;
mod lists;
pub(crate) mod magnet;
pub mod magnet_collection;
pub mod magnet_perspective;
mod names;
mod needs_progress;
mod object_reads;
mod pulse;
mod presentation;
mod query;
mod r41;
mod record;
mod source;
mod space;
mod static_files;
mod topics;
mod views;
mod window;
mod worker;
mod record_post;
mod working;
mod owed;
pub mod work;
pub mod ops_board;

pub use crate::pressure::READ_PATIENCE;
pub(crate) use window::unquoted;

/// Everything this build can answer.
#[rustfmt::skip]
pub const ROUTES: &[Route] = &[
    pulse::ROUTE,
    names::ROUTE,
    topics::ROUTE,
    worker::ROUTE,
    worker::SESSION,
    worker::SESSION_END,
    worker::DETACHED_REPORT,
    record_post::ROUTE,
    record_post::COMPAT,
    record_post::CONVERSATION_TURNS,
    record_post::CONVERSATION_TURNS_COMPAT,
    record_post::CONVERSATION_PARTICIPANTS,
    record_post::CONVERSATION_PARTICIPANTS_COMPAT,
    record_post::CONVERSATION_INSTRUCTIONS,
    record_post::CONVERSATION_INSTRUCTIONS_COMPAT,
    record_post::PARTICIPANT_RENAME,
    record_post::PARTICIPANT_RENAME_COMPAT,
    record_post::PARTICIPANT_RUNTIME_DEFAULT,
    record_post::PARTICIPANT_RUNTIME_DEFAULT_COMPAT,
    record_post::PARTICIPANT_DESIGNATED_PERSONA,
    record_post::PARTICIPANT_DESIGNATED_PERSONA_COMPAT,
    record_post::PERSONAS_CREATE,
    record_post::PERSONAS_CREATE_COMPAT,
    record_post::FLUID_POST_COMMAND,
    record_post::FLUID_POST_COMMAND_COMPAT,
    record_post::FLUID_REACTION_WITHDRAW,
    record_post::FLUID_REACTION_WITHDRAW_COMPAT,
    record_post::RESPONSE_SET_OPEN,
    record_post::RESPONSE_SET_READY,
    record_post::RESPONSE_SET_SEND_BACK,
    record_post::RESPONSE_SET_ANSWERS,
    record_post::RESPONSE_SET_OWN_WORDS,
    record_post::RESPONSE_SET_SHOW,
    record_post::RESPONSE_SET_START_NEW,
    record_post::RESPONSE_SET_MOVE,
    record_post::INTERPRETATION_CONFIRM,
    record_post::INTERPRETATION_CHANGE,
    record_post::INTERPRETATION_DECLINE,
    record_post::TIMER_MARK,
    record_post::RESPONSE_SET_OPEN_COMPAT,
    record_post::RESPONSE_SET_READY_COMPAT,
    record_post::RESPONSE_SET_SEND_BACK_COMPAT,
    record_post::RESPONSE_SET_ANSWERS_COMPAT,
    record_post::RESPONSE_SET_OWN_WORDS_COMPAT,
    record_post::RESPONSE_SET_SHOW_COMPAT,
    record_post::RESPONSE_SET_START_NEW_COMPAT,
    record_post::RESPONSE_SET_MOVE_COMPAT,
    record_post::INTERPRETATION_CONFIRM_COMPAT,
    record_post::INTERPRETATION_CHANGE_COMPAT,
    record_post::INTERPRETATION_DECLINE_COMPAT,
    record_post::TIMER_MARK_COMPAT,
    record_post::OPERATION_VOID,
    record_post::API_ANCHORS_CREATE,
    record_post::API_ANCHORS_CREATE_COMPAT,
    record_post::FLUID_WORK_WORKFLOW,
    record_post::FLUID_WORK_WORKFLOW_COMPAT,
    record_post::CONVERSATION_OPEN,
    record_post::CONVERSATION_OPEN_COMPAT,
    record_post::CONVERSATION_TOPICS,
    record_post::CONVERSATION_TOPICS_COMPAT,
    record_post::FLUID_CONVERSATION_OPEN,
    record_post::FLUID_CONVERSATION_OPEN_COMPAT,
    record_post::FLUID_CONVERSATION_NAME,
    record_post::FLUID_CONVERSATION_NAME_COMPAT,
    record_post::FLUID_CONVERSATION_ARCHIVE,
    record_post::FLUID_CONVERSATION_ARCHIVE_COMPAT,
    record_post::FLUID_CONVERSATION_UNARCHIVE,
    record_post::FLUID_CONVERSATION_UNARCHIVE_COMPAT,
    record_post::FLUID_CONVERSATION_TRASH,
    record_post::FLUID_CONVERSATION_TRASH_COMPAT,
    record_post::FLUID_CONVERSATION_RESTORE,
    record_post::FLUID_CONVERSATION_RESTORE_COMPAT,
    record_post::FLUID_CONVERSATION_DELETE,
    record_post::FLUID_CONVERSATION_DELETE_COMPAT,
    record_post::FLUID_CONVERSATION_CLEANUP,
    record_post::FLUID_CONVERSATION_CLEANUP_COMPAT,
    record_post::FLUID_CONVERSATION_MEMBERS,
    record_post::FLUID_CONVERSATION_MEMBERS_COMPAT,
    record_post::FLUID_CONVERSATION_GROUP,
    record_post::FLUID_CONVERSATION_GROUP_COMPAT,
    record_post::ARTIFACT_STAGE,
    record_post::ARTIFACT_STAGE_COMPAT,
    record_post::ARTIFACT_SERVE,
    compose::RESULT_REF,
    compose::CONTINUATION,
    compose::AUTHORITY,
    compose::EXECUTION,
    static_files::ROUTE,
    window::POSTS,
    window::CONVERSATION,
    window::THREAD,
    window::OBJECTS,
    window::OBJECT,
    object_reads::REFERENCES,
    object_reads::SEARCH,
    object_reads::OBJECT_REFS,
    object_reads::DOCUMENT,
    magnet::ROUTE,
    magnet::ACTIVATE,
    magnet_collection::ROUTE,
    magnet_collection::HISTORY_ROUTE,
    magnet_collection::NEW_ROUTE,
    magnet_perspective::LIST,
    magnet_perspective::DETAIL,
    magnet_perspective::HISTORY,
    magnet_perspective::INTENT,
    magnet_perspective::CREATE,
    magnet_perspective::SELECTED,
    magnet_perspective::WRITE,
    lists::STREAM,
    lists::SELECTION,
    lists::PARTICIPANTS,
    lists::LATEST,
    lists::FLUID_CONVERSATIONS,
    lists::API_CONVERSATIONS,
    lists::API_PARTICIPANTS,
    erasure::CAPABILITY,
    erasure::IMPACT,
    erasure::TOMBSTONE,
    r41::HOME_NEEDS_YOU,
    r41::NEEDS_YOU_BRAIN,
    r41::NEEDS_YOU_ITEMS,
    r41::NEEDS_YOU,
    r41::POST_ANCHORS,
    r41::ANCHORS,
    r41::CHANGES,
    r41::RESPONSE_HISTORY,
    r41::RESPONSE_ACCOUNTING,
    form_reads::RESPONSE_SETS,
    form_reads::RESPONSE_SET,
    form_reads::OPERATIONS,
    form_reads::TIMER_ABOUT,
    form_reads::TIMER,
    views::PERSONAS,
    views::CONVERSATION_GOVERNS,
    views::CONVERSATION_FIELDS,
    views::TURN_VIEW,
    views::INTAKE,
    views::TURNS,
    views::THREAD_VIEW,
    views::DECISIONS,
    views::NEEDS_YOU_DECISIONS,
    views::NEEDS_YOU_ABOUT,
    working::ROUTE,
    working::ACTIVITY,
    working::RUN_FEED,
    working::FLUID_RUNS,
    working::HOME_ACTIVITY,
    capacity::ROUTE,
    server::ROUTE,
    needs_progress::READ,
    needs_progress::WRITE,
    presentation::PRESENTATION,
    presentation::PICTURE,
    export::CONVERSATION,
    export::TURN,
    owed::ROUTE,
    work::ROUTE,
    ops_board::ROUTE,
    work::DETAIL,
    work::FLUID_WORK,
    source::PLAN,
    source::SWEEP,
    source::REVISE_SWEEP,
    source::LIST,
    source::COLLECTION,
    source::RUN,
    source::CANCEL,
    source::BIND,
    source::UNBIND,
    source::DECLARE,
    source::OBJECTS,
    source::HISTORY,
    source::LINKS,
    source::COLLECTION_PAGE,
    source::PAGE,
    source::SEARCH,
    source::PROVENANCE,
    source::COMPARE,
    source::RENDERED,
    source::RECORD,
    source::FOLDERS,
    source::CITE,
    evidence::ROUTE,
    governance::GOVERNED,
    governance::FLUID_GOVERNED,
    governance::AUTHORING,
    governance::FLUID_AUTHORING,
    governance::SUBJECTS,
    governance::ENTRY_WRITE,
    governance::ENTRY_WRITE_COMPAT,
    governance::ENTRY_DELETE,
    governance::ENTRY_DELETE_COMPAT,
    governance::ENTRY_DISPUTE,
    governance::ENTRY_DISPUTE_COMPAT,
    governance::ENTRY_DERIVE_FROM,
    governance::ENTRY_DERIVE_FROM_COMPAT,
    governance::ENTRY_DRAW_ON,
    governance::ENTRY_DRAW_ON_COMPAT,
    governance::ENTRY_EDIT,
    governance::ENTRY_EDIT_COMPAT,
    governance::ENTRY_PLACE,
    governance::ENTRY_PLACE_COMPAT,
    governance::ENTRY_PROPOSE_SUPERSESSION,
    governance::ENTRY_PROPOSE_SUPERSESSION_COMPAT,
    governance::ENTRY_REQUEST_ADOPTION,
    governance::ENTRY_REQUEST_ADOPTION_COMPAT,
    governance::ENTRY_REVISE,
    governance::ENTRY_REVISE_COMPAT,
    governance::ENTRY_SUPPORT,
    governance::ENTRY_SUPPORT_COMPAT,
    governance::ENTRY_UNPLACE,
    governance::ENTRY_UNPLACE_COMPAT,
    governance::ENTRY_WITHDRAW_CHALLENGE,
    governance::ENTRY_WITHDRAW_CHALLENGE_COMPAT,
    governance::LADDER_ITEM,
    governance::LADDER_ITEMS,
    governance::LADDER_ADOPTED,
    governance::LADDER_BROWSE,
    governance::LADDER_ADOPTION,
    governance::LADDER_RESOLVE,
    governance::LADDER_MISSING,
    governance::SUITABILITY,
    governance::SUITABILITY_NEW,
    governance::SUITABILITY_NEW_COMPAT,
    governance::SUITABILITY_DECIDE,
    governance::SUITABILITY_DECIDE_COMPAT,
    governance::READ_HISTORY,
    governance::READ_STANDING,
    governance::READ_DISPUTES,
    governance::READ_APPLIES,
    governance::READ_CONDITIONS,
    governance::READ_EXECUTION,
    governance::READ_DELIVERIES,
    governance::READ_QUESTIONS,
    governance::READ_SINCE,
    governance::ARRIVE,
    governance::ARRIVE_COMPAT,
    governance::ENTRY_GOVERNANCE,
    governance::ENTRY_GOVERNANCE_COMPAT,
    governance::SUMMARIES,
    governance::SUMMARIES_COMPAT,
    governance::SUMMARY,
    governance::SUMMARY_COMPAT,
    record::KINDS,
    record::PROVENANCE,
    record::NEIGHBORHOOD,
    record::WHO,
    record::OPERATIONAL,
    record::ENTRY_ACTIVITIES,
    record::ENTRY,
    record::ENTRY_REST,
    brain::ROUTE,
    brain_overview::ROUTE,
    context::ROUTE,
    space::SPACE,
    space::SAID,
];

/// Routes whose work ends if the client leaves. A short read just finishes, and goes unread.
pub const WATCHES_ITS_CLIENT: &[&str] = &["magnet-read", "magnet-activate"];

/// The checks a route's door runs before its handler, in Python's order: Host, client header,
/// grant. So a handler is only ever reached by a request the door it replaced would have let by.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Door {
    /// `do_GET`'s last line: Host only.
    Static,
    /// `_api` (`web/__init__.py:6876`): Host, client header, then a grant is refused.
    Api,
    /// Exchange exports occur before Python's `_missing_client` check.
    Export,
    /// Fluid's GET (`fluid/__init__.py:351`): Host, client header, then a grant is refused.
    FluidGet,
    /// Fluid's POST (`_fluid_post`), as far as those same three. What follows them is the route's own:
    /// `front/activate.rs`.
    FluidPost,
    /// `/fluid/api/document`: Fluid's GET, whose refusal of a grant and every answer of whose handler
    /// carry the artifact routes' serving protections (`_artifact_send`).
    Document,
    /// A verified presentation picture. Python serves it before the client-header check and gives
    /// every answer the artifact protections; successful immutable bytes have their own cache rule.
    PresentationPicture,
    /// `POST /api/worker`, which has a door of its own: `front/door.rs`.
    Worker,
    /// `GET /api/artifacts/<ref>`: `do_GET` hands it on before any client header is asked for, and
    /// `_artifact` refuses a grant as `_artifact_send` does, `{"error": ...}` alone.
    Artifact,
}

impl Door {
    /// What this door says to a grant. `None` if it doesn't look at one.
    pub const fn grant_wording(self) -> Option<&'static str> {
        match self {
            Door::Static | Door::Worker => None,
            Door::Export => Some("a worker grant authorises /api/worker and nothing else; what only the owner does is listed by `orient` as owner_only"),
            Door::Api => {
                Some("a worker grant authorises the four reads at /api/worker and nothing else; what only the owner does is listed by `orient` as owner_only")
            }
            Door::FluidGet | Door::FluidPost | Door::Document | Door::Artifact | Door::PresentationPicture => {
                Some("a worker grant authorises /api/worker and nothing else; what only the owner does is listed by `orient` as owner_only")
            }
        }
    }

    /// What this door says to a grant at `method` `path`: its wording, and -- where the path alone
    /// says the refused request would itself do an owner-only act (delivery correction A2, FU-3,
    /// CR4-2; `permitted::owner_act_at`) -- that act named after it in the list's own words.
    /// Every other refusal is the wording alone, with its pointer to `orient`; no body is read.
    pub fn grant_refusal(self, method: &str, path: &str) -> Option<String> {
        let wording = self.grant_wording()?;
        Some(match mentis_ops::rules::permitted::owner_act_at(method, path) {
            Some(act) => format!("{wording}. {act}"),
            None => wording.to_owned(),
        })
    }

    pub const fn checks_client(self) -> bool {
        !matches!(self, Door::Static | Door::Worker | Door::Artifact | Door::Export | Door::PresentationPicture)
    }
}

/// A route this build owns.
#[derive(Clone, Copy, Debug)]
pub struct Route {
    /// Its name in the table and in [`crate::HANDLERS`].
    pub name: &'static str,
    pub door: Door,
    /// Runs on a blocking thread, so a handler may read the Brain or a file.
    pub answer: fn(&Context, &Ask) -> Reply,
}

/// What a handler has to work with, for the front's whole life.
pub struct Context {
    /// `--dist`.
    pub dist: PathBuf,
    /// The Brain directory, as given to the front (and by the launcher to Python, as `corpus.root`).
    pub brain: PathBuf,
    /// The Brain, read only, holding `.mentis.lock` shared.
    pub record: Arc<dyn RecordReader>,
    /// Python's `brain_key`, computed once when the front opens this Brain. Owner pages read the
    /// same immutable binding that every native write checks; no route recomputes its identity.
    pub brain_key: Result<Option<String>, String>,
    /// What the front knows of run state, for the pulse's live half.
    pub snapshots: Arc<Snapshots>,
    /// The post window's engines, and the readings of immutable versions.
    pub window: Arc<Window>,
    /// The record's open runs, kept by position and shared by every read that needs them
    /// (`mentis_ops::working_views`).
    pub runs: Arc<mentis_ops::working_views::Registry<mentis_ops::working_views::AllOpenRuns>>,
    /// Who carries each request, kept by position, for the owner's needs-you
    /// (`mentis_ops::needs_you::OwnerAsks`).
    pub needs_you: Arc<mentis_ops::working_views::Registry<mentis_ops::needs_you::OwnerAsks>>,
    /// The kept current work (`mentis_ops::current_work`): obligations now, work items next.
    pub current_work: Arc<mentis_ops::current_work::CurrentWork>,
}

/// One request, as a handler sees it. Text is Latin-1 decoded, as Python's is.
#[derive(Clone, Debug)]
pub struct Ask {
    /// The client has left, for a route in [`WATCHES_ITS_CLIENT`]. Nothing else ever sets it.
    pub gone: Arc<AtomicBool>,
    pub method: String,
    /// As sent, before `?`.
    pub path: String,
    /// As sent, after `?`. Empty without one.
    pub query: String,
    pub headers: Vec<(String, String)>,
}

/// What a handler decided.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Reply {
    /// As `_send` would send it.
    Answer {
        status: u16,
        content_type: &'static str,
        body: Vec<u8>,
    },
    /// A completed archive streamed and removed by the connection task.
    Download {
        path: PathBuf,
        filename: String,
        length: u64,
    },
    /// A case of this route Rust doesn't own (**compatibility**): Rust can't give Python's exact
    /// answer to it yet. The request goes on to Python, unchanged, and the handler has answered
    /// nothing.
    NotOwned,
    /// Rust could not read the record for this at all (**availability**), and Python, which has its
    /// own answer for a failed read, is asked instead. Forwarded as [`Reply::NotOwned`] is.
    Unavailable,
    /// Rust owns this and the record was too busy or too slow to answer it within the asking lane's
    /// patience (`crate::pressure`). Answered `503` with `Retry-After`, and **never forwarded**: a
    /// slow Rust read handed to Python only moves the queue onto Python's one interpreter (owner,
    /// 2026-11-29).
    Busy,
}

pub(crate) use lists::{conversation_projection, conversation_row};
pub(crate) use window::posts_projection;
pub use record::who_knowing;

/// The route with this name, if this build has it.
pub fn find(name: &str) -> Option<&'static Route> {
    ROUTES.iter().find(|route| route.name == name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_list_a_table_is_checked_against_is_the_list_that_can_answer() {
        let answerable: Vec<&str> = ROUTES.iter().map(|route| route.name).collect();
        assert_eq!(answerable, crate::HANDLERS);
    }

    #[test]
    fn an_activation_watches_its_client_and_has_the_fluid_door() {
        assert!(WATCHES_ITS_CLIENT.contains(&crate::front::activate::HANDLER));
        let route = find(crate::front::activate::HANDLER).unwrap();
        assert_eq!(route.door, Door::FluidPost);
        assert_eq!(route.door.grant_wording(), Door::FluidGet.grant_wording());
        assert!(route.door.checks_client());
    }

    #[test]
    fn exports_keep_python_s_pre_client_header_door() {
        for name in ["conversation-export", "turn-export"] {
            let route = find(name).unwrap();
            assert_eq!(route.door, Door::Export);
            assert!(!route.door.checks_client());
            assert_eq!(
                route.door.grant_wording(),
                Some("a worker grant authorises /api/worker and nothing else; what only the owner does is listed by `orient` as owner_only")
            );
        }
    }

    /// FU-3, CR4-2: a grant posted where the path alone is an owner-only act is told that act,
    /// after the door's wording; a grant anywhere else -- the owner's body-dependent routes
    /// included, since the door reads no body -- is told the wording and its pointer alone.
    #[test]
    fn a_grant_at_an_owner_s_route_is_told_the_act_and_elsewhere_the_pointer_alone() {
        let pointer = Door::Api.grant_wording().unwrap();
        assert_eq!(Door::Api.grant_refusal("GET", "/api/pulse").as_deref(), Some(pointer));
        assert_eq!(Door::Api.grant_refusal("POST", "/api/conversations").as_deref(), Some(pointer));
        assert_eq!(Door::Api.grant_refusal("POST", "/api/entries").as_deref(), Some(pointer));
        assert_eq!(Door::Api.grant_refusal("POST", "/api/conversations/c-9f3a/turns").as_deref(), Some(pointer));
        let adopt = Door::Api.grant_refusal("POST", "/api/entries/ent-0123456789ab/adopt").unwrap();
        assert!(adopt.starts_with(&format!("{pointer}. establish, adopt or retire governance: the owner does this (")), "{adopt}");
        assert!(adopt.contains("you may propose with `request_adoption` or `propose_revision`"));
        let magnet = Door::FluidPost.grant_refusal("POST", "/fluid/api/arrangements/home/magnets").unwrap();
        assert!(magnet.ends_with("create a Magnet: the owner does this (the owner's Magnet panel). To have it done, ask the owner with `request_decision`."), "{magnet}");
        assert_eq!(Door::FluidGet.grant_refusal("GET", "/fluid/api/arrangements/home/magnets").as_deref(), Door::FluidGet.grant_wording());
        assert_eq!(Door::Worker.grant_refusal("POST", "/api/worker"), None);
    }

    #[test]
    fn presentation_reads_keep_their_two_python_doors() {
        let presentation = find("presentation").unwrap();
        assert_eq!(presentation.door, Door::Api);
        assert!(presentation.door.checks_client());

        let picture = find("presentation-picture").unwrap();
        assert_eq!(picture.door, Door::PresentationPicture);
        assert!(!picture.door.checks_client());
        assert_eq!(
            picture.door.grant_wording(),
            Some("a worker grant authorises /api/worker and nothing else; what only the owner does is listed by `orient` as owner_only")
        );
    }
}
