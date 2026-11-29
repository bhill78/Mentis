//! Native orchestration for existing filesystem Source collections.
//!
//! This layer composes only indexed record reads, the per-instance binding, the bounded survey and
//! the private plan registry. It writes neither held bytes nor the Brain while planning.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use mentis_record::write::{WriteError, Writer};
use mentis_record::{ReadClass, RecordReader};
use serde_json::{Map, Value as Json};

use crate::source_acquisition::{Basis, Plans};
use crate::{source_bindings, source_filesystem, source_records, source_sweep};

pub const DISCOVERED_MOST: usize = 100_000;
pub const STAGED_BYTES_MOST: usize = 64 * 1024 * 1024;

fn binding(brain: &Path, corpus: &str, collection: &str) -> Result<(String, PathBuf), String> {
    let binding = source_bindings::binding(brain, corpus, collection)?
        .ok_or_else(|| "this collection is not bound on this machine".to_string())?;
    let token = binding
        .get("binding")
        .and_then(Json::as_str)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| "this collection's machine-local binding has no token".to_string())?;
    let root = binding
        .get("root")
        .and_then(Json::as_str)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| "this collection's machine-local binding has no folder".to_string())?;
    Ok((token.into(), PathBuf::from(root)))
}

fn scope_json(
    scope: &source_filesystem::Scope,
    effective: &source_records::EffectiveScope,
) -> Json {
    serde_json::json!({
        "include": scope.include, "exclude": scope.exclude,
        "act": effective.act, "declaration": effective.declaration,
        "revision": effective.revision, "options": effective.options
    })
}

/// Preview one already-declared and bound filesystem collection.
pub fn plan_existing(
    record: &dyn RecordReader,
    brain: &Path,
    plans: &Mutex<Plans>,
    now: f64,
    collection: &str,
    sensitive: BTreeMap<String, String>,
    categories: BTreeMap<String, String>,
    progress: Option<&dyn source_filesystem::SurveyProgress>,
) -> Result<Json, String> {
    let corpus = record.corpus_id();
    let mut read = record
        .read_scope(ReadClass::Connector)
        .map_err(|error| error.to_string())?;
    let declaration = source_records::declaration(&mut *read, collection)
        .map_err(|error| error.to_string())?
        .ok_or_else(|| format!("{collection:?} is not a declared collection"))?;
    if declaration.detail.get("connector").and_then(Json::as_str) != Some("filesystem") {
        return Err("this native preview handles filesystem collections only".into());
    }
    let effective = source_records::effective_scope(&mut *read, collection)
        .map_err(|error| error.to_string())?
        .ok_or_else(|| format!("{collection:?} has no effective scope"))?;
    let source = format!("filesystem:{collection}");
    let prior = source_sweep::latest(&mut *read, &source).map_err(|error| error.to_string())?;
    let (last_binding, swept) =
        source_sweep::last_binding(&mut *read, collection).map_err(|error| error.to_string())?;
    drop(read);

    let (binding, root) = binding(brain, corpus, collection)?;
    let survey = source_filesystem::survey_with_progress(
        &root,
        &source_filesystem::Scope {
            include: effective.include.clone(),
            exclude: effective.exclude.clone(),
        },
        &prior,
        &sensitive,
        &categories,
        source_filesystem::Bounds {
            files: DISCOVERED_MOST,
            staged_bytes: STAGED_BYTES_MOST,
        },
        progress.unwrap_or(&source_filesystem::NoProgress),
    )?;
    let final_scope = survey
        .scope()
        .ok_or_else(|| "the folder survey lost its scope".to_string())?;
    let scope = scope_json(final_scope, &effective);
    let basis = Basis {
        corpus: corpus.into(),
        source,
        collection: collection.into(),
        declaration: effective.declaration.clone(),
        binding: binding.clone(),
        scope_act: effective.act.clone(),
        scope: scope.clone(),
    };
    let consent = serde_json::json!({
        "sensitive_decisions": sensitive, "category_decisions": categories
    });
    let binding_changed = if swept {
        last_binding.as_deref() != Some(binding.as_str())
    } else {
        !prior.is_empty()
    };
    let plan = plans
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .remember(now, basis, consent, survey, &prior)?;
    let mut answer = plan
        .preview(binding_changed)
        .as_object()
        .cloned()
        .unwrap_or_else(Map::new);
    answer.insert("collection".into(), Json::String(collection.into()));
    answer.insert(
        "name".into(),
        declaration
            .detail
            .get("name")
            .cloned()
            .unwrap_or(Json::Null),
    );
    answer.insert("scope".into(), scope);
    answer.insert(
        "confirm".into(),
        serde_json::json!({
            "plan": plan.id, "acknowledge_binding_change": binding_changed,
            "sensitive_decisions": plan.survey.sensitive_decisions,
            "category_decisions": plan.survey.category_decisions
        }),
    );
    if binding_changed {
        answer.insert(
            "binding_note".into(),
            Json::String("this collection's binding is new or changed since its last sweep. A binding certifies nothing about the folder: check these differences against what was recorded before confirming, and confirm with acknowledge_binding_change.".into()),
        );
    }
    Ok(Json::Object(answer))
}

fn sweep_result(applied: &source_sweep::Applied) -> Json {
    let by_action = |action: &str| {
        applied
            .diff
            .admit
            .iter()
            .filter(|item| item.action == action)
            .filter_map(|item| item.observation.get("object").cloned())
            .collect::<Vec<_>>()
    };
    serde_json::json!({
        "act": applied.act, "batch": applied.batch, "admitted": applied.admitted,
        "absent": applied.diff.absent, "unchanged": applied.diff.unchanged,
        "not_examined": applied.diff.not_examined, "withheld": applied.diff.withheld,
        "kept": applied.diff.kept,
        "admitted_by_action": {
            "new": by_action("new"), "changed": by_action("changed"),
            "reappeared": by_action("reappeared"), "widened": by_action("widened")
        }
    })
}

#[allow(clippy::too_many_arguments)]
pub fn sweep_existing(
    record: &dyn RecordReader,
    writer: &Writer,
    brain: &Path,
    plans: &Mutex<Plans>,
    now: f64,
    collection: &str,
    plan_id: &str,
    actor: &str,
    written_by: Option<&str>,
    sensitive: BTreeMap<String, String>,
    categories: BTreeMap<String, String>,
    acknowledge_binding_change: bool,
    progress: Option<&crate::source_runs::Progress>,
) -> Result<Json, String> {
    let corpus = record.corpus_id();
    let mut read = record
        .read_scope(ReadClass::Connector)
        .map_err(|error| error.to_string())?;
    let effective = source_records::effective_scope(&mut *read, collection)
        .map_err(|error| error.to_string())?
        .ok_or_else(|| format!("{collection:?} has no effective scope"))?;
    let source = format!("filesystem:{collection}");
    let prior = source_sweep::latest(&mut *read, &source).map_err(|error| error.to_string())?;
    let (last_binding, swept) =
        source_sweep::last_binding(&mut *read, collection).map_err(|error| error.to_string())?;
    drop(read);
    let (binding, _) = binding(brain, corpus, collection)?;
    let consent = serde_json::json!({
        "sensitive_decisions": sensitive, "category_decisions": categories
    });
    let plan = {
        let mut plans = plans
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let candidate = plans.candidate(now, corpus, plan_id)?;
        if candidate.basis.source != source
            || candidate.basis.collection != collection
            || candidate.basis.declaration != effective.declaration
            || candidate.basis.binding != binding
            || candidate.basis.scope_act != effective.act
        {
            return Err(
                "the binding, declaration or scope changed since the preview; Plan again.".into(),
            );
        }
        plans.checked(now, corpus, plan_id, &candidate.basis, &consent, &prior)?
    };
    if !plan.survey.can_confirm() {
        return Err("undecided sensitive files or evidence categories: give each an include/exclude decision in a new preview".into());
    }
    let binding_changed = if swept {
        last_binding.as_deref() != Some(binding.as_str())
    } else {
        !prior.is_empty()
    };
    if binding_changed && !acknowledge_binding_change {
        return Err("this is the first sweep under a new or changed binding. A binding does not certify that the folder holds the same material, so nothing is recorded until the previewed differences are confirmed with acknowledge_binding_change.".into());
    }
    if let Some(progress) = progress {
        progress.check().map_err(|failure| match failure {
            crate::source_runs::Failure::Cancelled(detail)
            | crate::source_runs::Failure::Refused(detail)
            | crate::source_runs::Failure::Failed(detail) => detail,
        })?;
    }
    crate::source_acquisition::retain(brain, &plan.survey)?;
    if let Some(progress) = progress {
        progress.check().map_err(|failure| match failure {
            crate::source_runs::Failure::Cancelled(detail)
            | crate::source_runs::Failure::Refused(detail)
            | crate::source_runs::Failure::Failed(detail) => detail,
        })?;
    }

    let mut detail = Map::new();
    detail.insert("plan".into(), Json::String(plan.id.clone()));
    detail.insert("binding".into(), Json::String(binding.clone()));
    detail.insert(
        "sensitive_included".into(),
        Json::Array(
            plan.survey
                .sensitive_decisions
                .iter()
                .filter(|(_, choice)| choice.as_str() == "include")
                .map(|(path, _)| Json::String(path.clone()))
                .collect(),
        ),
    );
    detail.insert(
        "sensitive_files".into(),
        Json::Array(plan.survey.sensitive_files.clone()),
    );
    detail.insert(
        "category_decisions".into(),
        serde_json::to_value(&plan.survey.category_decisions).expect("JSON encodes"),
    );
    detail.insert(
        "category_included".into(),
        Json::Object(
            plan.survey
                .categories
                .iter()
                .filter(|row| row.get("decision").and_then(Json::as_str) == Some("include"))
                .filter_map(|row| {
                    Some((
                        row.get("category")?.as_str()?.to_owned(),
                        row.get("admitted")
                            .cloned()
                            .unwrap_or_else(|| Json::Array(Vec::new())),
                    ))
                })
                .collect(),
        ),
    );
    if !plan.survey.category_decisions.is_empty() {
        detail.insert("category_note".into(), Json::String("category consent is the owner choosing to acquire this kind of material; it is not evidence that the files contain no secrets, and no file was examined for secrets".into()));
    }
    detail.insert(
        "categories".into(),
        Json::Array(
            plan.survey
                .categories
                .iter()
                .map(|row| {
                    let mut row = row.as_object().cloned().unwrap_or_default();
                    row.remove("admitted");
                    Json::Object(row)
                })
                .collect(),
        ),
    );
    detail.insert("not_selected".into(), plan.survey.not_selected.clone());
    detail.insert("binding_changed".into(), Json::Bool(binding_changed));
    detail.insert(
        "previous_binding".into(),
        last_binding.map_or(Json::Null, Json::String),
    );
    detail.insert(
        "declaration".into(),
        Json::String(effective.declaration.clone()),
    );
    detail.insert("resolver".into(), Json::String("markdown-links/2".into()));
    detail.insert(
        "not_acquired".into(),
        Json::Array(
            plan.survey
                .withheld
                .iter()
                .map(|(path, reason)| serde_json::json!({"path": path, "reason": reason}))
                .collect(),
        ),
    );
    detail.insert("refused".into(), Json::Array(plan.survey.refused.clone()));
    detail.insert(
        "unexamined".into(),
        Json::Array(plan.survey.unexamined.clone()),
    );
    detail.insert(
        "visible_not_selected".into(),
        Json::from(plan.survey.visible.len()),
    );

    let root = brain.to_path_buf();
    let corpus_owned = corpus.to_owned();
    let collection_owned = collection.to_owned();
    let binding_owned = binding.clone();
    let actor = actor.to_owned();
    let written_by = written_by.map(str::to_owned);
    let plan_for_job = plan.clone();
    let applied = writer
        .run(move |tx| {
            let current_binding = source_bindings::binding(&root, &corpus_owned, &collection_owned)
                .map_err(|detail| WriteError::Refused { detail })?
                .and_then(|value| {
                    value
                        .get("binding")
                        .and_then(Json::as_str)
                        .map(str::to_owned)
                });
            if current_binding.as_deref() != Some(binding_owned.as_str()) {
                return Err(WriteError::Refused {
                    detail: "the collection binding changed during the sweep; Plan again.".into(),
                });
            }
            let current_scope = source_records::current_scope_act(tx, &collection_owned)?;
            if current_scope.as_ref().map(|(act, _)| act.as_str())
                != Some(plan_for_job.basis.scope_act.as_str())
            {
                return Err(WriteError::Refused {
                    detail: "this collection's scope was revised since the preview; Plan again."
                        .into(),
                });
            }
            let current_prior = source_sweep::latest_in_txn(tx, &plan_for_job.basis.source)?;
            if !plan_for_job.matches_prior(&current_prior) {
                return Err(WriteError::Refused {
                    detail: "the Source record changed since the preview; Plan again.".into(),
                });
            }
            crate::source_acquisition::apply(
                tx,
                &root,
                now,
                &plan_for_job.basis.source,
                &collection_owned,
                &plan_for_job.survey,
                &serde_json::json!({
                    "declaration": plan_for_job.basis.declaration,
                    "revision": current_scope.and_then(|(_, revision)| revision),
                    "within": null
                }),
                detail,
                &actor,
                written_by.as_deref(),
            )
        })
        .map_err(|error| error.to_string())?;
    plans
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .finish(corpus, plan_id);
    let _ = crate::source_acquisition::extract_admitted_pdfs(brain, &applied);
    Ok(sweep_result(&applied))
}
