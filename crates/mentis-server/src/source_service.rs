//! Native orchestration for existing filesystem Source collections.
//!
//! This layer composes only indexed record reads, the per-instance binding, the bounded survey and
//! the private plan registry. It writes neither held bytes nor the Brain while planning.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use mentis_record::write::{WriteError, Writer};
use mentis_record::{ReadClass, RecordReader};
use serde_json::{Map, Value as Json};
use sha2::{Digest, Sha256};

use crate::source_acquisition::{Basis, Plans};
use crate::{source_bindings, source_filesystem, source_records, source_sweep};

pub const DISCOVERED_MOST: usize = 100_000;
pub const STAGE_DISK_HEADROOM: u64 = 1024 * 1024 * 1024;
pub const PUBLIC_WEB_BINDING: &str = "net-public-web";

fn web_connector(value: &str) -> bool {
    matches!(value, "web" | "rss-atom" | "web-search")
}

fn local_connector(value: &str) -> bool {
    matches!(value, "git" | "sqlite")
}

fn web_resolver(connector: &str) -> &'static str {
    if connector == "web" {
        "web-page/1"
    } else {
        "feed-entry/1"
    }
}

fn source_cache(brain: &Path) -> PathBuf {
    std::env::var_os("MENTIS_SOURCE_CACHE")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(format!("{}.source-cache", brain.to_string_lossy())))
}

#[cfg(unix)]
fn free_space(path: &Path) -> Result<u64, String> {
    use std::os::unix::ffi::OsStrExt;
    let path = std::ffi::CString::new(path.as_os_str().as_bytes())
        .map_err(|_| "the Source cache path contains a zero byte".to_string())?;
    let mut value = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    if unsafe { libc::statvfs(path.as_ptr(), value.as_mut_ptr()) } != 0 {
        return Err(std::io::Error::last_os_error().to_string());
    }
    let value = unsafe { value.assume_init() };
    Ok((value.f_bavail as u64).saturating_mul(value.f_frsize as u64))
}

#[cfg(windows)]
fn free_space(path: &Path) -> Result<u64, String> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    let wide = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect::<Vec<_>>();
    let mut available = 0u64;
    if unsafe {
        GetDiskFreeSpaceExW(
            wide.as_ptr(),
            &mut available,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    } == 0
    {
        return Err(std::io::Error::last_os_error().to_string());
    }
    Ok(available)
}

#[cfg(unix)]
fn same_volume(left: &Path, right: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    std::fs::metadata(left)
        .and_then(|left| std::fs::metadata(right).map(|right| left.dev() == right.dev()))
        .unwrap_or(true)
}

#[cfg(windows)]
fn same_volume(left: &Path, right: &Path) -> bool {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::GetVolumePathNameW;
    let volume = |path: &Path| -> Option<Vec<u16>> {
        let path = path
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect::<Vec<_>>();
        let mut volume = vec![0u16; 32_768];
        if unsafe { GetVolumePathNameW(path.as_ptr(), volume.as_mut_ptr(), volume.len() as u32) }
            == 0
        {
            return None;
        }
        volume.truncate(
            volume
                .iter()
                .position(|unit| *unit == 0)
                .unwrap_or(volume.len()),
        );
        Some(volume)
    };
    volume(left)
        .zip(volume(right))
        .is_none_or(|(left, right)| left == right)
}

#[cfg(any(target_os = "linux", target_os = "android"))]
fn process_start(pid: u32) -> Option<u64> {
    use std::os::unix::fs::MetadataExt;
    let metadata = std::fs::metadata(format!("/proc/{pid}")).ok()?;
    Some(
        (metadata.ctime() as u64)
            .saturating_mul(1_000_000_000)
            .saturating_add(metadata.ctime_nsec() as u64),
    )
}

#[cfg(all(unix, not(any(target_os = "linux", target_os = "android"))))]
fn process_start(_pid: u32) -> Option<u64> {
    None
}

#[cfg(unix)]
fn process_alive(pid: u32, expected: Option<u64>) -> bool {
    let alive = unsafe { libc::kill(pid as libc::pid_t, 0) } == 0
        || std::io::Error::last_os_error().kind() == std::io::ErrorKind::PermissionDenied;
    alive && expected.is_none_or(|expected| process_start(pid) == Some(expected))
}

#[cfg(windows)]
fn process_start(pid: u32) -> Option<u64> {
    use windows_sys::Win32::Foundation::{CloseHandle, FILETIME};
    use windows_sys::Win32::System::Threading::{
        GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if process.is_null() {
        return None;
    }
    let mut created = FILETIME::default();
    let mut exited = FILETIME::default();
    let mut kernel = FILETIME::default();
    let mut user = FILETIME::default();
    let ok =
        unsafe { GetProcessTimes(process, &mut created, &mut exited, &mut kernel, &mut user) } != 0;
    unsafe { CloseHandle(process) };
    ok.then_some(((created.dwHighDateTime as u64) << 32) | created.dwLowDateTime as u64)
}

#[cfg(windows)]
fn process_alive(pid: u32, expected: Option<u64>) -> bool {
    process_start(pid).is_some_and(|actual| expected.is_none_or(|expected| actual == expected))
}

fn cleanup_stages(base: &Path, active: &BTreeSet<PathBuf>) -> Result<(), String> {
    for corpus in std::fs::read_dir(base).map_err(|error| error.to_string())? {
        let corpus = corpus.map_err(|error| error.to_string())?;
        if !corpus
            .file_type()
            .map_err(|error| error.to_string())?
            .is_dir()
        {
            continue;
        }
        for stage in std::fs::read_dir(corpus.path()).map_err(|error| error.to_string())? {
            let stage = stage.map_err(|error| error.to_string())?;
            let path = stage.path();
            let name = stage.file_name();
            let Some(name) = name.to_str() else { continue };
            if name.len() != 64
                || !name.bytes().all(|byte| byte.is_ascii_hexdigit())
                || !stage
                    .file_type()
                    .map_err(|error| error.to_string())?
                    .is_dir()
                || active.contains(&path)
            {
                continue;
            }
            let owner = std::fs::read(path.join(".owner"))
                .ok()
                .and_then(|bytes| serde_json::from_slice::<Json>(&bytes).ok());
            let pid = owner
                .as_ref()
                .and_then(|owner| owner.get("pid"))
                .and_then(Json::as_u64)
                .and_then(|pid| u32::try_from(pid).ok());
            let start = owner
                .as_ref()
                .and_then(|owner| owner.get("start_time"))
                .and_then(Json::as_u64);
            let ours = pid == Some(std::process::id());
            let alive = pid.is_some_and(|pid| process_alive(pid, start));
            let stale_ownerless = owner.is_none()
                && stage
                    .metadata()
                    .ok()
                    .and_then(|metadata| metadata.modified().ok())
                    .and_then(|modified| modified.elapsed().ok())
                    .is_some_and(|age| age.as_secs_f64() > crate::source_acquisition::PLAN_TTL_S);
            if ours || !alive && (owner.is_some() || stale_ownerless) {
                crate::source_acquisition::remove_stage_dir(&path)?;
            }
        }
    }
    Ok(())
}

fn stage_directory(
    brain: &Path,
    corpus: &str,
    active: &BTreeSet<PathBuf>,
) -> Result<(PathBuf, usize), String> {
    let brain = std::fs::canonicalize(brain).map_err(|error| error.to_string())?;
    let base = source_cache(&brain).join("filesystem-stages");
    std::fs::create_dir_all(&base).map_err(|error| error.to_string())?;
    let base = std::fs::canonicalize(&base).map_err(|error| error.to_string())?;
    if base.starts_with(&brain) || brain.starts_with(&base) {
        return Err("local staging cache must be outside the corpus".into());
    }
    cleanup_stages(&base, active)?;
    let free = free_space(&base)?;
    let same_volume = same_volume(&base, &brain);
    let corpus = Sha256::digest(corpus.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    let parent = base.join(corpus);
    std::fs::create_dir_all(&parent).map_err(|error| error.to_string())?;
    let parent = std::fs::canonicalize(parent).map_err(|error| error.to_string())?;
    if parent.parent() != Some(base.as_path()) {
        return Err("private staging corpus directory must not redirect outside the cache".into());
    }
    let directory = parent.join(crate::mars::links::random_hex(32)?);
    std::fs::create_dir(&directory).map_err(|error| error.to_string())?;
    if let Err(error) = std::fs::write(
        directory.join(".owner"),
        serde_json::to_vec(&serde_json::json!({
            "pid": std::process::id(),
            "start_time": process_start(std::process::id())
        }))
        .expect("JSON encodes"),
    ) {
        let _ = crate::source_acquisition::remove_stage_dir(&directory);
        return Err(error.to_string());
    }
    let room = free.saturating_sub(STAGE_DISK_HEADROOM) / if same_volume { 2 } else { 1 };
    Ok((directory, usize::try_from(room).unwrap_or(usize::MAX)))
}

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

fn local_binding(
    brain: &Path,
    corpus: &str,
    collection: &str,
) -> Result<(String, PathBuf, Option<String>), String> {
    let value = source_bindings::binding(brain, corpus, collection)?
        .ok_or_else(|| "this collection is not bound on this machine".to_string())?;
    let token = value
        .get("binding")
        .and_then(Json::as_str)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| "this collection's machine-local binding has no token".to_string())?;
    let root = value
        .get("root")
        .and_then(Json::as_str)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| "this collection's machine-local binding has no path".to_string())?;
    let remote = value
        .get("remote")
        .and_then(Json::as_str)
        .map(str::to_owned);
    Ok((token.into(), PathBuf::from(root), remote))
}

fn scope_json(
    scope: &source_filesystem::Scope,
    effective: &source_records::EffectiveScope,
    revising: bool,
) -> Json {
    serde_json::json!({
        "include": scope.include, "exclude": scope.exclude,
        "act": effective.act, "declaration": effective.declaration,
        "revision": if revising { Json::String("proposed".into()) } else {
            effective.revision.clone().map_or(Json::Null, Json::String)
        }, "options": effective.options
    })
}

/// Preview an existing public-web collection through the isolated optional capability host. The
/// host acquires only; Rust owns prior comparison, private plan retention and every later write.
pub fn plan_existing_web(
    record: &dyn RecordReader,
    plans: &Mutex<Plans>,
    now: f64,
    collection: &str,
    progress: Option<&dyn source_filesystem::SurveyProgress>,
) -> Result<Json, String> {
    let progress = progress.unwrap_or(&source_filesystem::NoProgress);
    progress.check()?;
    let corpus = record.corpus_id();
    let mut read = record
        .read_scope(ReadClass::Connector)
        .map_err(|error| error.to_string())?;
    let declaration = source_records::declaration(&mut *read, collection)
        .map_err(|error| error.to_string())?
        .ok_or_else(|| format!("{collection:?} is not a declared collection"))?;
    let connector = declaration
        .detail
        .get("connector")
        .and_then(Json::as_str)
        .filter(|value| web_connector(value))
        .ok_or_else(|| "this optional preview handles public-web collections only".to_string())?
        .to_owned();
    let effective = source_records::effective_scope(&mut *read, collection)
        .map_err(|error| error.to_string())?
        .ok_or_else(|| format!("{collection:?} has no effective scope"))?;
    let source = format!("{connector}:{collection}");
    let prior = source_sweep::latest(&mut *read, &source).map_err(|error| error.to_string())?;
    let (last_binding, swept) =
        source_sweep::last_binding(&mut *read, collection).map_err(|error| error.to_string())?;
    drop(read);

    let scope = serde_json::json!({
        "include": effective.include, "exclude": effective.exclude,
        "options": effective.options
    });
    let (survey, at, requirements) = match crate::source_capability::survey(&connector, &scope) {
        crate::source_capability::Outcome::Survey {
            survey,
            at,
            metadata: _,
            requirements,
        } => (survey, at, requirements),
        crate::source_capability::Outcome::Refused(why) => return Err(why),
        crate::source_capability::Outcome::Unavailable(why) => {
            return Err(format!(
                "the optional {connector} capability is unavailable: {why}"
            ));
        }
    };
    progress.check()?;
    let basis_scope = serde_json::json!({
        "include": effective.include, "exclude": effective.exclude,
        "options": effective.options, "act": effective.act,
        "declaration": effective.declaration, "revision": effective.revision,
        "capability_at": at, "capability_requirements": requirements
    });
    let basis = Basis {
        corpus: corpus.into(),
        source,
        collection: collection.into(),
        declaration: effective.declaration.clone(),
        binding: PUBLIC_WEB_BINDING.into(),
        scope_act: effective.act.clone(),
        scope: basis_scope,
    };
    let binding_changed = if swept {
        last_binding.as_deref() != Some(PUBLIC_WEB_BINDING)
    } else {
        !prior.is_empty()
    };
    let plan = plans
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .remember(now, basis, Json::Object(Map::new()), survey, &prior)?;
    let mut answer = plan
        .preview(binding_changed)
        .as_object()
        .cloned()
        .unwrap_or_default();
    for field in [
        "sensitive_files",
        "sensitive_decisions",
        "can_confirm",
        "categories",
        "category_decisions",
        "category_note",
        "not_selected",
    ] {
        answer.remove(field);
    }
    answer.insert("collection".into(), Json::String(collection.into()));
    answer.insert(
        "name".into(),
        declaration
            .detail
            .get("name")
            .cloned()
            .unwrap_or(Json::Null),
    );
    answer.insert(
        "scope".into(),
        serde_json::json!({
            "include": effective.include, "exclude": effective.exclude,
            "options": effective.options, "act": effective.act,
            "revision": effective.revision
        }),
    );
    answer.insert(
        "at".into(),
        plan.basis
            .scope
            .get("capability_at")
            .cloned()
            .unwrap_or(Json::Null),
    );
    answer.insert(
        "confirm".into(),
        serde_json::json!({
            "plan": plan.id, "acknowledge_binding_change": binding_changed
        }),
    );
    if binding_changed {
        answer.insert(
            "binding_note".into(),
            Json::String(format!(
                "this collection's binding is new or changed since its last sweep. A binding certifies nothing about the {connector} Source: check these differences against what was recorded before confirming, and confirm with acknowledge_binding_change."
            )),
        );
    }
    Ok(Json::Object(answer))
}

/// Confirm an existing optional public-web survey through the generic Rust Source writer.
#[allow(clippy::too_many_arguments)]
pub fn sweep_existing_web_because(
    record: &dyn RecordReader,
    writer: &Writer,
    brain: &Path,
    plans: &Mutex<Plans>,
    now: f64,
    collection: &str,
    plan_id: &str,
    actor: &str,
    written_by: Option<&str>,
    acknowledge_binding_change: bool,
    progress: Option<&crate::source_runs::Progress>,
    because: &str,
) -> Result<Json, String> {
    let corpus = record.corpus_id();
    let mut read = record
        .read_scope(ReadClass::Connector)
        .map_err(|error| error.to_string())?;
    let declaration = source_records::declaration(&mut *read, collection)
        .map_err(|error| error.to_string())?
        .ok_or_else(|| format!("{collection:?} is not a declared collection"))?;
    let connector = declaration
        .detail
        .get("connector")
        .and_then(Json::as_str)
        .filter(|value| web_connector(value))
        .ok_or_else(|| "this optional sweep handles public-web collections only".to_string())?
        .to_owned();
    let effective = source_records::effective_scope(&mut *read, collection)
        .map_err(|error| error.to_string())?
        .ok_or_else(|| format!("{collection:?} has no effective scope"))?;
    let source = format!("{connector}:{collection}");
    let prior = source_sweep::latest(&mut *read, &source).map_err(|error| error.to_string())?;
    let (last_binding, swept) =
        source_sweep::last_binding(&mut *read, collection).map_err(|error| error.to_string())?;
    drop(read);
    let plan = {
        let mut plans = plans
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let candidate = plans.candidate(now, corpus, plan_id)?;
        if candidate.basis.source != source
            || candidate.basis.collection != collection
            || candidate.basis.declaration != effective.declaration
            || candidate.basis.binding != PUBLIC_WEB_BINDING
            || candidate.basis.scope_act != effective.act
        {
            return Err(
                "the binding, declaration or scope changed since the preview; Plan again.".into(),
            );
        }
        plans.checked(
            now,
            corpus,
            plan_id,
            &candidate.basis,
            &Json::Object(Map::new()),
            &prior,
        )?
    };
    let binding_changed = if swept {
        last_binding.as_deref() != Some(PUBLIC_WEB_BINDING)
    } else {
        !prior.is_empty()
    };
    if binding_changed && !acknowledge_binding_change {
        return Err("this is the first sweep under a new or changed binding. Nothing is recorded until the previewed differences are confirmed with acknowledge_binding_change.".into());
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
    detail.insert("binding".into(), Json::String(PUBLIC_WEB_BINDING.into()));
    detail.insert("binding_changed".into(), Json::Bool(binding_changed));
    detail.insert(
        "previous_binding".into(),
        last_binding.map_or(Json::Null, Json::String),
    );
    detail.insert(
        "declaration".into(),
        Json::String(effective.declaration.clone()),
    );
    detail.insert(
        "resolver".into(),
        Json::String(web_resolver(&connector).into()),
    );
    detail.insert(
        "at".into(),
        plan.basis
            .scope
            .get("capability_at")
            .cloned()
            .unwrap_or(Json::Null),
    );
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
    let collection_owned = collection.to_owned();
    let actor = actor.to_owned();
    let written_by = written_by.map(str::to_owned);
    let plan_for_job = plan.clone();
    let because = because.to_owned();
    let applied = writer
        .run(move |tx| {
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
            crate::source_acquisition::apply_connector_because(
                tx,
                &root,
                now,
                &plan_for_job.basis.source,
                &collection_owned,
                &connector,
                &plan_for_job.survey,
                &serde_json::json!({
                    "declaration": plan_for_job.basis.declaration,
                    "revision": current_scope.and_then(|(_, revision)| revision),
                    "within": null
                }),
                detail,
                &actor,
                written_by.as_deref(),
                &because,
            )
        })
        .map_err(|error| error.to_string())?;
    plans
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .finish(corpus, plan_id);
    Ok(sweep_result(&applied))
}

/// Preview an existing Git or SQLite collection through the same isolated,
/// Brain-less optional capability boundary. Rust owns binding selection,
/// prior comparison, plan retention and every write.
#[allow(clippy::too_many_arguments)]
pub fn plan_existing_local(
    record: &dyn RecordReader,
    brain: &Path,
    plans: &Mutex<Plans>,
    now: f64,
    collection: &str,
    sensitive: BTreeMap<String, String>,
    categories: BTreeMap<String, String>,
    progress: Option<&dyn source_filesystem::SurveyProgress>,
) -> Result<Json, String> {
    let progress = progress.unwrap_or(&source_filesystem::NoProgress);
    progress.check()?;
    let corpus = record.corpus_id();
    let mut read = record
        .read_scope(ReadClass::Connector)
        .map_err(|error| error.to_string())?;
    let declaration = source_records::declaration(&mut *read, collection)
        .map_err(|error| error.to_string())?
        .ok_or_else(|| format!("{collection:?} is not a declared collection"))?;
    let connector = declaration
        .detail
        .get("connector")
        .and_then(Json::as_str)
        .filter(|value| local_connector(value))
        .ok_or_else(|| "this optional preview handles Git and SQLite collections only".to_string())?
        .to_owned();
    let effective = source_records::effective_scope(&mut *read, collection)
        .map_err(|error| error.to_string())?
        .ok_or_else(|| format!("{collection:?} has no effective scope"))?;
    let source = format!("{connector}:{collection}");
    let prior = source_sweep::latest(&mut *read, &source).map_err(|error| error.to_string())?;
    let (last_binding, swept) =
        source_sweep::last_binding(&mut *read, collection).map_err(|error| error.to_string())?;
    drop(read);
    let (binding, root, remote) = local_binding(brain, corpus, collection)?;
    let root_text = root
        .to_str()
        .ok_or_else(|| "the machine-local Source path is not Unicode".to_string())?;
    let scope = serde_json::json!({
        "include": effective.include, "exclude": effective.exclude,
        "options": effective.options
    });
    let consent = serde_json::json!({
        "sensitive": sensitive,
        "partial_confirmed": categories.get("partial").map(String::as_str) == Some("include")
    });
    let (survey, at, metadata, requirements) = match crate::source_capability::survey_local(
        &connector,
        root_text,
        &scope,
        remote.as_deref(),
        consent.get("sensitive").unwrap_or(&Json::Null),
        consent
            .get("partial_confirmed")
            .and_then(Json::as_bool)
            .unwrap_or(false),
    ) {
        crate::source_capability::Outcome::Survey {
            survey,
            at,
            metadata,
            requirements,
        } => (survey, at, metadata, requirements),
        crate::source_capability::Outcome::Refused(why) => return Err(why),
        crate::source_capability::Outcome::Unavailable(why) => {
            return Err(format!(
                "the optional {connector} capability is unavailable: {why}"
            ));
        }
    };
    progress.check()?;
    let basis = Basis {
        corpus: corpus.into(),
        source,
        collection: collection.into(),
        declaration: effective.declaration.clone(),
        binding: binding.clone(),
        scope_act: effective.act.clone(),
        scope: serde_json::json!({
            "include": effective.include, "exclude": effective.exclude,
            "options": effective.options, "act": effective.act,
            "declaration": effective.declaration, "revision": effective.revision,
            "capability_at": at, "capability_metadata": metadata,
            "capability_requirements": requirements
        }),
    };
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
        .unwrap_or_default();
    answer.insert("collection".into(), Json::String(collection.into()));
    answer.insert(
        "name".into(),
        declaration
            .detail
            .get("name")
            .cloned()
            .unwrap_or(Json::Null),
    );
    answer.insert(
        "scope".into(),
        serde_json::json!({
            "include": effective.include, "exclude": effective.exclude,
            "options": effective.options, "act": effective.act,
            "revision": effective.revision
        }),
    );
    let metadata = plan
        .basis
        .scope
        .get("capability_metadata")
        .cloned()
        .unwrap_or_else(|| Json::Object(Map::new()));
    if connector == "sqlite" {
        let (new_rows, schema_new) = plan.relational_new_counts(brain)?;
        if let Some(counts) = answer.get_mut("counts").and_then(Json::as_object_mut) {
            counts.insert("new".into(), Json::from(new_rows));
            counts.insert("schema_new".into(), Json::from(schema_new));
        }
    }
    answer.insert("at".into(), metadata.clone());
    for field in [
        "capture_semantics",
        "coverage",
        "sensitive_columns",
        "sensitive_decisions",
        "partial_confirmed",
        "can_confirm",
    ] {
        if let Some(value) = metadata.get(field) {
            answer.insert(field.into(), value.clone());
        }
    }
    answer.insert(
        "partial_required".into(),
        Json::Bool(!plan.survey.unexamined.is_empty()),
    );
    answer.insert(
        "confirm".into(),
        serde_json::json!({
            "plan": plan.id, "acknowledge_binding_change": binding_changed
        }),
    );
    if binding_changed {
        answer.insert(
            "binding_note".into(),
            Json::String(format!(
                "this collection's binding is new or changed since its last sweep. A binding certifies nothing about the {connector} Source: check these differences against what was recorded before confirming, and confirm with acknowledge_binding_change."
            )),
        );
    }
    Ok(Json::Object(answer))
}

#[allow(clippy::too_many_arguments)]
pub fn sweep_existing_local_because(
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
    because: &str,
) -> Result<Json, String> {
    let corpus = record.corpus_id();
    let mut read = record
        .read_scope(ReadClass::Connector)
        .map_err(|error| error.to_string())?;
    let declaration = source_records::declaration(&mut *read, collection)
        .map_err(|error| error.to_string())?
        .ok_or_else(|| format!("{collection:?} is not a declared collection"))?;
    let connector = declaration
        .detail
        .get("connector")
        .and_then(Json::as_str)
        .filter(|value| local_connector(value))
        .ok_or_else(|| "this optional sweep handles Git and SQLite collections only".to_string())?
        .to_owned();
    let effective = source_records::effective_scope(&mut *read, collection)
        .map_err(|error| error.to_string())?
        .ok_or_else(|| format!("{collection:?} has no effective scope"))?;
    let source = format!("{connector}:{collection}");
    let prior = source_sweep::latest(&mut *read, &source).map_err(|error| error.to_string())?;
    let (last_binding, swept) =
        source_sweep::last_binding(&mut *read, collection).map_err(|error| error.to_string())?;
    drop(read);
    let (binding, _, _) = local_binding(brain, corpus, collection)?;
    let consent = serde_json::json!({
        "sensitive": sensitive,
        "partial_confirmed": categories.get("partial").map(String::as_str) == Some("include")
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
    if plan
        .basis
        .scope
        .get("capability_metadata")
        .and_then(|value| value.get("can_confirm"))
        .and_then(Json::as_bool)
        == Some(false)
    {
        return Err(
            "column decisions and partial acquisition confirmation are required before acquisition"
                .into(),
        );
    }
    let binding_changed = if swept {
        last_binding.as_deref() != Some(binding.as_str())
    } else {
        !prior.is_empty()
    };
    if binding_changed && !acknowledge_binding_change {
        return Err("this is the first sweep under a new or changed binding. Nothing is recorded until the previewed differences are confirmed with acknowledge_binding_change.".into());
    }
    if let Some(progress) = progress {
        progress.check().map_err(|failure| match failure {
            crate::source_runs::Failure::Cancelled(detail)
            | crate::source_runs::Failure::Refused(detail)
            | crate::source_runs::Failure::Failed(detail) => detail,
        })?;
    }
    crate::source_acquisition::retain(brain, &plan.survey)?;
    let mut detail = Map::new();
    detail.insert("plan".into(), Json::String(plan.id.clone()));
    detail.insert("binding".into(), Json::String(binding.clone()));
    detail.insert("binding_changed".into(), Json::Bool(binding_changed));
    detail.insert(
        "previous_binding".into(),
        last_binding.map_or(Json::Null, Json::String),
    );
    detail.insert(
        "declaration".into(),
        Json::String(effective.declaration.clone()),
    );
    if connector == "git" {
        detail.insert("resolver".into(), Json::String("git-commit/1".into()));
    }
    if let Some(metadata) = plan.basis.scope.get("capability_metadata") {
        for field in [
            "capture_semantics",
            "coverage",
            "sensitive_decisions",
            "partial_confirmed",
            "snapshot",
        ] {
            if let Some(value) = metadata.get(field) {
                detail.insert(field.into(), value.clone());
            }
        }
        detail.insert("at".into(), metadata.clone());
    }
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
    let root = brain.to_path_buf();
    let corpus_owned = corpus.to_owned();
    let collection_owned = collection.to_owned();
    let connector_owned = connector.clone();
    let actor = actor.to_owned();
    let written_by = written_by.map(str::to_owned);
    let plan_for_job = plan.clone();
    let because = because.to_owned();
    let binding_for_job = binding.clone();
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
            if current_binding.as_deref() != Some(binding_for_job.as_str()) {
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
            crate::source_acquisition::apply_connector_because(
                tx,
                &root,
                now,
                &plan_for_job.basis.source,
                &collection_owned,
                &connector_owned,
                &plan_for_job.survey,
                &serde_json::json!({
                    "declaration": plan_for_job.basis.declaration,
                    "revision": current_scope.and_then(|(_, revision)| revision),
                    "within": null
                }),
                detail,
                &actor,
                written_by.as_deref(),
                &because,
            )
        })
        .map_err(|error| error.to_string())?;
    plans
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .finish(corpus, plan_id);
    let result = sweep_result(&applied);
    let _ = crate::source_acquisition::extract_admitted_pdfs(brain, &applied);
    Ok(result)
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
    plan_existing_with_scope(
        record, brain, plans, now, collection, sensitive, categories, progress, None,
    )
}

/// Preview an existing filesystem collection, optionally under a proposed replacement scope.
#[allow(clippy::too_many_arguments)]
pub fn plan_existing_with_scope(
    record: &dyn RecordReader,
    brain: &Path,
    plans: &Mutex<Plans>,
    now: f64,
    collection: &str,
    sensitive: BTreeMap<String, String>,
    categories: BTreeMap<String, String>,
    progress: Option<&dyn source_filesystem::SurveyProgress>,
    proposed: Option<source_filesystem::Scope>,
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

    if proposed.as_ref().is_some_and(|scope| {
        scope.include == effective.include && scope.exclude == effective.exclude
    }) {
        return Err("that is already this collection's scope".into());
    }
    let under = proposed
        .clone()
        .unwrap_or_else(|| source_filesystem::Scope {
            include: effective.include.clone(),
            exclude: effective.exclude.clone(),
        });

    let (binding, root) = binding(brain, corpus, collection)?;
    let mut plans = plans
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let memory_bytes = plans.memory_available(now);
    let (stage_dir, staged_bytes) = stage_directory(brain, corpus, &plans.stage_directories())?;
    let survey = match source_filesystem::survey_with_spill(
        &root,
        &under,
        &prior,
        &sensitive,
        &categories,
        source_filesystem::Bounds {
            files: DISCOVERED_MOST,
            staged_bytes,
        },
        progress.unwrap_or(&source_filesystem::NoProgress),
        source_filesystem::Spill {
            brain,
            directory: &stage_dir,
            memory_bytes,
        },
    ) {
        Ok(survey) => survey,
        Err(error) => {
            let _ = std::fs::remove_dir_all(&stage_dir);
            return Err(error);
        }
    };
    let final_scope = survey
        .scope()
        .cloned()
        .ok_or_else(|| "the folder survey lost its scope".to_string())?;
    let revising =
        final_scope.include != effective.include || final_scope.exclude != effective.exclude;
    let scope = scope_json(&final_scope, &effective, revising);
    let mut basis_scope = scope.clone();
    if let Some(requested) = &proposed {
        basis_scope["requested"] = serde_json::json!({
            "include": requested.include, "exclude": requested.exclude
        });
    }
    basis_scope["revising"] = Json::Bool(revising);
    let basis = Basis {
        corpus: corpus.into(),
        source,
        collection: collection.into(),
        declaration: effective.declaration.clone(),
        binding: binding.clone(),
        scope_act: effective.act.clone(),
        scope: basis_scope,
    };
    let consent = serde_json::json!({
        "sensitive_decisions": sensitive, "category_decisions": categories
    });
    let binding_changed = if swept {
        last_binding.as_deref() != Some(binding.as_str())
    } else {
        !prior.is_empty()
    };
    let plan = plans.remember(now, basis, consent, survey, &prior)?;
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
    let mut confirm = serde_json::json!({
        "plan": plan.id, "acknowledge_binding_change": binding_changed,
        "sensitive_decisions": plan.survey.sensitive_decisions,
        "category_decisions": plan.survey.category_decisions
    });
    if let Some(requested) = proposed {
        confirm["scope"] = serde_json::json!({
            "include": requested.include, "exclude": requested.exclude
        });
    }
    answer.insert("confirm".into(), confirm);
    if revising {
        answer.insert(
            "revising".into(),
            serde_json::json!({
                "from": {"include": effective.include, "exclude": effective.exclude, "act": effective.act},
                "to": {"include": final_scope.include, "exclude": final_scope.exclude}
            }),
        );
    }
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

fn repository_at(root: &Path) -> Json {
    let mut at = root;
    let mut levels = 0usize;
    loop {
        if std::fs::symlink_metadata(at.join(".git")).is_ok() {
            return serde_json::json!({
                "detected": true, "at": if levels == 0 { "root" } else { "enclosing" },
                "levels_up": levels, "offer": "git",
                "note": if levels == 0 {
                    "this folder is a Git repository. Its committed history can be added as a separate Git collection through the Git connector; nothing is added or associated automatically"
                } else {
                    "this folder is inside a Git repository. Its committed history can be added as a separate Git collection through the Git connector; nothing is added or associated automatically"
                }
            });
        }
        let Some(parent) = at.parent() else {
            return Json::Null;
        };
        if parent == at {
            return Json::Null;
        }
        at = parent;
        levels += 1;
    }
}

/// Preview a new filesystem collection. This retains only private machine-local staging; it
/// creates neither a declaration nor a machine binding.
#[allow(clippy::too_many_arguments)]
pub fn plan_new(
    record: &dyn RecordReader,
    brain: &Path,
    plans: &Mutex<Plans>,
    now: f64,
    name: &str,
    root: &Path,
    scope: source_filesystem::Scope,
    sensitive: BTreeMap<String, String>,
    categories: BTreeMap<String, String>,
    progress: Option<&dyn source_filesystem::SurveyProgress>,
) -> Result<Json, String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("a collection needs a name".into());
    }
    let corpus = record.corpus_id();
    let root = source_bindings::checked_folder(brain, root)?;
    let mut plans = plans
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let memory_bytes = plans.memory_available(now);
    let (stage_dir, staged_bytes) = stage_directory(brain, corpus, &plans.stage_directories())?;
    let survey = match source_filesystem::survey_with_spill(
        &root,
        &scope,
        &BTreeMap::new(),
        &sensitive,
        &categories,
        source_filesystem::Bounds {
            files: DISCOVERED_MOST,
            staged_bytes,
        },
        progress.unwrap_or(&source_filesystem::NoProgress),
        source_filesystem::Spill {
            brain,
            directory: &stage_dir,
            memory_bytes,
        },
    ) {
        Ok(survey) => survey,
        Err(error) => {
            let _ = std::fs::remove_dir_all(&stage_dir);
            return Err(error);
        }
    };
    let final_scope = survey
        .scope()
        .cloned()
        .ok_or_else(|| "the folder survey lost its scope".to_string())?;
    let draft = format!(
        "draft-{}",
        crate::mars::links::random_hex(6).map_err(|error| error.to_string())?
    );
    let binding = format!(
        "bnd-{}",
        crate::mars::links::random_hex(6).map_err(|error| error.to_string())?
    );
    let root_text = root.to_string_lossy().into_owned();
    let basis = Basis {
        corpus: corpus.into(),
        source: format!("filesystem:{draft}"),
        collection: draft.clone(),
        declaration: draft.clone(),
        binding,
        scope_act: draft.clone(),
        scope: serde_json::json!({
            "draft": true, "draft_root": root_text, "name": name,
            "include": final_scope.include, "exclude": final_scope.exclude,
            "act": null, "revision": null
        }),
    };
    let consent = serde_json::json!({
        "sensitive_decisions": sensitive, "category_decisions": categories
    });
    let plan = {
        plans.forget_draft_root(corpus, &root_text);
        plans.remember(now, basis, consent, survey, &BTreeMap::new())?
    };
    let mut answer = plan.preview(false).as_object().cloned().unwrap_or_default();
    answer.insert("draft".into(), Json::String(draft.clone()));
    answer.insert("collection".into(), Json::Null);
    answer.insert("name".into(), Json::String(name.into()));
    answer.insert(
        "scope".into(),
        serde_json::json!({
            "include": final_scope.include, "exclude": final_scope.exclude,
            "act": null, "revision": null
        }),
    );
    answer.insert("repository".into(), repository_at(&root));
    answer.insert(
        "confirm".into(),
        serde_json::json!({
            "draft": draft, "plan": plan.id, "acknowledge_binding_change": false
        }),
    );
    Ok(Json::Object(answer))
}

fn new_detail(plan: &crate::source_acquisition::Plan, declaration: &str) -> Map<String, Json> {
    let mut detail = Map::new();
    detail.insert("plan".into(), Json::String(plan.id.clone()));
    detail.insert("binding".into(), Json::String(plan.basis.binding.clone()));
    detail.insert("binding_changed".into(), Json::Bool(false));
    detail.insert("previous_binding".into(), Json::Null);
    detail.insert("declaration".into(), Json::String(declaration.into()));
    detail.insert("resolver".into(), Json::String("markdown-links/2".into()));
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
    detail
}

/// Confirm a new-folder draft. The declaration and first sweep share one Brain transaction; a
/// machine binding made for that transaction is removed on every refusal.
#[allow(clippy::too_many_arguments)]
pub fn acquire_new(
    record: &dyn RecordReader,
    writer: &Writer,
    brain: &Path,
    plans: &Mutex<Plans>,
    now: f64,
    draft: &str,
    plan_id: &str,
    actor: &str,
    written_by: Option<&str>,
    progress: Option<&crate::source_runs::Progress>,
) -> Result<Json, String> {
    let corpus = record.corpus_id();
    let plan = plans
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .candidate(now, corpus, plan_id)?;
    if plan.basis.collection != draft
        || plan.basis.declaration != draft
        || plan.basis.scope.get("draft").and_then(Json::as_bool) != Some(true)
    {
        return Err(format!(
            "{draft:?} is not what would be recorded now: the preview was superseded, lost or expired. Nothing was declared. preview the folder again."
        ));
    }
    if !plan.survey.can_confirm() {
        return Err("undecided sensitive files or evidence categories: give each an include/exclude decision in a new preview".into());
    }
    let name = plan
        .basis
        .scope
        .get("name")
        .and_then(Json::as_str)
        .ok_or_else(|| "the draft lost its collection name".to_string())?
        .to_owned();
    let root = plan
        .basis
        .scope
        .get("draft_root")
        .and_then(Json::as_str)
        .map(PathBuf::from)
        .ok_or_else(|| "the draft lost its folder".to_string())?;
    let root = source_bindings::checked_folder(brain, &root)?;
    let include = plan
        .basis
        .scope
        .get("include")
        .and_then(Json::as_array)
        .into_iter()
        .flatten()
        .filter_map(Json::as_str)
        .map(str::to_owned)
        .collect::<Vec<_>>();
    let exclude = plan
        .basis
        .scope
        .get("exclude")
        .and_then(Json::as_array)
        .into_iter()
        .flatten()
        .filter_map(Json::as_str)
        .map(str::to_owned)
        .collect::<Vec<_>>();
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
    let collection = format!(
        "col-{}",
        crate::mars::links::random_hex(6).map_err(|error| error.to_string())?
    );
    source_bindings::bind_prepared(
        brain,
        corpus,
        &collection,
        "filesystem",
        &root,
        source_bindings::Kind::Folder,
        written_by,
        None,
        &plan.basis.binding,
    )?;
    let root_for_job = brain.to_path_buf();
    let collection_for_job = collection.clone();
    let actor = actor.to_owned();
    let written_by = written_by.map(str::to_owned);
    let cleanup_written_by = written_by.clone();
    let plan_for_job = plan.clone();
    let name_for_job = name.clone();
    let applied = writer.run(move |tx| {
        let (_, declaration) = source_records::append_declaration_as(
            tx,
            now,
            &actor,
            written_by.as_deref(),
            &collection_for_job,
            &name_for_job,
            "filesystem",
            &include,
            &exclude,
            None,
        )?;
        let detail = new_detail(&plan_for_job, &declaration);
        let applied = crate::source_acquisition::apply(
            tx,
            &root_for_job,
            now,
            &format!("filesystem:{collection_for_job}"),
            &collection_for_job,
            &plan_for_job.survey,
            &serde_json::json!({
                "declaration": declaration, "revision": null, "within": null
            }),
            detail,
            &actor,
            written_by.as_deref(),
        )?;
        Ok((applied, declaration))
    });
    let (applied, declaration) = match applied {
        Ok(value) => value,
        Err(error) => {
            let _ =
                source_bindings::unbind(brain, corpus, &collection, cleanup_written_by.as_deref());
            return Err(error.to_string());
        }
    };
    plans
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .finish(corpus, plan_id);
    let _ = crate::source_acquisition::extract_admitted_pdfs(brain, &applied);
    let mut result = sweep_result(&applied);
    result["collection"] = Json::String(collection);
    result["declaration"] = Json::String(declaration);
    result["binding"] = Json::String(plan.basis.binding.clone());
    result["name"] = Json::String(name);
    Ok(result)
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
    sweep_existing_with_revision(
        record,
        writer,
        brain,
        plans,
        now,
        collection,
        plan_id,
        actor,
        written_by,
        sensitive,
        categories,
        acknowledge_binding_change,
        progress,
        None,
    )
}

/// Confirm an existing preview for scheduled activity, preserving the ordinary Source checks and
/// transaction while recording why this unattended sweep happened.
#[allow(clippy::too_many_arguments)]
pub fn sweep_existing_because(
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
    because: &str,
) -> Result<Json, String> {
    sweep_existing_config(
        record,
        writer,
        brain,
        plans,
        now,
        collection,
        plan_id,
        actor,
        written_by,
        sensitive,
        categories,
        acknowledge_binding_change,
        progress,
        None,
        because,
    )
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Revision {
    pub scope: source_filesystem::Scope,
    pub because: Option<String>,
}

/// Confirm a preview and, when it changed the effective scope, append the revision in the same
/// writer transaction as the sweep.
#[allow(clippy::too_many_arguments)]
pub fn sweep_existing_with_revision(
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
    revision: Option<Revision>,
) -> Result<Json, String> {
    sweep_existing_config(
        record,
        writer,
        brain,
        plans,
        now,
        collection,
        plan_id,
        actor,
        written_by,
        sensitive,
        categories,
        acknowledge_binding_change,
        progress,
        revision,
        "a confirmed Bulk Source sweep",
    )
}

#[allow(clippy::too_many_arguments)]
fn sweep_existing_config(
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
    revision: Option<Revision>,
    sweep_because: &str,
) -> Result<Json, String> {
    let corpus = record.corpus_id();
    let mut read = record
        .read_scope(ReadClass::Connector)
        .map_err(|error| error.to_string())?;
    let effective = source_records::effective_scope(&mut *read, collection)
        .map_err(|error| error.to_string())?
        .ok_or_else(|| format!("{collection:?} has no effective scope"))?;
    let declaration = source_records::declaration(&mut *read, collection)
        .map_err(|error| error.to_string())?
        .ok_or_else(|| format!("{collection:?} is not a declared collection"))?;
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
    let requested = plan
        .basis
        .scope
        .get("requested")
        .and_then(Json::as_object)
        .map(|scope| source_filesystem::Scope {
            include: scope
                .get("include")
                .and_then(Json::as_array)
                .into_iter()
                .flatten()
                .filter_map(Json::as_str)
                .map(str::to_owned)
                .collect(),
            exclude: scope
                .get("exclude")
                .and_then(Json::as_array)
                .into_iter()
                .flatten()
                .filter_map(Json::as_str)
                .map(str::to_owned)
                .collect(),
        });
    if requested.as_ref() != revision.as_ref().map(|value| &value.scope) {
        return Err("scope does not match the previewed revision; preview again".into());
    }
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
    let declaration_for_job = declaration.clone();
    let effective_for_job = effective.clone();
    let revising = plan
        .basis
        .scope
        .get("revising")
        .and_then(Json::as_bool)
        .unwrap_or(false);
    let final_include = plan
        .basis
        .scope
        .get("include")
        .and_then(Json::as_array)
        .into_iter()
        .flatten()
        .filter_map(Json::as_str)
        .map(str::to_owned)
        .collect::<Vec<_>>();
    let final_exclude = plan
        .basis
        .scope
        .get("exclude")
        .and_then(Json::as_array)
        .into_iter()
        .flatten()
        .filter_map(Json::as_str)
        .map(str::to_owned)
        .collect::<Vec<_>>();
    let because = revision.and_then(|value| value.because);
    let sweep_because = sweep_because.to_owned();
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
            let revision = if revising {
                Some(source_records::append_revision(
                    tx,
                    now,
                    &declaration_for_job,
                    &effective_for_job,
                    &actor,
                    written_by.as_deref(),
                    &final_include,
                    &final_exclude,
                    &effective_for_job.options,
                    because.as_deref(),
                )?)
            } else {
                current_scope.and_then(|(_, revision)| revision)
            };
            crate::source_acquisition::apply_because(
                tx,
                &root,
                now,
                &plan_for_job.basis.source,
                &collection_owned,
                &plan_for_job.survey,
                &serde_json::json!({
                    "declaration": plan_for_job.basis.declaration,
                    "revision": revision,
                    "within": null
                }),
                detail,
                &actor,
                written_by.as_deref(),
                &sweep_because,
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
