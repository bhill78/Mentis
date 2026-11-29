//! Body-aware ownership for existing, bound filesystem Source collections.
//!
//! Drafts, scope revisions, bounded subtrees and synchronous waits remain compatibility cases. Their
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
    Plan {
        collection: String,
        sensitive: BTreeMap<String, String>,
        categories: BTreeMap<String, String>,
        proposed: Option<crate::source_filesystem::Scope>,
    },
    Sweep {
        collection: String,
        plan: String,
        actor: String,
        sensitive: BTreeMap<String, String>,
        categories: BTreeMap<String, String>,
        acknowledge_binding_change: bool,
        revision: Option<crate::source_service::Revision>,
    },
    NewSweep {
        draft: String,
        plan: String,
        actor: String,
    },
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
            &shared.source_plans,
            now(),
            collection,
            Some(&progress),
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
        && let Some(proposed) = scope(fields.get("scope"))
    {
        return Asked::Plan {
            collection,
            sensitive,
            categories,
            proposed,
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
    if revision.is_some()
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
        && let Some(actor) = fields
            .get("by")
            .and_then(Json::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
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
            revision: revision.flatten(),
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
        &serde_json::json!({"error": detail, "kind": "Refused", "refused": true}).to_string(),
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
    match shared
        .source_runs
        .get(shared.context.record.corpus_id(), key)
    {
        Some(run) => answer(serde_json::json!({"run": run}), client_closes),
        None => Ended::NotOwned,
    }
}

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
    let asked = asked(path, &buffer[..length]);
    let corpus = shared.context.record.corpus_id().to_owned();
    match &asked {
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
        } => {
            let connector = collection_connector(shared, collection);
            let owned = connector.as_deref() == Some("filesystem")
                || connector.as_deref().is_some_and(|value| {
                    matches!(value, "web" | "rss-atom" | "web-search" | "git" | "sqlite")
                        && (matches!(value, "git" | "sqlite")
                            || sensitive.is_empty() && categories.is_empty())
                        && proposed.is_none()
                });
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
            ..
        } => {
            let connector = collection_connector(shared, collection);
            let owned = connector.as_deref() == Some("filesystem")
                || connector.as_deref().is_some_and(|value| {
                    matches!(value, "web" | "rss-atom" | "web-search" | "git" | "sqlite")
                        && (matches!(value, "git" | "sqlite")
                            || sensitive.is_empty() && categories.is_empty())
                        && revision.is_none()
                });
            if !owned {
                return handoff(shared, Some(collection), client_closes);
            }
            if actor_exists(shared, actor) != Some(true) {
                return Ended::NotOwned;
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
        Asked::Sweep { .. } | Asked::NewSweep { .. } => match shared.writer() {
            Some(writer) => Some(writer),
            None => return Ended::NotOwned,
        },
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
                let checked = match crate::source_bindings::checked_folder(
                    shared.mirror.brain(),
                    &root,
                ) {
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
        Asked::Plan {
            collection,
            sensitive,
            categories,
            proposed,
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
                        crate::source_service::plan_existing_local(
                            record.as_ref(),
                            &brain,
                            &plans,
                            now(),
                            &collection,
                            sensitive,
                            categories,
                            Some(&progress),
                        )
                    } else {
                        crate::source_service::plan_existing_web(
                            record.as_ref(),
                            &plans,
                            now(),
                            &collection,
                            Some(&progress),
                        )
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
                        crate::source_service::sweep_existing_local_because(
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
                        )
                    } else {
                        crate::source_service::sweep_existing_web_because(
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
                            "a confirmed Bulk Source sweep",
                        )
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
        Asked::Unsupported(_) => Ended::NotOwned,
    }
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
