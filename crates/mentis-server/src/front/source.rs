//! Body-aware ownership for the Source routes Rust answers: existing, bound filesystem, Git and
//! SQLite collections, new folder drafts, and public-web collections whole (drafts, proposed
//! scopes and revisions, over the optional capability host; its absence is said, never forwarded).
//!
//! Bounded subtrees, synchronous waits and the other shapes remain compatibility cases. Their
//! bodies stay buffered and go to Python unchanged. An unsupported request hands off an ended Rust
//! view, but cannot start Python work beside a running native operation for the same collection.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use mentis_record::{Flow, Param, ReadClass, Value};
use serde_json::{Map, Value as Json};
use tokio::net::TcpStream;

use super::Shared;
use super::answers::{self, Written};
use super::door::read_body;
use super::head::Head;

pub const BODY_MOST: u64 = 65_536;
const ACTOR: &str = "SELECT family FROM entry WHERE id = ?1";
pub const STATEMENTS: [&str; 1] = [ACTOR];

pub enum Ended {
    Answered(Written),
    NotOwned,
    ClientGone,
}

enum Asked {
    Bind {
        collection: String,
        root: std::path::PathBuf,
    },
    Unbind {
        collection: String,
    },
    NewPlan {
        name: String,
        root: std::path::PathBuf,
        scope: crate::source_filesystem::Scope,
        sensitive: BTreeMap<String, String>,
        categories: BTreeMap<String, String>,
    },
    NewWebPlan {
        connector: String,
        name: String,
        include: Option<Vec<String>>,
        exclude: Option<Vec<String>>,
        options: Json,
    },
    Plan {
        collection: String,
        sensitive: BTreeMap<String, String>,
        categories: BTreeMap<String, String>,
        proposed: Option<crate::source_filesystem::Scope>,
        /// The proposed scope as said, which a public-web connector reads itself.
        said: Option<Map<String, Json>>,
        /// The proposed scope's `options` as `json.loads` read them (a Git or SQLite proposal).
        ordered: Option<mentis_record::pyjson::Py>,
    },
    Sweep {
        collection: String,
        plan: String,
        actor: String,
        sensitive: BTreeMap<String, String>,
        categories: BTreeMap<String, String>,
        acknowledge_binding_change: bool,
        revision: Option<crate::source_service::Revision>,
        /// Whether a folder, Git or SQLite collection reads this shape.
        folder_shape: bool,
        /// A revise-and-sweep's scope and reason as said, which a public-web connector reads
        /// itself.
        said: Option<(Map<String, Json>, Option<String>)>,
        /// The revise-and-sweep's `options` as `json.loads` read them (a Git or SQLite revision).
        ordered: Option<mentis_record::pyjson::Py>,
    },
    /// A public-web scope revision recorded without a sweep.
    Revise {
        collection: String,
        actor: String,
        include: Vec<String>,
        exclude: Vec<String>,
        options: Option<Json>,
        because: Option<String>,
    },
    NewSweep {
        draft: String,
        plan: String,
        actor: String,
    },
    /// `POST /api/sources/declare`, its body as sent (`crate::source_declare`).
    Declare(Json),
    Unsupported(Option<String>),
}

fn now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |value| value.as_secs_f64())
}

const DUE_SWEEP_BECAUSE: &str =
    "its Magnet's collection was due on the schedule its configuration sets";

fn not_refreshed(collection: &str, why: impl Into<String>) -> Json {
    serde_json::json!({
        "collection": collection, "refreshed": false, "why": why.into()
    })
}

/// The due runner's only Source hook. It supplies no consent or binding decisions and reuses the
/// ordinary filesystem plan and confirm path exactly once. A missing/non-native connector is clean
/// unavailability for this pass, not a second acquisition implementation.
pub(super) fn scheduled_refresh(
    shared: &Shared,
    collection: &str,
    actor: &str,
    gone: Arc<AtomicBool>,
) -> Json {
    struct DueProgress(Arc<AtomicBool>);
    impl crate::source_filesystem::SurveyProgress for DueProgress {
        fn folder(&self, _relative: &str) {}
        fn read(&self, _bytes: usize) {}
        fn check(&self) -> Result<(), String> {
            (!self.0.load(Ordering::Relaxed))
                .then_some(())
                .ok_or_else(|| {
                    "the scheduled Magnet pass ended before anything was recorded".into()
                })
        }
    }
    if gone.load(Ordering::Relaxed) {
        return not_refreshed(collection, "the scheduled Magnet pass ended");
    }
    if !shared.owner_write.scheduled_allowed() {
        return not_refreshed(collection, "the owner has revoked scheduled activity");
    }
    let record = shared.context.record.as_ref();
    let brain = shared.mirror.brain();
    let connector = match collection_connector(shared, collection) {
        Some(connector) => connector,
        None => return not_refreshed(collection, "not a declared collection"),
    };
    if matches!(connector.as_str(), "web" | "rss-atom" | "web-search") {
        let progress = DueProgress(gone.clone());
        let planned = match crate::source_service::plan_existing_web(
            record,
            brain,
            &shared.source_plans,
            now(),
            collection,
            None,
            Some(&progress),
        ) {
            Ok(planned) => planned,
            Err(why) => return not_refreshed(collection, why.words(&connector)),
        };
        let Some(confirm) = planned.get("confirm").and_then(Json::as_object) else {
            return not_refreshed(collection, "that plan cannot be confirmed");
        };
        if confirm
            .get("acknowledge_binding_change")
            .and_then(Json::as_bool)
            .unwrap_or(false)
        {
            return not_refreshed(
                collection,
                "its binding is new or changed, which only the owner acknowledges",
            );
        }
        let Some(plan) = confirm.get("plan").and_then(Json::as_str) else {
            return not_refreshed(collection, "that plan cannot be confirmed");
        };
        if gone.load(Ordering::Relaxed) {
            return not_refreshed(collection, "the scheduled Magnet pass ended");
        }
        if !shared.owner_write.scheduled_allowed() {
            return not_refreshed(collection, "the owner has revoked scheduled activity");
        }
        let Some(writer) = shared.writer() else {
            return not_refreshed(collection, "the Source writer is unavailable");
        };
        let swept = match crate::source_service::sweep_existing_web_because(
            record,
            &writer,
            brain,
            &shared.source_plans,
            now(),
            collection,
            plan,
            actor,
            Some(crate::magnet_due::DUE_WRITER),
            false,
            None,
            DUE_SWEEP_BECAUSE,
        ) {
            Ok(swept) => swept,
            Err(why) => return not_refreshed(collection, why),
        };
        return serde_json::json!({
            "collection": collection,
            "refreshed": true,
            "sweep": swept.get("act").or_else(|| swept.get("sweep")).cloned().unwrap_or(Json::Null)
        });
    }
    if matches!(connector.as_str(), "git" | "sqlite") {
        let progress = DueProgress(gone.clone());
        let planned = match crate::source_service::plan_existing_local(
            record,
            brain,
            &shared.source_plans,
            now(),
            collection,
            BTreeMap::new(),
            BTreeMap::new(),
            Some(&progress),
            None,
        ) {
            Ok(planned) => planned,
            Err(why) => return not_refreshed(collection, why),
        };
        let Some(confirm) = planned.get("confirm").and_then(Json::as_object) else {
            return not_refreshed(collection, "that plan cannot be confirmed");
        };
        if confirm
            .get("acknowledge_binding_change")
            .and_then(Json::as_bool)
            .unwrap_or(false)
        {
            return not_refreshed(
                collection,
                "its binding is new or changed, which only the owner acknowledges",
            );
        }
        if planned.get("can_confirm").and_then(Json::as_bool) == Some(false) {
            return not_refreshed(collection, "its acquisition consent is incomplete");
        }
        let Some(plan) = confirm.get("plan").and_then(Json::as_str) else {
            return not_refreshed(collection, "that plan cannot be confirmed");
        };
        if gone.load(Ordering::Relaxed) {
            return not_refreshed(collection, "the scheduled Magnet pass ended");
        }
        if !shared.owner_write.scheduled_allowed() {
            return not_refreshed(collection, "the owner has revoked scheduled activity");
        }
        let Some(writer) = shared.writer() else {
            return not_refreshed(collection, "the Source writer is unavailable");
        };
        let swept = match crate::source_service::sweep_existing_local_because(
            record,
            &writer,
            brain,
            &shared.source_plans,
            now(),
            collection,
            plan,
            actor,
            Some(crate::magnet_due::DUE_WRITER),
            BTreeMap::new(),
            BTreeMap::new(),
            false,
            None,
            DUE_SWEEP_BECAUSE,
            None,
        ) {
            Ok(swept) => swept,
            Err(why) => return not_refreshed(collection, why),
        };
        return serde_json::json!({
            "collection": collection,
            "refreshed": true,
            "sweep": swept.get("act").or_else(|| swept.get("sweep")).cloned().unwrap_or(Json::Null)
        });
    }
    if connector != "filesystem" {
        return not_refreshed(
            collection,
            format!("the {connector} Source capability is unavailable"),
        );
    }
    match crate::source_bindings::binding(brain, record.corpus_id(), collection) {
        Ok(Some(_)) => {}
        Ok(None) => return not_refreshed(collection, "not bound on this machine"),
        Err(why) => return not_refreshed(collection, why),
    }
    let planned = match crate::source_service::plan_existing(
        record,
        brain,
        &shared.source_plans,
        now(),
        collection,
        BTreeMap::new(),
        BTreeMap::new(),
        Some(&DueProgress(gone.clone())),
    ) {
        Ok(planned) => planned,
        Err(why) => return not_refreshed(collection, why),
    };
    let Some(confirm) = planned.get("confirm").and_then(Json::as_object) else {
        return not_refreshed(collection, "that plan cannot be confirmed");
    };
    if confirm
        .get("acknowledge_binding_change")
        .and_then(Json::as_bool)
        .unwrap_or(false)
    {
        return not_refreshed(
            collection,
            "its binding is new or changed, which only the owner acknowledges",
        );
    }
    let Some(plan) = confirm.get("plan").and_then(Json::as_str) else {
        return not_refreshed(collection, "that plan cannot be confirmed");
    };
    if gone.load(Ordering::Relaxed) {
        return not_refreshed(collection, "the scheduled Magnet pass ended");
    }
    if !shared.owner_write.scheduled_allowed() {
        return not_refreshed(collection, "the owner has revoked scheduled activity");
    }
    let Some(writer) = shared.writer() else {
        return not_refreshed(collection, "the Source writer is unavailable");
    };
    let swept = match crate::source_service::sweep_existing_because(
        record,
        &writer,
        brain,
        &shared.source_plans,
        now(),
        collection,
        plan,
        actor,
        Some(crate::magnet_due::DUE_WRITER),
        BTreeMap::new(),
        BTreeMap::new(),
        false,
        None,
        DUE_SWEEP_BECAUSE,
    ) {
        Ok(swept) => swept,
        Err(why) => return not_refreshed(collection, why),
    };
    serde_json::json!({
        "collection": collection,
        "refreshed": true,
        "sweep": swept.get("act").or_else(|| swept.get("sweep")).cloned().unwrap_or(Json::Null)
    })
}

fn decisions(value: Option<&Json>) -> Option<BTreeMap<String, String>> {
    match value {
        None | Some(Json::Null) => Some(BTreeMap::new()),
        Some(Json::Object(values)) => values
            .iter()
            .map(|(key, value)| Some((key.clone(), value.as_str()?.to_owned())))
            .collect(),
        _ => None,
    }
}

fn only(fields: &Map<String, Json>, names: &[&str]) -> bool {
    let names = names.iter().copied().collect::<BTreeSet<_>>();
    fields.keys().all(|name| names.contains(name.as_str()))
}

fn patterns(value: Option<&Json>, defaults: &[&str]) -> Option<Vec<String>> {
    let values = match value {
        None | Some(Json::Null) => None,
        Some(Json::Array(values)) => Some(
            values
                .iter()
                .map(|value| value.as_str().map(str::to_owned))
                .collect::<Option<Vec<_>>>()?,
        ),
        _ => return None,
    };
    crate::source_records::patterns(values.as_deref(), defaults).ok()
}

fn scope(value: Option<&Json>) -> Option<Option<crate::source_filesystem::Scope>> {
    let Some(value) = value else {
        return Some(None);
    };
    if value.is_null() {
        return Some(None);
    }
    let fields = value.as_object()?;
    if !only(fields, &["include", "exclude", "options"])
        || fields.get("options").is_some_and(|value| {
            !value.is_null() && value.as_object().is_none_or(|v| !v.is_empty())
        })
    {
        return None;
    }
    Some(Some(crate::source_filesystem::Scope {
        include: patterns(fields.get("include"), &["*"])?,
        exclude: patterns(fields.get("exclude"), &[])?,
    }))
}

/// A list of text, absent or `null` as `None`; `None` outside for anything else.
fn texts(value: Option<&Json>) -> Option<Option<Vec<String>>> {
    match value {
        None | Some(Json::Null) => Some(None),
        Some(Json::Array(values)) => values
            .iter()
            .map(|value| value.as_str().map(str::to_owned))
            .collect::<Option<Vec<_>>>()
            .map(Some),
        _ => None,
    }
}

/// A scope a public-web connector can be asked about: lists of text or `null`, and options that
/// are an object or `null`.
fn web_scope(include: Option<&Json>, exclude: Option<&Json>, options: Option<&Json>) -> bool {
    texts(include).is_some()
        && texts(exclude).is_some()
        && options.is_none_or(|value| value.is_null() || value.is_object())
}

/// A `scope` as said, for a public-web connector: `Some(None)` for none, `None` for a shape it
/// can't be asked about.
fn said_scope(value: Option<&Json>) -> Option<Option<Map<String, Json>>> {
    match value {
        None | Some(Json::Null) => Some(None),
        Some(Json::Object(fields))
            if only(fields, &["include", "exclude", "options"])
                && web_scope(
                    fields.get("include"),
                    fields.get("exclude"),
                    fields.get("options"),
                ) =>
        {
            Some(Some(fields.clone()))
        }
        _ => None,
    }
}

fn actor_of(fields: &Map<String, Json>) -> Option<&str> {
    fields
        .get("by")
        .and_then(Json::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
}

fn asked(path: &str, body: &[u8]) -> Asked {
    let Some(fields) = serde_json::from_slice::<Json>(body)
        .ok()
        .and_then(|value| value.as_object().cloned())
    else {
        return Asked::Unsupported(None);
    };
    let collection = fields
        .get("collection")
        .and_then(Json::as_str)
        .filter(|value| !value.is_empty())
        .map(str::to_owned);
    if path == "/api/sources/declare" {
        return Asked::Declare(Json::Object(fields));
    }
    if path == "/api/sources/bind"
        && only(&fields, &["collection", "root", "remote"])
        && fields.get("remote").is_none_or(Json::is_null)
        && let Some(collection) = collection.clone()
        && let Some(root) = fields
            .get("root")
            .and_then(Json::as_str)
            .filter(|value| !value.is_empty())
    {
        return Asked::Bind {
            collection,
            root: root.into(),
        };
    }
    if path == "/api/sources/unbind"
        && only(&fields, &["collection"])
        && let Some(collection) = collection.clone()
    {
        return Asked::Unbind { collection };
    }
    if path == "/api/sources/plan"
        && only(&fields, &["draft", "wait"])
        && fields
            .get("wait")
            .is_none_or(|value| value.is_null() || value == false)
        && let Some(draft) = fields.get("draft").and_then(Json::as_object)
        && only(
            draft,
            &[
                "connector",
                "name",
                "root",
                "include",
                "exclude",
                "sensitive_decisions",
                "category_decisions",
                "decision_plan",
                "options",
            ],
        )
        && draft
            .get("connector")
            .is_none_or(|value| value.as_str() == Some("filesystem"))
        && draft
            .get("options")
            .is_none_or(|value| value.is_null() || value.as_object().is_some_and(Map::is_empty))
        && draft
            .get("decision_plan")
            .is_none_or(|value| value.is_null() || value.is_string())
        && let Some(name) = draft.get("name").and_then(Json::as_str)
        && let Some(root) = draft.get("root").and_then(Json::as_str)
        && let Some(include) = patterns(draft.get("include"), &["*"])
        && let Some(exclude) = patterns(draft.get("exclude"), &[])
        && let Some(sensitive) = decisions(draft.get("sensitive_decisions"))
        && let Some(categories) = decisions(draft.get("category_decisions"))
    {
        return Asked::NewPlan {
            name: name.into(),
            root: root.into(),
            scope: crate::source_filesystem::Scope { include, exclude },
            sensitive,
            categories,
        };
    }
    if path == "/api/sources/plan"
        && only(&fields, &["draft", "wait"])
        && fields
            .get("wait")
            .is_none_or(|value| value.is_null() || value == false)
        && let Some(draft) = fields.get("draft").and_then(Json::as_object)
        && only(
            draft,
            &["connector", "name", "root", "remote", "include", "exclude", "options"],
        )
        && let Some(connector) = draft
            .get("connector")
            .and_then(Json::as_str)
            .filter(|value| matches!(*value, "web" | "rss-atom" | "web-search"))
        && draft.get("root").is_none_or(Json::is_null)
        && draft.get("remote").is_none_or(Json::is_null)
        && web_scope(draft.get("include"), draft.get("exclude"), draft.get("options"))
        && let Some(name) = draft.get("name").and_then(Json::as_str)
        && let Some(include) = texts(draft.get("include"))
        && let Some(exclude) = texts(draft.get("exclude"))
    {
        return Asked::NewWebPlan {
            connector: connector.into(),
            name: name.into(),
            include,
            exclude,
            options: draft.get("options").cloned().unwrap_or(Json::Null),
        };
    }
    let proposed = scope(fields.get("scope"));
    let said_plan = said_scope(fields.get("scope"));
    if path == "/api/sources/plan"
        && (proposed.is_some() || said_plan.is_some())
        && only(
            &fields,
            &[
                "collection",
                "sensitive_decisions",
                "category_decisions",
                "decision_plan",
                "wait",
                "scope",
            ],
        )
        && fields
            .get("wait")
            .is_none_or(|value| value.is_null() || value == false)
        && fields
            .get("decision_plan")
            .is_none_or(|value| value.is_null() || value.is_string())
        && let Some(collection) = collection.clone()
        && let Some(sensitive) = decisions(fields.get("sensitive_decisions"))
        && let Some(categories) = decisions(fields.get("category_decisions"))
    {
        return Asked::Plan {
            collection,
            sensitive,
            categories,
            proposed: proposed.flatten(),
            said: said_plan.flatten(),
            ordered: loaded(body)
                .and_then(|body| body.get("scope").and_then(|scope| scope.get("options")).cloned()),
        };
    }
    let sweep_fields = [
        "collection",
        "plan",
        "by",
        "sensitive_decisions",
        "category_decisions",
        "acknowledge_binding_change",
        "wait",
    ];
    let revise_fields = [
        "collection",
        "plan",
        "by",
        "sensitive_decisions",
        "category_decisions",
        "acknowledge_binding_change",
        "wait",
        "include",
        "exclude",
        "options",
        "because",
    ];
    if path == "/api/sources/revise-scope"
        && only(
            &fields,
            &[
                "collection", "by", "include", "exclude", "options", "because", "wait",
            ],
        )
        && web_scope(
            fields.get("include"),
            fields.get("exclude"),
            fields.get("options"),
        )
        && fields
            .get("because")
            .is_none_or(|value| value.is_null() || value.is_string())
        && let Some(collection) = collection.clone()
        && let Some(actor) = actor_of(&fields)
        && let Some(include) = texts(fields.get("include"))
        && let Some(exclude) = texts(fields.get("exclude"))
    {
        return Asked::Revise {
            collection,
            actor: actor.into(),
            include: include.unwrap_or_else(|| vec!["*".into()]),
            exclude: exclude.unwrap_or_default(),
            options: fields.get("options").filter(|value| !value.is_null()).cloned(),
            because: fields
                .get("because")
                .and_then(Json::as_str)
                .map(str::to_owned),
        };
    }
    // A revise-and-sweep as a public-web connector reads it: `null` keeps what is in force. A
    // preview's own `confirm` echoes its `scope` back, which Python's route doesn't read.
    let said = (path == "/api/sources/revise-scope"
        && fields
            .keys()
            .all(|name| name == "scope" || revise_fields.contains(&name.as_str()))
        && web_scope(
            fields.get("include"),
            fields.get("exclude"),
            fields.get("options"),
        )
        && fields
            .get("because")
            .is_none_or(|value| value.is_null() || value.is_string()))
    .then(|| {
        let scope = ["include", "exclude", "options"]
            .into_iter()
            .filter_map(|key| Some((key.to_owned(), fields.get(key)?.clone())))
            .collect::<Map<String, Json>>();
        (
            scope,
            fields
                .get("because")
                .and_then(Json::as_str)
                .map(str::to_owned),
        )
    });
    let revision = if path == "/api/sources/sweep" && only(&fields, &sweep_fields) {
        Some(None)
    } else if path == "/api/sources/revise-scope"
        && only(&fields, &revise_fields)
        && fields
            .get("options")
            .is_none_or(|value| value.is_null() || value.as_object().is_some_and(Map::is_empty))
        && fields
            .get("because")
            .is_none_or(|value| value.is_null() || value.is_string())
    {
        patterns(fields.get("include"), &["*"]).and_then(|include| {
            patterns(fields.get("exclude"), &[]).map(|exclude| {
                Some(crate::source_service::Revision {
                    scope: crate::source_filesystem::Scope { include, exclude },
                    because: fields
                        .get("because")
                        .and_then(Json::as_str)
                        .map(str::to_owned),
                })
            })
        })
    } else {
        None
    };
    if (revision.is_some() || said.is_some())
        && fields
            .get("wait")
            .is_none_or(|value| value.is_null() || value == false)
        && fields
            .get("acknowledge_binding_change")
            .is_none_or(|value| value.is_boolean())
        && let Some(collection) = collection.clone()
        && let Some(plan) = fields
            .get("plan")
            .and_then(Json::as_str)
            .filter(|value| !value.is_empty())
        && let Some(actor) = actor_of(&fields)
        && let Some(sensitive) = decisions(fields.get("sensitive_decisions"))
        && let Some(categories) = decisions(fields.get("category_decisions"))
    {
        return Asked::Sweep {
            collection,
            plan: plan.into(),
            actor: actor.into(),
            sensitive,
            categories,
            acknowledge_binding_change: fields
                .get("acknowledge_binding_change")
                .and_then(Json::as_bool)
                .unwrap_or(false),
            // A shape only a public-web connector reads has no folder revision.
            folder_shape: revision.is_some(),
            revision: revision.flatten(),
            said,
            ordered: loaded(body).and_then(|body| body.get("options").cloned()),
        };
    }
    if path == "/api/sources/sweep"
        && only(&fields, &["draft", "plan", "by", "wait"])
        && fields
            .get("wait")
            .is_none_or(|value| value.is_null() || value == false)
        && let Some(draft) = fields
            .get("draft")
            .and_then(Json::as_str)
            .filter(|value| !value.is_empty())
        && let Some(plan) = fields
            .get("plan")
            .and_then(Json::as_str)
            .filter(|value| !value.is_empty())
        && let Some(actor) = fields
            .get("by")
            .and_then(Json::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
    {
        return Asked::NewSweep {
            draft: draft.into(),
            plan: plan.into(),
            actor: actor.into(),
        };
    }
    Asked::Unsupported(collection)
}

fn collection_connector(shared: &Shared, collection: &str) -> Option<String> {
    let mut read = shared
        .context
        .record
        .read_scope(ReadClass::Connector)
        .ok()?;
    let declaration = crate::source_records::declaration(&mut *read, collection).ok()?;
    declaration?
        .detail
        .get("connector")
        .and_then(Json::as_str)
        .map(str::to_owned)
}

fn actor_exists(shared: &Shared, actor: &str) -> Option<bool> {
    let mut read = shared
        .context
        .record
        .read_scope(ReadClass::Connector)
        .ok()?;
    let mut exists = false;
    read.query(ACTOR, &[Param::Text(actor)], &mut |row| {
        exists = matches!(row.value(0)?, Value::Text(_));
        Ok(Flow::Stop)
    })
    .ok()?;
    Some(exists)
}

fn refusal(detail: &str, client_closes: bool) -> Written {
    answers::send_json(
        200,
        &crate::source_declare::refusal(detail).dumps(),
        false,
        client_closes,
    )
}

fn answer(value: Json, client_closes: bool) -> Ended {
    Ended::Answered(answers::send_json(
        200,
        &value.to_string(),
        false,
        client_closes,
    ))
}

fn failure(progress: &crate::source_runs::Progress, detail: String) -> crate::source_runs::Failure {
    progress
        .check()
        .err()
        .unwrap_or(crate::source_runs::Failure::Refused(detail))
}

fn handoff(shared: &Shared, collection: Option<&str>, client_closes: bool) -> Ended {
    let Some(collection) = collection else {
        return Ended::NotOwned;
    };
    match shared
        .source_runs
        .handoff(shared.context.record.corpus_id(), collection)
    {
        Ok(()) => Ended::NotOwned,
        Err(detail) => Ended::Answered(refusal(&detail, client_closes)),
    }
}

fn run_key<'a>(path: &'a str, suffix: &str) -> Option<&'a str> {
    path.strip_prefix("/api/sources/")?
        .strip_suffix(suffix)
        .filter(|key| !key.is_empty() && !key.contains('/'))
}

pub fn get_run(shared: &Shared, path: &str, client_closes: bool) -> Ended {
    let Some(key) = run_key(path, "/run") else {
        return Ended::NotOwned;
    };
    // A run nobody here started is Python's to say while it stands behind the front, and none
    // without it.
    let run = shared
        .source_runs
        .get(shared.context.record.corpus_id(), key);
    if run.is_none() && python_sources(shared) {
        return Ended::NotOwned;
    }
    match crate::source_reads::run_said(run.as_ref()) {
        Some(body) => Ended::Answered(answers::send_json(
            200,
            &String::from_utf8_lossy(&body),
            false,
            client_closes,
        )),
        None => Ended::NotOwned,
    }
}

/// Whether Python's Source host stands behind this front: the table hands it the picker (and every
/// Source shape this front doesn't own). The no-Python table declares that capability unavailable.
/// A Git repository bound by its address without the optional Sources service: its mirror is
/// made, fetched and released only there.
const GIT_BY_ADDRESS_UNAVAILABLE: &str = "the optional git capability is unavailable: a \
    repository bound by its address is mirrored by the optional Sources service, which is not \
    running here";

fn python_sources(shared: &Shared) -> bool {
    matches!(
        shared.table.current().decide("POST", "/api/sources/pick"),
        crate::route_table::Decision::Python { .. }
    )
}

/// `/api/sources/<name>` reads `_routes` answers before a collection's row, none of them a row.
const NOT_A_COLLECTION: [&str; 8] = [
    "folders",
    "compare",
    "search",
    "provenance",
    "page",
    "cite",
    "rendered",
    "record",
];

/// `GET /api/sources` and `GET /api/sources/<c>` (`_rows_of`, `_row`): the record's overview with
/// this machine's bindings, the run registry and the extraction memory. With Python behind the
/// front, a collection with no run here may have one there, and the picker is Python's to judge:
/// those forward. Without it, the picker is unavailable in the capability's words and a run
/// nobody here started is none.
pub async fn get_overview(shared: &Shared, path: &str, client_closes: bool) -> Ended {
    let python = python_sources(shared);
    let given = match path.strip_prefix("/api/sources") {
        Some("") => None,
        Some(rest) => match rest.strip_prefix('/') {
            Some(given) if !given.is_empty() && !given.contains('/') => Some(given.to_owned()),
            _ => return Ended::NotOwned,
        },
        None => return Ended::NotOwned,
    };
    if let Some(given) = &given
        && NOT_A_COLLECTION.contains(&given.as_str())
    {
        // Not a row: item 5's reads, Python's while it stands behind the front.
        return if python {
            Ended::NotOwned
        } else {
            Ended::Answered(answers::capability_unavailable(
                "python-capability-host-api",
                false,
            ))
        };
    }
    if python && given.is_none() {
        return Ended::NotOwned;
    }
    let context = shared.context.clone();
    let runs = shared.source_runs.clone();
    let brain = shared.mirror.brain().to_path_buf();
    let read = tokio::task::spawn_blocking(move || {
        let corpus = context.record.corpus_id().to_owned();
        let run = |collection: &str| match runs.get(&corpus, collection) {
            Some(view) => Some(Some(view)),
            None if python => None,
            None => Some(None),
        };
        let live = crate::source_reads::Live {
            brain: &brain,
            corpus: &corpus,
            run: &run,
        };
        match given {
            Some(given) => {
                crate::source_reads::collection_row(&*context.record, &context.window, &live, &given)
            }
            None => {
                let picker = mentis_ops::stored::Stored::of(&serde_json::json!({
                    "available": false,
                    "why_not": "The Windows picker is unavailable in this installation: the \
                                python-capability-host-api capability is not packaged.",
                }));
                crate::source_reads::collection_list(&*context.record, &context.window, &live, picker)
            }
        }
    })
    .await;
    match read {
        Ok(crate::worker_reads::Read::Body(body)) => Ended::Answered(answers::send_json(
            200,
            &String::from_utf8_lossy(&body),
            false,
            client_closes,
        )),
        Ok(crate::worker_reads::Read::Busy) => {
            Ended::Answered(answers::busy_reading(super::flights::RETRY_AFTER_S))
        }
        _ => Ended::NotOwned,
    }
}

#[allow(clippy::too_many_arguments)]
pub async fn cancel(
    client: &mut TcpStream,
    head: &Head,
    target: &str,
    path: &str,
    buffer: &mut Vec<u8>,
    still_unread: &mut bool,
    shared: &Shared,
    client_closes: bool,
) -> Ended {
    let Some(key) = run_key(path, "/run/cancel") else {
        return Ended::NotOwned;
    };
    if target != path
        || !head.has_value("Content-Length")
        || head.content_length() == 0
        || head.content_length() > BODY_MOST
        || head
            .get("Content-Type")
            .and_then(|value| value.split(';').next())
            .is_none_or(|value| !value.trim().eq_ignore_ascii_case("application/json"))
    {
        return Ended::NotOwned;
    }
    let length = head.content_length() as usize;
    if !read_body(client, buffer, length).await {
        return Ended::ClientGone;
    }
    if !serde_json::from_slice::<Json>(&buffer[..length])
        .ok()
        .is_some_and(|value| value.as_object().is_some_and(Map::is_empty))
    {
        return Ended::NotOwned;
    }
    if shared
        .source_runs
        .get(shared.context.record.corpus_id(), key)
        .is_none()
    {
        return Ended::NotOwned;
    }
    buffer.drain(..length);
    *still_unread = false;
    answer(
        shared
            .source_runs
            .cancel(shared.context.record.corpus_id(), key),
        client_closes,
    )
}

/// Inspect without draining; a compatibility case can therefore be forwarded byte for byte.
#[allow(clippy::too_many_arguments)]
pub async fn post(
    client: &mut TcpStream,
    head: &Head,
    target: &str,
    path: &str,
    buffer: &mut Vec<u8>,
    still_unread: &mut bool,
    shared: &Shared,
    client_closes: bool,
) -> Ended {
    if target != path
        || !head.has_value("Content-Length")
        || head.content_length() == 0
        || head.content_length() > BODY_MOST
        || head
            .get("Content-Type")
            .and_then(|value| value.split(';').next())
            .is_none_or(|value| !value.trim().eq_ignore_ascii_case("application/json"))
    {
        return Ended::NotOwned;
    }
    let length = head.content_length() as usize;
    if !read_body(client, buffer, length).await {
        return Ended::ClientGone;
    }
    // What Python's bind and unbind refuse before any binding is touched is said here, in its
    // words, whatever shape the rest of the body has.
    if matches!(path, "/api/sources/bind" | "/api/sources/unbind")
        && let Some(fields) = serde_json::from_slice::<Json>(&buffer[..length])
            .ok()
            .and_then(|value| value.as_object().cloned())
    {
        let connector_of = |collection: &str| -> Result<Option<String>, ()> {
            let mut read = shared
                .context
                .record
                .read_scope(ReadClass::Connector)
                .map_err(|_| ())?;
            match crate::source_records::declaration(&mut *read, collection).map_err(|_| ())? {
                None => Ok(None),
                Some(declaration) => match declaration.detail.get("connector") {
                    Some(Json::String(connector)) if !connector.is_empty() => {
                        Ok(Some(connector.clone()))
                    }
                    _ => Err(()),
                },
            }
        };
        match crate::source_declare::binding_refusal(
            path == "/api/sources/unbind",
            &fields,
            &connector_of,
        ) {
            Ok(Some(said)) => {
                buffer.drain(..length);
                *still_unread = false;
                return Ended::Answered(answers::send_json(
                    200,
                    &said.dumps(),
                    false,
                    client_closes,
                ));
            }
            Ok(None) => {}
            Err(_) => return Ended::NotOwned,
        }
    }
    // A Git repository by its address (`git.Connector.bind`/`unbind` with a `remote`): `_either`
    // is Python's to say first; the mirror itself is the optional Sources service's, so without
    // it the capability's absence is said rather than forwarded to nobody.
    if matches!(path, "/api/sources/bind" | "/api/sources/unbind")
        && let Some(fields) = serde_json::from_slice::<Json>(&buffer[..length])
            .ok()
            .and_then(|value| value.as_object().cloned())
        && let Some(collection) = fields.get("collection").and_then(Json::as_str)
        && collection_connector(shared, collection).as_deref() == Some("git")
    {
        let given = |key: &str| fields.get(key).is_some_and(|value| !value.is_null());
        let by_address = if path == "/api/sources/bind" {
            given("remote")
        } else {
            crate::source_bindings::binding(
                shared.mirror.brain(),
                shared.context.record.corpus_id(),
                collection,
            )
            .ok()
            .flatten()
            .is_some_and(|value| value.get("remote").is_some_and(|value| !value.is_null()))
        };
        let said = if path == "/api/sources/bind" && given("root") && given("remote") {
            Some(
                "a repository is bound by a folder on this machine or by its address, not both"
                    .to_owned(),
            )
        } else if by_address && !python_sources(shared) {
            Some(GIT_BY_ADDRESS_UNAVAILABLE.to_owned())
        } else {
            None
        };
        if let Some(said) = said {
            buffer.drain(..length);
            *still_unread = false;
            return Ended::Answered(refusal(&said, client_closes));
        }
    }
    // Python runs `_malformed` before dispatching every Sources POST. Keep the body unread if an
    // exact size-bound case still belongs to Python.
    if matches!(path, "/api/sources/plan" | "/api/sources/sweep" | "/api/sources/revise-scope")
    {
        let malformed = serde_json::from_slice::<Json>(&buffer[..length])
            .ok()
            .and_then(|value| value.as_object().cloned())
            .map(|fields| {
                if path == "/api/sources/plan" {
                    crate::source_declare::malformed_plan(&fields)
                } else {
                    crate::source_declare::malformed(&fields)
                }
            });
        if let Some(malformed) = malformed {
            match malformed {
                Ok(Some(why)) => {
                    buffer.drain(..length);
                    *still_unread = false;
                    return Ended::Answered(refusal(&why, client_closes));
                }
                Ok(None) => {}
                Err(_) => return Ended::NotOwned,
            }
        }
    }
    let asked = asked(path, &buffer[..length]);
    let corpus = shared.context.record.corpus_id().to_owned();
    let mut declared = None;
    let mut revising = None;
    match &asked {
        Asked::Declare(body) => {
            let ordered = ordered_options(&buffer[..length]);
            let checked = crate::source_declare::check_ordered(
                body,
                ordered.as_ref(),
                &|who| actor_exists(shared, who),
            );
            if let crate::source_declare::Checked::Forward(_) = checked {
                return Ended::NotOwned;
            }
            declared = Some(checked);
        }
        Asked::Bind { collection, .. } => {
            if !collection_connector(shared, collection)
                .as_deref()
                .is_some_and(|value| matches!(value, "filesystem" | "git" | "sqlite"))
            {
                return handoff(shared, Some(collection), client_closes);
            }
        }
        Asked::Unbind { collection } => {
            let connector = collection_connector(shared, collection);
            let remote = crate::source_bindings::binding(
                shared.mirror.brain(),
                shared.context.record.corpus_id(),
                collection,
            )
            .ok()
            .flatten()
            .is_some_and(|value| value.get("remote").is_some_and(|value| !value.is_null()));
            if remote
                || !connector
                    .as_deref()
                    .is_some_and(|value| matches!(value, "filesystem" | "git" | "sqlite"))
            {
                return handoff(shared, Some(collection), client_closes);
            }
        }
        Asked::Unsupported(collection) => {
            return handoff(shared, collection.as_deref(), client_closes);
        }
        Asked::Plan {
            collection,
            sensitive,
            categories,
            proposed,
            said,
            ..
        } => {
            // Whether the said scope is one a folder reads: none, or one with no options.
            let folder_shape = said.is_none() || proposed.is_some();
            let connector = collection_connector(shared, collection);
            // `registry._scope_options`: a proposed scope's options named as the connector
            // declares them, refused at once, before any run.
            if let Some(connector @ ("git" | "sqlite")) = connector.as_deref()
                && let Some(refused) = scope_options_refused(connector, said.as_ref())
            {
                buffer.drain(..length);
                *still_unread = false;
                return Ended::Answered(refusal(&refused, client_closes));
            }
            let owned = match connector.as_deref() {
                Some("filesystem") => folder_shape,
                // Planned as in force, or under a proposed scope `_proposed` checks in the run.
                Some("git" | "sqlite") => true,
                Some("web" | "rss-atom" | "web-search") => {
                    sensitive.is_empty() && categories.is_empty()
                }
                _ => false,
            };
            if !owned {
                return handoff(shared, Some(collection), client_closes);
            }
        }
        Asked::Sweep {
            collection,
            actor,
            sensitive,
            categories,
            revision,
            folder_shape,
            said,
            ..
        } => {
            let connector = collection_connector(shared, collection);
            if let Some(connector @ ("git" | "sqlite")) = connector.as_deref()
                && let Some(refused) =
                    scope_options_refused(connector, said.as_ref().map(|(scope, _)| scope))
            {
                buffer.drain(..length);
                *still_unread = false;
                return Ended::Answered(refusal(&refused, client_closes));
            }
            let owned = match connector.as_deref() {
                Some("filesystem") => *folder_shape,
                Some("git" | "sqlite") => {
                    (*folder_shape && revision.is_none()) || said.is_some()
                }
                Some("web" | "rss-atom" | "web-search") => {
                    sensitive.is_empty()
                        && categories.is_empty()
                        && (said.is_some() || revision.is_none())
                }
                _ => false,
            };
            if !owned {
                return handoff(shared, Some(collection), client_closes);
            }
            if actor_exists(shared, actor) != Some(true) {
                return Ended::NotOwned;
            }
        }
        Asked::Revise {
            collection,
            actor,
            include,
            exclude,
            options,
            ..
        } => {
            // A folder's or a repository's revision is checked here (patterns, then options); a
            // public-web scope is checked by its host.
            let connector = collection_connector(shared, collection);
            if !connector.as_deref().is_some_and(|value| {
                matches!(
                    value,
                    "web" | "rss-atom" | "web-search" | "filesystem" | "git" | "sqlite"
                )
            }) {
                return handoff(shared, Some(collection), client_closes);
            }
            if actor_exists(shared, actor) != Some(true) {
                return Ended::NotOwned;
            }
            if let Some(connector @ ("filesystem" | "git" | "sqlite")) = connector.as_deref() {
                let ordered = ordered_options(&buffer[..length]);
                match revision_checked(
                    shared.context.record.as_ref(),
                    connector,
                    collection,
                    include,
                    exclude,
                    options.as_ref(),
                    ordered.as_ref(),
                ) {
                    Ok(checked) => revising = Some(checked),
                    Err(_) => return Ended::NotOwned,
                }
            }
        }
        Asked::NewSweep { actor, .. } if actor_exists(shared, actor) != Some(true) => {
            return Ended::NotOwned;
        }
        _ => {}
    }
    if let Asked::Sweep {
        collection, plan, ..
    } = &asked
        && shared
            .source_plans
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .candidate(now(), &corpus, plan)
            .is_err()
    {
        return handoff(shared, Some(collection), client_closes);
    }
    if let Asked::NewSweep { draft, plan, .. } = &asked
        && shared
            .source_plans
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .candidate(now(), &corpus, plan)
            .is_err()
    {
        return handoff(shared, Some(draft), client_closes);
    }
    let writer = match &asked {
        Asked::Sweep { .. } | Asked::NewSweep { .. } | Asked::Revise { .. } => match shared.writer() {
            Some(writer) => Some(writer),
            None => return Ended::NotOwned,
        },
        Asked::Declare(_)
            if matches!(declared, Some(crate::source_declare::Checked::Declare(_))) =>
        {
            match shared.writer() {
                Some(writer) => Some(writer),
                None => return Ended::NotOwned,
            }
        }
        _ => None,
    };
    buffer.drain(..length);
    *still_unread = false;
    match asked {
        Asked::Bind { collection, root } => {
            let connector = collection_connector(shared, &collection)
                .expect("an owned Source binding has a declared connector");
            let kind = if connector == "sqlite" {
                crate::source_bindings::Kind::File
            } else {
                crate::source_bindings::Kind::Folder
            };
            if connector == "git" {
                let checked =
                    match crate::source_bindings::checked_folder(shared.mirror.brain(), &root) {
                        Ok(root) => root,
                        Err(detail) => return Ended::Answered(refusal(&detail, client_closes)),
                    };
                let Some(root) = checked.to_str() else {
                    return Ended::Answered(refusal(
                        "the repository path is not Unicode",
                        client_closes,
                    ));
                };
                match crate::capability_host::source_git_check(root) {
                    crate::capability_host::Answer::Available(value)
                        if value.get("outcome").and_then(Json::as_str) == Some("checked") => {}
                    crate::capability_host::Answer::Available(value) => {
                        return Ended::Answered(refusal(
                            value
                                .get("why")
                                .and_then(Json::as_str)
                                .unwrap_or("the Git repository was refused"),
                            client_closes,
                        ));
                    }
                    crate::capability_host::Answer::Unavailable(detail) => {
                        return Ended::Answered(refusal(
                            &format!("the optional git capability is unavailable: {detail}"),
                            client_closes,
                        ));
                    }
                }
            }
            match crate::source_bindings::bind(
                shared.mirror.brain(),
                shared.context.record.corpus_id(),
                &collection,
                &connector,
                &root,
                kind,
                Some("unattributed-local-request"),
                None,
            ) {
                Ok(value) => answer(value, client_closes),
                Err(detail) => Ended::Answered(refusal(&detail, client_closes)),
            }
        }
        Asked::Unbind { collection } => match crate::source_bindings::unbind(
            shared.mirror.brain(),
            shared.context.record.corpus_id(),
            &collection,
            Some("unattributed-local-request"),
        ) {
            Ok(value) => answer(value, client_closes),
            Err(detail) => Ended::Answered(refusal(&detail, client_closes)),
        },
        Asked::NewPlan {
            name,
            root,
            scope,
            sensitive,
            categories,
        } => {
            let record = shared.context.record.clone();
            let brain = shared.mirror.brain().to_path_buf();
            let plans = shared.source_plans.clone();
            let key = format!(
                "new-{}",
                match crate::mars::links::random_hex(6) {
                    Ok(value) => value,
                    Err(detail) => return Ended::Answered(refusal(&detail, client_closes)),
                }
            );
            match shared.source_runs.start(
                &corpus,
                &key,
                "preview",
                Some("unattributed-local-request"),
                move |progress| {
                    crate::source_service::plan_new(
                        record.as_ref(),
                        &brain,
                        &plans,
                        now(),
                        &name,
                        &root,
                        scope,
                        sensitive,
                        categories,
                        Some(&progress),
                    )
                    .map_err(|detail| failure(&progress, detail))
                },
            ) {
                Ok(view) => answer(view, client_closes),
                Err(detail) => Ended::Answered(refusal(&detail, client_closes)),
            }
        }
        Asked::NewWebPlan {
            connector,
            name,
            include,
            exclude,
            options,
        } => {
            let record = shared.context.record.clone();
            let brain = shared.mirror.brain().to_path_buf();
            let plans = shared.source_plans.clone();
            let key = format!(
                "new-{}",
                match crate::mars::links::random_hex(6) {
                    Ok(value) => value,
                    Err(detail) => return Ended::Answered(refusal(&detail, client_closes)),
                }
            );
            match shared.source_runs.start(
                &corpus,
                &key,
                "preview",
                Some("unattributed-local-request"),
                move |progress| {
                    crate::source_service::preview_new_web(
                        record.as_ref(),
                        &brain,
                        &plans,
                        now(),
                        &connector,
                        &name,
                        include.as_deref(),
                        exclude.as_deref(),
                        &options,
                        Some(&progress),
                    )
                    .map_err(|why| failure(&progress, why.words(&connector)))
                },
            ) {
                Ok(view) => answer(view, client_closes),
                Err(detail) => Ended::Answered(refusal(&detail, client_closes)),
            }
        }
        Asked::Revise {
            collection,
            actor,
            include,
            exclude,
            options,
            because,
        } => {
            let connector = collection_connector(shared, &collection)
                .expect("an owned Source revision has a declared connector");
            let writer = writer.expect("a revision acquired its writer before taking the body");
            if let Some(checked) = revising {
                let checked = match checked {
                    Ok(checked) => checked,
                    Err(detail) => return Ended::Answered(refusal(&detail, client_closes)),
                };
                let record = shared.context.record.clone();
                let revised = tokio::task::spawn_blocking(move || {
                    revise_plain(
                        record.as_ref(),
                        &writer,
                        &collection,
                        &actor,
                        checked,
                        because.as_deref(),
                    )
                })
                .await;
                return match revised {
                    Ok(Ok(said)) => Ended::Answered(answers::send_json(
                        200,
                        &said.dumps(),
                        false,
                        client_closes,
                    )),
                    Ok(Err(detail)) => Ended::Answered(refusal(&detail, client_closes)),
                    Err(_) => Ended::Answered(refusal(
                        "the revision stopped before it was recorded",
                        client_closes,
                    )),
                };
            }
            let record = shared.context.record.clone();
            let brain = shared.mirror.brain().to_path_buf();
            let revised = tokio::task::spawn_blocking(move || {
                let revision = crate::source_service::confirm_web_revision(
                    record.as_ref(),
                    &collection,
                    &include,
                    &exclude,
                    options.as_ref(),
                    because.as_deref(),
                )
                .map_err(|why| why.words(&connector))?;
                writer
                    .run(move |tx| {
                        crate::source_service::commit_web_revision(
                            tx,
                            &revision,
                            crate::source_service::Writing {
                                brain: &brain,
                                now: now(),
                                actor: &actor,
                                written_by: Some("unattributed-local-request"),
                                stamp: &crate::source_records::unstamped,
                            },
                        )
                    })
                    .map_err(|error| error.to_string())
            })
            .await;
            match revised {
                Ok(Ok(value)) => answer(value, client_closes),
                Ok(Err(detail)) => Ended::Answered(refusal(&detail, client_closes)),
                Err(_) => Ended::Answered(refusal(
                    "the Source revision stopped before it answered",
                    client_closes,
                )),
            }
        }
        Asked::Plan {
            collection,
            sensitive,
            categories,
            proposed,
            said,
            ordered,
        } => {
            let connector = collection_connector(shared, &collection)
                .expect("an owned Source plan has a declared connector");
            let record = shared.context.record.clone();
            let brain = shared.mirror.brain().to_path_buf();
            let plans = shared.source_plans.clone();
            let key = collection.clone();
            match shared.source_runs.start(
                &corpus,
                &key,
                "plan",
                Some("unattributed-local-request"),
                move |progress| {
                    if connector == "filesystem" {
                        crate::source_service::plan_existing_with_scope(
                            record.as_ref(),
                            &brain,
                            &plans,
                            now(),
                            &collection,
                            sensitive,
                            categories,
                            Some(&progress),
                            proposed,
                        )
                    } else if matches!(connector.as_str(), "git" | "sqlite") {
                        // `_proposed`, in the run as Python checks it.
                        match said
                            .as_ref()
                            .map(|said| {
                                local_proposed(
                                    record.as_ref(),
                                    &connector,
                                    &collection,
                                    said,
                                    ordered.as_ref(),
                                )
                            })
                            .transpose()
                        {
                            Ok(proposed) => crate::source_service::plan_existing_local(
                                record.as_ref(),
                                &brain,
                                &plans,
                                now(),
                                &collection,
                                sensitive,
                                categories,
                                Some(&progress),
                                proposed,
                            ),
                            Err(why) => Err(why),
                        }
                    } else {
                        crate::source_service::plan_existing_web(
                            record.as_ref(),
                            &brain,
                            &plans,
                            now(),
                            &collection,
                            said.as_ref(),
                            Some(&progress),
                        )
                        .map_err(|why| why.words(&connector))
                    }
                    .map_err(|detail| failure(&progress, detail))
                },
            ) {
                Ok(view) => answer(view, client_closes),
                Err(detail) => Ended::Answered(refusal(&detail, client_closes)),
            }
        }
        Asked::Sweep {
            collection,
            plan,
            actor,
            sensitive,
            categories,
            acknowledge_binding_change,
            revision,
            folder_shape: _,
            said,
            ordered,
        } => {
            let connector = collection_connector(shared, &collection)
                .expect("an owned Source sweep has a declared connector");
            let writer = writer.expect("a sweep acquired its writer before taking the body");
            let record = shared.context.record.clone();
            let brain = shared.mirror.brain().to_path_buf();
            let plans = shared.source_plans.clone();
            let key = collection.clone();
            match shared.source_runs.start(
                &corpus,
                &key,
                "sweep",
                Some("unattributed-local-request"),
                move |progress| {
                    if connector == "filesystem" {
                        crate::source_service::sweep_existing_with_revision(
                            record.as_ref(),
                            &writer,
                            &brain,
                            &plans,
                            now(),
                            &collection,
                            &plan,
                            &actor,
                            Some("unattributed-local-request"),
                            sensitive,
                            categories,
                            acknowledge_binding_change,
                            Some(&progress),
                            revision,
                        )
                    } else if matches!(connector.as_str(), "git" | "sqlite") {
                        // A revise-and-sweep: `_proposed` of the scope said, as its preview had it.
                        match said
                            .as_ref()
                            .map(|(scope, because)| {
                                local_proposed(
                                    record.as_ref(),
                                    &connector,
                                    &collection,
                                    scope,
                                    ordered.as_ref(),
                                )
                                .map(|scope| crate::source_service::LocalRevision {
                                    scope,
                                    because: because.clone(),
                                })
                            })
                            .transpose()
                        {
                            Ok(revision) => crate::source_service::sweep_existing_local_because(
                                record.as_ref(),
                                &writer,
                                &brain,
                                &plans,
                                now(),
                                &collection,
                                &plan,
                                &actor,
                                Some("unattributed-local-request"),
                                sensitive,
                                categories,
                                acknowledge_binding_change,
                                Some(&progress),
                                "a confirmed Bulk Source sweep",
                                revision,
                            ),
                            Err(why) => Err(why),
                        }
                    } else {
                        crate::source_service::sweep_web(
                            record.as_ref(),
                            &writer,
                            &brain,
                            &plans,
                            now(),
                            &collection,
                            &plan,
                            &actor,
                            Some("unattributed-local-request"),
                            acknowledge_binding_change,
                            Some(&progress),
                            crate::source_service::SWEEP_BECAUSE,
                            said.as_ref().map(|(scope, _)| scope),
                            said.as_ref().and_then(|(_, because)| because.as_deref()),
                        )
                        .map_err(|why| why.words(&connector))
                    }
                    .map_err(|detail| failure(&progress, detail))
                },
            ) {
                Ok(view) => answer(view, client_closes),
                Err(detail) => Ended::Answered(refusal(&detail, client_closes)),
            }
        }
        Asked::NewSweep { draft, plan, actor } => {
            let writer = writer.expect("a sweep acquired its writer before taking the body");
            let record = shared.context.record.clone();
            let brain = shared.mirror.brain().to_path_buf();
            let plans = shared.source_plans.clone();
            let key = draft.clone();
            match shared.source_runs.start(
                &corpus,
                &key,
                "sweep",
                Some("unattributed-local-request"),
                move |progress| {
                    let web = plans
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .draft_connector(now(), record.corpus_id(), &draft)
                        .is_some();
                    if web {
                        return crate::source_service::acquire_new_web(
                            record.as_ref(),
                            &writer,
                            &brain,
                            &plans,
                            now(),
                            &draft,
                            &plan,
                            &actor,
                            Some("unattributed-local-request"),
                            Some(&progress),
                        )
                        .map_err(|why| failure(&progress, why.words("public-web")));
                    }
                    crate::source_service::acquire_new(
                        record.as_ref(),
                        &writer,
                        &brain,
                        &plans,
                        now(),
                        &draft,
                        &plan,
                        &actor,
                        Some("unattributed-local-request"),
                        Some(&progress),
                    )
                    .map_err(|detail| failure(&progress, detail))
                },
            ) {
                Ok(view) => answer(view, client_closes),
                Err(detail) => Ended::Answered(refusal(&detail, client_closes)),
            }
        }
        Asked::Declare(_) => {
            let declaration = match declared {
                Some(crate::source_declare::Checked::Declare(declaration)) => declaration,
                Some(crate::source_declare::Checked::Said(said)) => {
                    return Ended::Answered(answers::send_json(
                        200,
                        &said.dumps(),
                        false,
                        client_closes,
                    ));
                }
                _ => return Ended::NotOwned,
            };
            let writer = writer.expect("a declaration acquired its writer before taking the body");
            let declared = tokio::task::spawn_blocking(move || declare(writer, declaration)).await;
            match declared {
                Ok(Ok(said)) => Ended::Answered(answers::send_json(
                    200,
                    &said.dumps(),
                    false,
                    client_closes,
                )),
                Ok(Err(detail)) => Ended::Answered(refusal(&detail, client_closes)),
                Err(_) => Ended::Answered(refusal(
                    "the declaration stopped before it was recorded",
                    client_closes,
                )),
            }
        }
        Asked::Unsupported(_) => Ended::NotOwned,
    }
}

/// What `Sources.revise_scope` checks of a folder or a Git collection before it records, in its
/// order: the patterns, `registry._options`, then the connector's own `checked_options` over the
/// options in force (Git's). `Ok(Err)` is its refusal; `Err` a value only Python would word.
type Revising = Result<PlainRevision, String>;

struct PlainRevision {
    include: Vec<String>,
    exclude: Vec<String>,
    /// `None` keeps the options in force (`record_revision(options=None)`).
    options: Option<Map<String, Json>>,
}

/// The body's `options` as `json.loads` made them: keys in the order sent, a repeated key at its
/// first place with its last value.
fn ordered_options(body: &[u8]) -> Option<mentis_record::pyjson::Py> {
    loaded(body)?.get("options").cloned()
}

/// The body as `json.loads` made it.
fn loaded(body: &[u8]) -> Option<mentis_record::pyjson::Py> {
    mentis_record::pyjson::loads(std::str::from_utf8(body).ok()?)
}

/// `registry._scope_options(collection, scope)`: a proposed scope's `options`, where given, named
/// as the connector's descriptor declares them. Its refusal, or `None`.
fn scope_options_refused(connector: &str, said: Option<&Map<String, Json>>) -> Option<String> {
    let options = said?.get("options").filter(|value| !value.is_null())?;
    let described = crate::source_declare::descriptor(connector)?;
    match crate::source_declare::registry_options(&described, options.as_object()) {
        Ok(Err(why)) => Some(why),
        _ => None,
    }
}

/// `git._proposed` / `relational.proposed` of a scope said for an existing Git or SQLite
/// collection: its patterns (each defaulting to the one in force) and its options checked over
/// the ones in force, or the refusal in the connector's words.
fn local_proposed(
    record: &dyn mentis_record::RecordReader,
    connector: &str,
    collection: &str,
    said: &Map<String, Json>,
    ordered: Option<&mentis_record::pyjson::Py>,
) -> Result<crate::source_service::LocalScope, String> {
    const UNREAD: &str = "the record could not be read";
    let mut read = record
        .read_scope(ReadClass::Connector)
        .map_err(|_| UNREAD.to_owned())?;
    let effective = crate::source_records::effective_scope(&mut *read, collection)
        .map_err(|_| UNREAD.to_owned())?
        .ok_or_else(|| format!("{collection:?} has no effective scope"))?;
    drop(read);
    let given = |key: &str| -> Option<Vec<String>> {
        said.get(key)
            .filter(|value| !value.is_null())
            .and_then(Json::as_array)
            .map(|items| items.iter().filter_map(Json::as_str).map(str::to_owned).collect())
    };
    let include = crate::source_records::patterns(
        Some(given("include").as_deref().unwrap_or(&effective.include)),
        &[],
    )?;
    let exclude = crate::source_records::patterns(
        Some(given("exclude").as_deref().unwrap_or(&effective.exclude)),
        &[],
    )?;
    let options_given = said.get("options").filter(|value| !value.is_null());
    let options = match connector {
        "git" => match crate::source_declare::git_options(
            options_given.and_then(Json::as_object),
            Some(&effective.options),
        ) {
            Ok(Ok(checked)) => checked,
            Ok(Err(why)) => return Err(why),
            Err(why) => return Err(format!("this scope's options can't be checked here: {why}")),
        },
        _ => {
            let base = mentis_record::pyjson::loads(&Json::Object(effective.options.clone()).to_string());
            let given = options_given.map(|value| {
                ordered
                    .cloned()
                    .unwrap_or_else(|| {
                        mentis_record::pyjson::loads(&value.to_string())
                            .unwrap_or(mentis_record::pyjson::Py::None)
                    })
            });
            match crate::source_relational::checked_options(given.as_ref(), base.as_ref()) {
                Ok(Ok(checked)) => checked,
                Ok(Err(why)) => return Err(why),
                Err(why) => return Err(format!("this scope's options can't be checked here: {why}")),
            }
        }
    };
    let options = serde_json::from_str::<Json>(&options.dumps())
        .ok()
        .and_then(|value| value.as_object().cloned())
        .ok_or("checked options that are not an object")?;
    if connector == "git"
        && include == effective.include
        && exclude == effective.exclude
        && options == effective.options
    {
        return Err("that is already this collection's scope".into());
    }
    Ok(crate::source_service::LocalScope {
        include,
        exclude,
        options,
    })
}

fn revision_checked(
    record: &dyn mentis_record::RecordReader,
    connector: &str,
    collection: &str,
    include: &[String],
    exclude: &[String],
    options: Option<&Json>,
    ordered: Option<&mentis_record::pyjson::Py>,
) -> Result<Revising, &'static str> {
    // `_malformed`: the rest of the body's shape is what `asked` already took as one.
    if let Some(options) = options {
        let shape = Map::from_iter([("options".to_owned(), options.clone())]);
        if let Some(why) = crate::source_declare::malformed(&shape)? {
            return Ok(Err(why));
        }
    }
    let include = match crate::source_records::patterns(Some(include), &["*"]) {
        Ok(include) => include,
        Err(why) => return Ok(Err(why)),
    };
    let exclude = match crate::source_records::patterns(Some(exclude), &[]) {
        Ok(exclude) => exclude,
        Err(why) => return Ok(Err(why)),
    };
    let described = crate::source_declare::descriptor(connector).ok_or("an undescribed connector")?;
    let given = match crate::source_declare::registry_options(
        &described,
        options.and_then(Json::as_object),
    )? {
        Ok(given) => given,
        Err(why) => return Ok(Err(why)),
    };
    let options = match (connector, given) {
        (_, None) => None,
        ("git", Some(given)) => {
            let mut read = record
                .read_scope(ReadClass::Connector)
                .map_err(|_| "the record could not be read")?;
            let base = crate::source_records::effective_scope(&mut *read, collection)
                .map_err(|_| "the record could not be read")?
                .ok_or("an undeclared collection")?
                .options;
            drop(read);
            match crate::source_declare::git_options(Some(given), Some(&base))? {
                Ok(checked) => {
                    let json = serde_json::from_str::<Json>(&checked.dumps())
                        .ok()
                        .and_then(|value| value.as_object().cloned())
                        .ok_or("checked options that are not an object")?;
                    Some(json)
                }
                Err(why) => return Ok(Err(why)),
            }
        }
        // `sqlite_rules.checked_options(opts, base=...)`: given options, so the base is not read.
        ("sqlite", Some(_)) => {
            let ordered = ordered.ok_or("options this couldn't read in order")?;
            match crate::source_relational::checked_options(Some(ordered), None)? {
                Ok(checked) => {
                    let json = serde_json::from_str::<Json>(&checked.dumps())
                        .ok()
                        .and_then(|value| value.as_object().cloned())
                        .ok_or("checked options that are not an object")?;
                    Some(json)
                }
                Err(why) => return Ok(Err(why)),
            }
        }
        _ => return Err("options only Python checks"),
    };
    Ok(Ok(PlainRevision {
        include,
        exclude,
        options,
    }))
}

/// `Sources.revise_scope` of a folder or a Git collection (no plan: the revision is recorded,
/// nothing is swept), checked by [`revision_checked`]: `record_revision` over the scope in force,
/// refused where nothing would change. Answers `{collection, revision, scope}`, the scope as
/// `effective_scope` reads it after.
fn revise_plain(
    record: &dyn mentis_record::RecordReader,
    writer: &mentis_record::write::Writer,
    collection: &str,
    actor: &str,
    checked: PlainRevision,
    because: Option<&str>,
) -> Result<mentis_record::pyjson::Py, String> {
    use mentis_record::pyjson::{Py, dict};
    let PlainRevision {
        include,
        exclude,
        options,
    } = checked;
    let mut read = record
        .read_scope(ReadClass::Connector)
        .map_err(|error| error.to_string())?;
    let declaration = crate::source_records::declaration(&mut *read, collection)
        .map_err(|error| error.to_string())?
        .ok_or_else(|| format!("{collection:?} is not a collection declared in this corpus"))?;
    let previous = crate::source_records::effective_scope(&mut *read, collection)
        .map_err(|error| error.to_string())?
        .ok_or_else(|| format!("{collection:?} is not a collection declared in this corpus"))?;
    drop(read);
    // `dict(was["options"] if options is None else options)`.
    let options = options.unwrap_or_else(|| previous.options.clone());
    // The scope as `effective_scope` reads it back: the record keeps an act's detail with its
    // keys sorted, as this map has them.
    let options_py = mentis_record::pyjson::loads(&Json::Object(options.clone()).to_string())
        .ok_or("the options are not JSON")?;
    // `because or None`, as the act records it.
    let because = because.filter(|because| !because.is_empty()).map(str::to_owned);
    let at = now();
    let written = (
        collection.to_owned(),
        actor.to_owned(),
        include.clone(),
        exclude.clone(),
        because,
        declaration,
        previous.clone(),
        options,
    );
    let act = writer
        .run(move |tx| {
            let (collection, actor, include, exclude, because, declaration, previous, options) =
                &written;
            let was = &previous.act;
            let current = crate::source_records::current_scope_act(tx, collection)?;
            if current.as_ref().map(|(act, _)| act.as_str()) != Some(was.as_str()) {
                return Err(mentis_record::write::WriteError::Refused {
                    detail: "this collection's scope was revised meanwhile; read it and revise \
                             again."
                        .into(),
                });
            }
            crate::source_records::append_revision(
                tx,
                at,
                declaration,
                previous,
                actor,
                Some("unattributed-local-request"),
                include,
                exclude,
                options,
                because.as_deref(),
            )
        })
        .map_err(|error| match error {
            mentis_record::write::WriteError::Refused { detail } => detail,
            error => error.to_string(),
        })?;
    let strings = |items: &[String]| Py::List(items.iter().map(Py::str).collect());
    Ok(dict([
        ("collection", Py::str(collection)),
        ("revision", Py::str(&act)),
        (
            "scope",
            dict([
                ("include", strings(&include)),
                ("exclude", strings(&exclude)),
                ("options", options_py),
                ("act", Py::str(&act)),
                ("declaration", Py::str(&previous.declaration)),
                ("revision", Py::str(&act)),
                ("revised_by", Py::str(actor)),
                ("at", Py::Float(at)),
            ]),
        ),
    ]))
}

/// A checked declaration written: a public-web connector's options checked by its capability host
/// first (its unavailability said, never a failure), then the act in one writer transaction.
fn declare(
    writer: mentis_record::write::Writer,
    mut declaration: crate::source_declare::Declaration,
) -> Result<mentis_record::pyjson::Py, String> {
    if let Some(given) = declaration.host.take() {
        let options = crate::source_service::declared_options(
            &declaration.connector,
            &declaration.include,
            &declaration.exclude,
            given.as_ref(),
        )
        .map_err(|why| why.words(&declaration.connector))?;
        declaration.options = Some(
            mentis_record::pyjson::loads(&Json::Object(options).to_string())
                .ok_or("the checked options are not JSON")?,
        );
    }
    let at = now();
    let collection = format!(
        "col-{}",
        crate::mars::links::random_hex(6).map_err(|error| error.to_string())?
    );
    const WRITTEN_BY: &str = "unattributed-local-request";
    let written = declaration.clone();
    let (collection, act) = writer
        .run(move |tx| {
            crate::source_records::append_declaration_detail(
                tx,
                at,
                &written.actor,
                Some(WRITTEN_BY),
                &collection,
                &written.name,
                &written.connector,
                &written.include,
                &written.exclude,
                written.options.clone(),
                &crate::source_records::unstamped,
            )
        })
        .map_err(|error| error.to_string())?;
    Ok(crate::source_declare::answer(
        &declaration,
        &collection,
        &act,
        at,
        Some(WRITTEN_BY),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_existing_folder_shapes_are_owned() {
        assert!(matches!(
            asked(
                "/api/sources/plan",
                br#"{"collection":"col-a","sensitive_decisions":{"secret.env":"exclude"},"decision_plan":"old"}"#,
            ),
            Asked::Plan { .. }
        ));
        assert!(matches!(
            asked(
                "/api/sources/plan",
                br#"{"collection":"col-a","scope":{"include":["*.md"],"exclude":[]}}"#,
            ),
            Asked::Plan {
                proposed: Some(_),
                ..
            }
        ));
        assert!(matches!(
            asked(
                "/api/sources/sweep",
                br#"{"collection":"col-a","plan":"plan-a","by":"ent-p","acknowledge_binding_change":true}"#,
            ),
            Asked::Sweep { .. }
        ));
        assert!(matches!(
            asked(
                "/api/sources/plan",
                br#"{"draft":{"connector":"filesystem","name":"Notes","root":"C:\\Notes","include":["*"]}}"#,
            ),
            Asked::NewPlan { .. }
        ));
        assert!(matches!(
            asked(
                "/api/sources/sweep",
                br#"{"draft":"draft-a","plan":"plan-a","by":"ent-p"}"#,
            ),
            Asked::NewSweep { .. }
        ));
        for body in [
            br#"{"draft":{"connector":"git","root":"x"}}"#.as_slice(),
            br#"{"collection":"col-a","within":"docs"}"#.as_slice(),
            br#"{"collection":"col-a","wait":true}"#.as_slice(),
        ] {
            assert!(matches!(
                asked("/api/sources/plan", body),
                Asked::Unsupported(_)
            ));
        }
    }
}
