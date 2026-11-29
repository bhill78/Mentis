//! Native orchestration for existing filesystem Source collections.
//!
//! This layer composes only indexed record reads, the per-instance binding, the bounded survey and
//! the private plan registry. It writes neither held bytes nor the Brain while planning.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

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
    let survey = source_filesystem::survey(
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
