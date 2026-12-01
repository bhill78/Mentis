//! The native folder acquisition seam: private survey bytes become held possession, then one
//! atomic sweep records them, and optional derived work begins only after that commit succeeds.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Arc;

use mentis_record::write::{Txn, WriteError};
use serde_json::{Map, Value as Json};
use sha2::{Digest, Sha256};

use crate::artifacts::{self, Stop};
use crate::source_extraction::{self, Extracted};
use crate::source_filesystem::Survey;
use crate::source_sweep::{self, Applied};

pub const PLAN_TTL_S: f64 = 60.0 * 60.0;
pub const PLAN_CAP: usize = 16;
pub const PLAN_MEMORY_BYTES: usize = 64 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Limits {
    pub ttl_s: f64,
    pub plans: usize,
    pub bytes: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            ttl_s: PLAN_TTL_S,
            plans: PLAN_CAP,
            bytes: PLAN_MEMORY_BYTES,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Basis {
    pub corpus: String,
    pub source: String,
    pub collection: String,
    pub declaration: String,
    pub binding: String,
    pub scope_act: String,
    pub scope: Json,
}

#[derive(Clone, Debug)]
pub struct Plan {
    pub id: String,
    pub basis: Basis,
    pub consent: Json,
    pub survey: Survey,
    pub diff: source_sweep::Diff,
    prior: String,
    made_at: f64,
    serial: u64,
    bytes: usize,
}

impl Plan {
    pub fn made_at(&self) -> f64 {
        self.made_at
    }

    pub fn matches_prior(&self, prior: &BTreeMap<String, source_sweep::Prior>) -> bool {
        self.prior == prior_fingerprint(prior)
    }

    /// Relational previews count rows rather than their schema and snapshot envelope objects.
    pub fn relational_new_counts(&self, root: &Path) -> Result<(usize, usize), String> {
        let mut rows = 0usize;
        let mut schemas = 0usize;
        for item in self.diff.admit.iter().filter(|item| item.action == "new") {
            let observation = &item.observation;
            match observation
                .get("native")
                .and_then(|native| native.get("kind"))
                .and_then(Json::as_str)
            {
                Some("schema") => schemas += 1,
                Some("row") => rows += 1,
                Some("snapshot") => {
                    let digest = observation
                        .get("digest")
                        .and_then(Json::as_str)
                        .ok_or_else(|| "a relational snapshot has no digest".to_string())?;
                    let data = if let Some(data) = self.survey.bytes.get(digest) {
                        data.clone()
                    } else if let Some((path, _)) = self.survey.spilled.get(digest) {
                        std::fs::read(path).map_err(|error| error.to_string())?
                    } else {
                        std::fs::read(
                            source_sweep::blob(root, digest)
                                .ok_or_else(|| "a relational snapshot digest is invalid".to_string())?,
                        )
                        .map_err(|_| "the relational snapshot bytes are unavailable".to_string())?
                    };
                    rows += serde_json::from_slice::<Json>(&data)
                        .ok()
                        .and_then(|value| value.get("rows")?.as_array().map(Vec::len))
                        .ok_or_else(|| "a relational snapshot payload is invalid".to_string())?;
                }
                _ => {}
            }
        }
        Ok((rows, schemas))
    }

    pub fn preview(&self, binding_changed: bool) -> Json {
        let admit = self
            .diff
            .admit
            .iter()
            .map(|item| {
                let observation = &item.observation;
                serde_json::json!({
                    "path": observation.get("object").cloned().unwrap_or(Json::Null),
                    "action": item.action,
                    "size": observation.get("size").cloned().unwrap_or(Json::Null),
                    "digest": observation.get("digest").cloned().unwrap_or(Json::Null),
                    "payload_type": observation.get("payload_type").cloned().unwrap_or(Json::Null)
                })
            })
            .collect::<Vec<_>>();
        let relations = self
            .diff
            .admit
            .iter()
            .flat_map(|item| {
                item.observation
                    .get("relations")
                    .and_then(Json::as_array)
                    .into_iter()
                    .flatten()
            })
            .collect::<Vec<_>>();
        let mut largest = admit
            .iter()
            .map(|item| {
                serde_json::json!({
                    "path": item.get("path").cloned().unwrap_or(Json::Null),
                    "size": item.get("size").cloned().unwrap_or(Json::Null)
                })
            })
            .collect::<Vec<_>>();
        largest.sort_by_key(|item| std::cmp::Reverse(item["size"].as_u64().unwrap_or(0)));
        largest.truncate(5);
        let not_acquired = self
            .survey
            .withheld
            .iter()
            .map(|(path, reason)| serde_json::json!({"path": path, "reason": reason}))
            .collect::<Vec<_>>();
        serde_json::json!({
            "sensitive_files": self.survey.sensitive_files,
            "sensitive_decisions": self.survey.sensitive_decisions,
            "can_confirm": self.survey.can_confirm(),
            "categories": self.survey.categories.iter().map(|row| {
                let mut row = row.as_object().cloned().unwrap_or_default();
                row.remove("admitted");
                Json::Object(row)
            }).collect::<Vec<_>>(),
            "category_decisions": self.survey.category_decisions,
            "category_note": "category consent is the owner choosing to acquire this kind of material; it is not evidence that the files contain no secrets, and no file was examined for secrets",
            "not_selected": self.survey.not_selected,
            "plan": self.id, "within": null,
            "binding_changed": binding_changed,
            "admit": admit, "absent": self.diff.absent,
            "counts": {
                "new": self.diff.admit.iter().filter(|item| item.action == "new").count(),
                "changed": self.diff.admit.iter().filter(|item| item.action == "changed").count(),
                "reappeared": self.diff.admit.iter().filter(|item| item.action == "reappeared").count(),
                "kept": self.diff.kept.len(),
                "widened": self.diff.admit.iter().filter(|item| item.action == "widened").count(),
                "absent": self.diff.absent.len(), "unchanged": self.diff.unchanged.len(),
                "not_acquired": self.survey.withheld.len(),
                "refused": self.survey.refused.len(), "unexamined": self.survey.unexamined.len(),
                "not_examined": self.diff.not_examined.len(),
                "visible_not_selected": self.survey.visible.len()
            },
            "unchanged": self.diff.unchanged.len(), "not_acquired": not_acquired,
            "refused": self.survey.refused, "unexamined": self.survey.unexamined,
            "absence_withheld": self.diff.not_examined,
            "visible_not_selected": self.survey.visible.len(),
            "links": {
                "links_to": relations.iter().filter(|row| row.get("rel").and_then(Json::as_str) == Some("links-to")).count(),
                "embeds": relations.iter().filter(|row| row.get("rel").and_then(Json::as_str) == Some("embeds")).count()
            },
            "largest": largest,
            "bytes_to_retain": admit.iter().filter_map(|row| row["size"].as_u64()).sum::<u64>(),
            "bytes_new_to_store": self.survey.staged_bytes()
        })
    }
}

impl Drop for Plan {
    fn drop(&mut self) {
        if let Some(directory) = &self.survey.stage_dir {
            let _ = remove_stage_dir(directory);
        }
    }
}

#[derive(Debug)]
pub struct Plans {
    limits: Limits,
    serial: u64,
    held: BTreeMap<(String, String), Arc<Plan>>,
}

fn prior_fingerprint(prior: &BTreeMap<String, source_sweep::Prior>) -> String {
    let rows = prior
        .iter()
        .map(|(object, value)| (object, &value.admission))
        .collect::<Vec<_>>();
    hex(Sha256::digest(serde_json::to_vec(&rows).expect("JSON encodes")).as_slice())
}

fn plan_id(
    basis: &Basis,
    consent: &Json,
    survey: &Survey,
    diff: &source_sweep::Diff,
    prior: &str,
) -> String {
    let admitted = diff
        .admit
        .iter()
        .map(|item| {
            serde_json::json!([
                item.observation
                    .get("object")
                    .cloned()
                    .unwrap_or(Json::Null),
                item.action,
                item.token
            ])
        })
        .collect::<Vec<_>>();
    let body = serde_json::json!({
        "basis": {
            "corpus": basis.corpus, "source": basis.source,
            "collection": basis.collection, "declaration": basis.declaration,
            "binding": basis.binding, "scope_act": basis.scope_act
        },
        "scope": basis.scope, "consent": consent,
        "admit": admitted, "absent": diff.absent,
        "withheld": survey.withheld, "refused": survey.refused,
        "unexamined": survey.unexamined, "prior": prior
    });
    format!(
        "plan-{}",
        &hex(Sha256::digest(serde_json::to_vec(&body).expect("JSON encodes")).as_slice())[..24]
    )
}

impl Plans {
    pub fn new(limits: Limits) -> Result<Self, String> {
        if !limits.ttl_s.is_finite()
            || limits.ttl_s <= 0.0
            || limits.plans == 0
            || limits.bytes == 0
        {
            return Err("Source preview limits must be positive and finite".into());
        }
        Ok(Self {
            limits,
            serial: 0,
            held: BTreeMap::new(),
        })
    }

    pub fn production() -> Self {
        Self::new(Limits::default()).expect("fixed Source preview limits are valid")
    }

    fn expire(&mut self, now: f64) {
        self.held
            .retain(|_, plan| now - plan.made_at <= self.limits.ttl_s);
    }

    fn used(&self) -> usize {
        self.held.values().map(|plan| plan.bytes).sum()
    }

    pub fn memory_available(&mut self, now: f64) -> usize {
        self.expire(now);
        self.limits.bytes.saturating_sub(self.used())
    }

    pub fn stage_directories(&self) -> BTreeSet<std::path::PathBuf> {
        self.held
            .values()
            .filter_map(|plan| plan.survey.stage_dir.clone())
            .collect()
    }

    /// A newer new-folder preview supersedes an older preview of the same canonical folder.
    pub fn forget_draft_root(&mut self, corpus: &str, root: &str) {
        self.held.retain(|_, plan| {
            plan.basis.corpus != corpus
                || plan.basis.scope.get("draft_root").and_then(Json::as_str) != Some(root)
        });
    }

    /// Keep a private preview. A newer preview supersedes this collection's older one in the same
    /// corpus; after expiry and supersession the oldest plan is evicted at the fixed process cap.
    pub fn remember(
        &mut self,
        now: f64,
        basis: Basis,
        consent: Json,
        survey: Survey,
        prior: &BTreeMap<String, source_sweep::Prior>,
    ) -> Result<Arc<Plan>, String> {
        if !now.is_finite() {
            abandon_survey(&survey);
            return Err("the preview time is not finite".into());
        }
        self.expire(now);
        self.held.retain(|_, plan| {
            plan.basis.corpus != basis.corpus || plan.basis.collection != basis.collection
        });
        while self.held.len() >= self.limits.plans {
            let Some(key) = self
                .held
                .iter()
                .min_by_key(|(_, plan)| plan.serial)
                .map(|(key, _)| key.clone())
            else {
                break;
            };
            self.held.remove(&key);
        }
        let bytes = survey.memory_bytes();
        if bytes > self.limits.bytes || self.used().saturating_add(bytes) > self.limits.bytes {
            abandon_survey(&survey);
            return Err(format!(
                "private Source previews are bounded to {} staged bytes in this process",
                self.limits.bytes
            ));
        }
        let withheld = survey.withheld.keys().cloned().collect::<BTreeSet<_>>();
        let diff = match source_sweep::compare_plain(
            prior,
            &survey.observations,
            |object| survey.examined(object),
            &withheld,
        ) {
            Ok(diff) => diff,
            Err(error) => {
                abandon_survey(&survey);
                return Err(error);
            }
        };
        let fingerprint = prior_fingerprint(prior);
        let id = plan_id(&basis, &consent, &survey, &diff, &fingerprint);
        self.serial = self.serial.wrapping_add(1);
        let plan = Arc::new(Plan {
            id: id.clone(),
            basis,
            consent,
            survey,
            diff,
            prior: fingerprint,
            made_at: now,
            serial: self.serial,
            bytes,
        });
        self.held
            .insert((plan.basis.corpus.clone(), id), plan.clone());
        Ok(plan)
    }

    /// Recheck every non-file fact a confirmation relies on. The Arc pins the private bytes while
    /// the caller retains and writes them; `finish` removes the plan only after commit succeeds.
    pub fn checked(
        &mut self,
        now: f64,
        corpus: &str,
        id: &str,
        basis: &Basis,
        consent: &Json,
        prior: &BTreeMap<String, source_sweep::Prior>,
    ) -> Result<Arc<Plan>, String> {
        let key = (corpus.to_owned(), id.to_owned());
        if self
            .held
            .get(&key)
            .is_some_and(|plan| now - plan.made_at > self.limits.ttl_s)
        {
            self.held.remove(&key);
            return Err(format!(
                "{id:?} has expired (previews expire after {}s); Plan again.",
                self.limits.ttl_s
            ));
        }
        self.expire(now);
        let plan = self
            .held
            .get(&key)
            .ok_or_else(|| {
                format!(
                    "{id:?} is not what would be recorded now: the preview was superseded, lost or expired; Plan again."
                )
            })?;
        if &plan.basis != basis {
            return Err(
                "the binding, declaration or scope changed since the preview; Plan again.".into(),
            );
        }
        if &plan.consent != consent {
            return Err(
                "sensitive decisions need a matching, fully decided preview; preview again".into(),
            );
        }
        if plan.prior != prior_fingerprint(prior) {
            return Err("the Source record changed since the preview; Plan again.".into());
        }
        Ok(plan.clone())
    }

    /// The connector of a held new-collection preview named `draft`, where its basis says one
    /// (a public-web draft; a folder's says none).
    pub fn draft_connector(&mut self, now: f64, corpus: &str, draft: &str) -> Option<String> {
        self.expire(now);
        self.held
            .values()
            .find(|plan| {
                plan.basis.corpus == corpus
                    && plan.basis.collection == draft
                    && plan.basis.scope.get("draft").and_then(Json::as_bool) == Some(true)
            })
            .and_then(|plan| plan.basis.scope.get("connector"))
            .and_then(Json::as_str)
            .map(str::to_owned)
    }

    pub fn candidate(&mut self, now: f64, corpus: &str, id: &str) -> Result<Arc<Plan>, String> {
        let key = (corpus.to_owned(), id.to_owned());
        if self
            .held
            .get(&key)
            .is_some_and(|plan| now - plan.made_at > self.limits.ttl_s)
        {
            self.held.remove(&key);
            return Err(format!(
                "{id:?} has expired (previews expire after {}s); Plan again.",
                self.limits.ttl_s
            ));
        }
        self.expire(now);
        self.held.get(&key).cloned().ok_or_else(|| {
            format!(
                "{id:?} is not what would be recorded now: the preview was superseded, lost or expired; Plan again."
            )
        })
    }

    pub fn finish(&mut self, corpus: &str, id: &str) {
        self.held.remove(&(corpus.to_owned(), id.to_owned()));
    }

    pub fn len(&self) -> usize {
        self.held.len()
    }

    pub fn is_empty(&self) -> bool {
        self.held.is_empty()
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

pub(crate) fn remove_stage_dir(directory: &Path) -> Result<(), String> {
    let name = directory
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| "private Source stage has no name".to_string())?;
    if name.len() != 64 || !name.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err("refusing cleanup outside the private Source staging cache".into());
    }
    let parent = directory
        .parent()
        .ok_or_else(|| "private Source stage has no corpus directory".to_string())?;
    if parent
        .parent()
        .and_then(Path::file_name)
        .and_then(|name| name.to_str())
        != Some("filesystem-stages")
    {
        return Err("refusing cleanup outside the private Source staging cache".into());
    }
    if !directory.exists() {
        return Ok(());
    }
    let metadata = std::fs::symlink_metadata(directory).map_err(|error| error.to_string())?;
    if metadata.file_type().is_symlink() || !metadata.is_dir() {
        return Err("refusing cleanup of a redirected private Source stage".into());
    }
    let canonical = std::fs::canonicalize(directory).map_err(|error| error.to_string())?;
    let canonical_parent = std::fs::canonicalize(parent).map_err(|error| error.to_string())?;
    if canonical.parent() != Some(canonical_parent.as_path()) {
        return Err("refusing cleanup outside the private Source staging cache".into());
    }
    std::fs::remove_dir_all(canonical).map_err(|error| error.to_string())
}

pub(crate) fn abandon_survey(survey: &Survey) {
    if let Some(directory) = &survey.stage_dir {
        let _ = remove_stage_dir(directory);
    }
}

/// Publish every privately staged digest into the Brain's held store. A digest is recomputed before
/// any write; the content-addressed store then verifies an already-existing destination too.
pub fn retain(root: &Path, survey: &Survey) -> Result<BTreeSet<String>, String> {
    let mut retained = BTreeSet::new();
    for (digest, data) in &survey.bytes {
        retain_one(root, digest, data, &mut retained)?;
    }
    for (digest, (path, size)) in &survey.spilled {
        if survey
            .stage_dir
            .as_ref()
            .map(|dir| dir.join(digest))
            .as_ref()
            != Some(path)
        {
            return Err("a staged Source blob is outside its private preview directory".into());
        }
        let metadata = std::fs::symlink_metadata(path).map_err(|_| {
            format!("staged bytes for {digest} are missing from local staging; preview again")
        })?;
        if metadata.file_type().is_symlink()
            || !metadata.is_file()
            || metadata.len() != *size as u64
        {
            return Err(format!(
                "staged bytes for {digest} failed integrity verification; preview again"
            ));
        }
        let data = std::fs::read(path).map_err(|_| {
            format!("staged bytes for {digest} are missing from local staging; preview again")
        })?;
        retain_one(root, digest, &data, &mut retained)?;
    }
    Ok(retained)
}

fn retain_one(
    root: &Path,
    digest: &str,
    data: &[u8],
    retained: &mut BTreeSet<String>,
) -> Result<(), String> {
    if hex(Sha256::digest(data).as_slice()) != digest {
        return Err(format!(
            "staged bytes for {digest} failed integrity verification; preview again"
        ));
    }
    let target = source_sweep::blob(root, digest)
        .ok_or_else(|| format!("{digest:?} is not a source digest"))?;
    match artifacts::put(&target, data, digest) {
        Ok(_) => {
            retained.insert(digest.to_owned());
        }
        Err(Stop::Forward(why)) => return Err(why.into()),
        Err(Stop::Write(error)) => return Err(error.to_string()),
    }
    Ok(())
}

/// Record exactly one previously retained folder survey. The generic sweep replays the Source
/// inside this transaction, so a concurrent sweep cannot make this comparison stale.
#[allow(clippy::too_many_arguments)]
pub fn apply(
    tx: &mut Txn<'_>,
    root: &Path,
    now: f64,
    source: &str,
    collection: &str,
    survey: &Survey,
    scope: &Json,
    act_detail: Map<String, Json>,
    actor: &str,
    written_by: Option<&str>,
) -> Result<Applied, WriteError> {
    apply_because(
        tx,
        root,
        now,
        source,
        collection,
        survey,
        scope,
        act_detail,
        actor,
        written_by,
        "a confirmed Bulk Source sweep",
    )
}

/// Record a retained survey with explicit provenance for the scheduled due runner.
#[allow(clippy::too_many_arguments)]
pub fn apply_because(
    tx: &mut Txn<'_>,
    root: &Path,
    now: f64,
    source: &str,
    collection: &str,
    survey: &Survey,
    scope: &Json,
    act_detail: Map<String, Json>,
    actor: &str,
    written_by: Option<&str>,
    because: &str,
) -> Result<Applied, WriteError> {
    apply_connector_because(
        tx,
        root,
        now,
        source,
        collection,
        "filesystem",
        survey,
        scope,
        act_detail,
        actor,
        written_by,
        because,
    )
}

/// Record a retained optional-host survey under its actual connector.
#[allow(clippy::too_many_arguments)]
pub fn apply_connector_because(
    tx: &mut Txn<'_>,
    root: &Path,
    now: f64,
    source: &str,
    collection: &str,
    connector: &str,
    survey: &Survey,
    scope: &Json,
    act_detail: Map<String, Json>,
    actor: &str,
    written_by: Option<&str>,
    because: &str,
) -> Result<Applied, WriteError> {
    let withheld = survey.withheld.keys().cloned().collect::<BTreeSet<_>>();
    if connector == "sqlite" {
        return source_sweep::apply_because(
            tx,
            root,
            now,
            source,
            collection,
            connector,
            &survey.observations,
            |object| survey.examined(object),
            &withheld,
            scope,
            act_detail,
            actor,
            written_by,
            because,
            |was, new| sqlite_change(root, was, new),
        );
    }
    source_sweep::apply_plain_because(
        tx,
        root,
        now,
        source,
        collection,
        connector,
        &survey.observations,
        |object| survey.examined(object),
        &withheld,
        scope,
        act_detail,
        actor,
        written_by,
        because,
    )
}

fn string_set(value: Option<&Json>) -> Option<BTreeSet<String>> {
    value?
        .as_array()?
        .iter()
        .map(|value| value.as_str().map(str::to_owned))
        .collect()
}

fn digest_map(value: Option<&Json>) -> Option<BTreeMap<String, String>> {
    value?
        .as_object()?
        .iter()
        .map(|(key, value)| Some((key.clone(), value.as_str()?.to_owned())))
        .collect()
}

fn prior_field_digests(
    root: &Path,
    observation: &Map<String, Json>,
) -> Option<BTreeMap<String, String>> {
    if let Some(digests) = digest_map(
        observation
            .get("native")
            .and_then(|value| value.get("field_digests")),
    ) {
        return Some(digests);
    }
    let digest = observation.get("digest")?.as_str()?;
    let data = std::fs::read(source_sweep::blob(root, digest)?).ok()?;
    let value: Json = serde_json::from_slice(&data).ok()?;
    let fields = value.get("fields")?.as_object()?;
    Some(
        fields
            .iter()
            .map(|(name, value)| {
                let canonical = mentis_record::pyjson::loads(&value.to_string())?.dumps();
                let digest = hex(Sha256::digest(canonical.as_bytes()).as_slice());
                Some((name.clone(), digest[..16].to_owned()))
            })
            .collect::<Option<BTreeMap<_, _>>>()?,
    )
}

fn sqlite_change(
    root: &Path,
    was: &Map<String, Json>,
    new: &Map<String, Json>,
) -> Option<&'static str> {
    let was_native = was.get("native")?;
    let new_native = new.get("native")?;
    if was_native.get("kind").and_then(Json::as_str) != Some("row")
        || new_native.get("kind").and_then(Json::as_str) != Some("row")
        || was.get("relations") != new.get("relations")
    {
        return None;
    }
    let old_withheld = string_set(was_native.get("withheld_fields"))?;
    let new_withheld = string_set(new_native.get("withheld_fields"))?;
    if old_withheld == new_withheld {
        return None;
    }
    let old_digests = prior_field_digests(root, was)?;
    let new_digests = digest_map(new_native.get("field_digests"))?;
    let columns = old_digests
        .keys()
        .chain(new_digests.keys())
        .chain(old_withheld.iter())
        .chain(new_withheld.iter())
        .filter(|column| !old_withheld.contains(*column) && !new_withheld.contains(*column))
        .collect::<BTreeSet<_>>();
    if columns
        .iter()
        .any(|column| old_digests.get(*column) != new_digests.get(*column))
    {
        return None;
    }
    (new_withheld.is_superset(&old_withheld) && new_withheld != old_withheld)
        .then_some("kept")
        .or(Some("widened"))
}

#[derive(Debug)]
pub struct Extraction {
    pub object: String,
    pub digest: String,
    pub result: Result<Extracted, String>,
}

/// Start the optional PDF capability only for present PDFs the committed sweep admitted. This is a
/// post-commit call: absence is a clean per-object result and can never roll back or weaken custody.
pub fn extract_admitted_pdfs(root: &Path, applied: &Applied) -> Vec<Extraction> {
    applied
        .diff
        .admit
        .iter()
        .filter_map(|item| {
            let observation = &item.observation;
            if observation.get("payload_type").and_then(Json::as_str) != Some("application/pdf") {
                return None;
            }
            let object = observation.get("object")?.as_str()?.to_owned();
            let digest = observation.get("digest")?.as_str()?.to_owned();
            let result = source_sweep::blob(root, &digest)
                .ok_or_else(|| "the admitted PDF has no valid digest".to_string())
                .and_then(|path| std::fs::read(path).map_err(|error| error.to_string()))
                .and_then(|data| source_extraction::extract_pdf(root, &digest, &data));
            Some(Extraction {
                object,
                digest,
                result,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn root(name: &str) -> std::path::PathBuf {
        let root = std::env::temp_dir().join(format!(
            "mentis-source-acquisition-{name}-{}",
            crate::mars::links::random_hex(6).unwrap()
        ));
        std::fs::create_dir_all(&root).unwrap();
        root
    }

    fn surveyed(name: &str, data: &[u8]) -> Survey {
        let folder = root(name);
        std::fs::write(folder.join("note.txt"), data).unwrap();
        crate::source_filesystem::survey(
            &folder,
            &crate::source_filesystem::Scope {
                include: vec!["*".into()],
                exclude: vec![],
            },
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeMap::new(),
            crate::source_filesystem::Bounds {
                files: 10,
                staged_bytes: 1024,
            },
        )
        .unwrap()
    }

    fn basis(collection: &str) -> Basis {
        Basis {
            corpus: "corpus-1".into(),
            source: format!("filesystem:{collection}"),
            collection: collection.into(),
            declaration: "opr-declared".into(),
            binding: "bnd-1".into(),
            scope_act: "opr-declared".into(),
            scope: serde_json::json!({"include": ["*"], "exclude": []}),
        }
    }

    #[test]
    fn private_bytes_are_verified_before_the_held_store_changes() {
        let root = root("retain");
        let data = b"source bytes".to_vec();
        let digest = hex(Sha256::digest(&data).as_slice());
        let mut survey = Survey::default();
        survey.bytes.insert(digest.clone(), data);
        assert_eq!(
            retain(&root, &survey).unwrap(),
            BTreeSet::from([digest.clone()])
        );
        assert_eq!(
            std::fs::read(source_sweep::blob(&root, &digest).unwrap()).unwrap(),
            b"source bytes"
        );

        let mut false_claim = Survey::default();
        false_claim.bytes.insert("0".repeat(64), b"other".to_vec());
        assert!(
            retain(&root, &false_claim)
                .unwrap_err()
                .contains("integrity")
        );
        assert!(!source_sweep::blob(&root, &"0".repeat(64)).unwrap().exists());
    }

    #[test]
    fn post_commit_extraction_ignores_non_pdf_admissions() {
        let applied = Applied {
            act: "opr-1".into(),
            batch: "batch-1".into(),
            admitted: vec!["adm-1".into()],
            diff: source_sweep::Diff {
                admit: vec![source_sweep::Admitted {
                    observation: serde_json::json!({
                        "object": "note.txt", "payload_type": "text/plain",
                        "digest": "0".repeat(64)
                    })
                    .as_object()
                    .unwrap()
                    .clone(),
                    action: "new",
                    token: "token".into(),
                }],
                ..source_sweep::Diff::default()
            },
        };
        assert!(extract_admitted_pdfs(&root("non-pdf"), &applied).is_empty());
    }

    #[test]
    fn plans_are_bounded_superseded_and_expire() {
        let limits = Limits {
            ttl_s: 10.0,
            plans: 2,
            bytes: 1024,
        };
        let mut plans = Plans::new(limits).unwrap();
        let prior = BTreeMap::new();
        let first = plans
            .remember(
                1.0,
                basis("col-1"),
                Json::Object(Map::new()),
                surveyed("plan-one", b"one"),
                &prior,
            )
            .unwrap();
        let second = plans
            .remember(
                2.0,
                basis("col-2"),
                Json::Object(Map::new()),
                surveyed("plan-two", b"two"),
                &prior,
            )
            .unwrap();
        let third = plans
            .remember(
                3.0,
                basis("col-3"),
                Json::Object(Map::new()),
                surveyed("plan-three", b"three"),
                &prior,
            )
            .unwrap();
        assert_eq!(plans.len(), 2);
        assert!(
            plans
                .checked(
                    3.0,
                    "corpus-1",
                    &first.id,
                    &first.basis,
                    &first.consent,
                    &prior,
                )
                .unwrap_err()
                .contains("superseded")
        );
        assert!(
            plans
                .checked(
                    20.0,
                    "corpus-1",
                    &second.id,
                    &second.basis,
                    &second.consent,
                    &prior,
                )
                .unwrap_err()
                .contains("expired")
        );
        assert!(
            plans
                .checked(
                    20.0,
                    "corpus-1",
                    &third.id,
                    &third.basis,
                    &third.consent,
                    &prior,
                )
                .unwrap_err()
                .contains("expired")
        );
        assert!(plans.is_empty());
    }

    #[test]
    fn confirm_rechecks_binding_consent_and_record_fingerprint() {
        let mut plans = Plans::production();
        let prior = BTreeMap::new();
        let plan = plans
            .remember(
                1.0,
                basis("col-1"),
                serde_json::json!({"sensitive": {}}),
                surveyed("plan-check", b"one"),
                &prior,
            )
            .unwrap();
        let preview = plan.preview(false);
        assert_eq!(preview["plan"], plan.id);
        assert_eq!(preview["counts"]["new"], 1);
        assert_eq!(preview["admit"][0]["path"], "note.txt");
        assert_eq!(preview["can_confirm"], true);
        let mut changed = plan.basis.clone();
        changed.binding = "bnd-2".into();
        assert!(
            plans
                .checked(2.0, "corpus-1", &plan.id, &changed, &plan.consent, &prior)
                .unwrap_err()
                .contains("binding")
        );
        assert!(
            plans
                .checked(
                    2.0,
                    "corpus-1",
                    &plan.id,
                    &plan.basis,
                    &serde_json::json!({"sensitive": {".env": "include"}}),
                    &prior,
                )
                .unwrap_err()
                .contains("matching")
        );
        let moved = BTreeMap::from([(
            "note.txt".into(),
            source_sweep::Prior {
                admission: "adm-later".into(),
                observation: Map::new(),
            },
        )]);
        assert!(
            plans
                .checked(
                    2.0,
                    "corpus-1",
                    &plan.id,
                    &plan.basis,
                    &plan.consent,
                    &moved,
                )
                .unwrap_err()
                .contains("record changed")
        );
        assert!(
            plans
                .checked(
                    2.0,
                    "corpus-1",
                    &plan.id,
                    &plan.basis,
                    &plan.consent,
                    &prior,
                )
                .is_ok()
        );
        plans.finish("corpus-1", &plan.id);
        assert!(plans.is_empty());
    }

    #[test]
    fn aggregate_private_bytes_have_a_fixed_process_bound() {
        let mut plans = Plans::new(Limits {
            ttl_s: 10.0,
            plans: 2,
            bytes: 3,
        })
        .unwrap();
        assert!(
            plans
                .remember(
                    1.0,
                    basis("col-1"),
                    Json::Null,
                    surveyed("plan-budget", b"four"),
                    &BTreeMap::new(),
                )
                .unwrap_err()
                .contains("3 staged bytes")
        );
        assert!(plans.is_empty());
    }

    #[test]
    fn sqlite_withheld_columns_keep_or_widen_without_false_content_change() {
        let root = root("sqlite-compare");
        let prior = serde_json::json!({
            "relations": [],
            "native": {"kind": "row", "withheld_fields": ["secret"],
                       "field_digests": {"id": "one", "name": "same"}}
        })
        .as_object()
        .unwrap()
        .clone();
        let narrower = serde_json::json!({
            "relations": [],
            "native": {"kind": "row", "withheld_fields": ["secret", "note"],
                       "field_digests": {"id": "one", "name": "same"}}
        })
        .as_object()
        .unwrap()
        .clone();
        let wider = serde_json::json!({
            "relations": [],
            "native": {"kind": "row", "withheld_fields": [],
                       "field_digests": {"id": "one", "name": "same", "secret": "now"}}
        })
        .as_object()
        .unwrap()
        .clone();
        let exchanged = serde_json::json!({
            "relations": [],
            "native": {"kind": "row", "withheld_fields": ["note"],
                       "field_digests": {"id": "one", "name": "same", "secret": "now"}}
        })
        .as_object()
        .unwrap()
        .clone();
        assert_eq!(sqlite_change(&root, &prior, &narrower), Some("kept"));
        assert_eq!(sqlite_change(&root, &prior, &wider), Some("widened"));
        assert_eq!(sqlite_change(&root, &prior, &exchanged), Some("widened"));
    }

    #[test]
    fn relational_preview_counts_rows_not_schema_or_snapshot_envelopes() {
        let brain = root("sqlite-preview-counts");
        let snapshot = br#"{"rows":[{"id":1},{"id":2}]}"#.to_vec();
        let snapshot_digest = hex(Sha256::digest(&snapshot).as_slice());
        let mut survey = Survey::default();
        survey.bytes.insert(snapshot_digest.clone(), snapshot);
        for value in [
            serde_json::json!({"object": "table/schema", "digest": "a", "size": 1,
                               "native": {"kind": "schema"}}),
            serde_json::json!({"object": "table/row/1", "digest": "b", "size": 1,
                               "native": {"kind": "row"}}),
            serde_json::json!({"object": "table/snapshot", "digest": snapshot_digest, "size": 29,
                               "native": {"kind": "snapshot"}}),
        ] {
            survey.observations.push(value.as_object().unwrap().clone());
        }
        let mut sqlite_basis = basis("sqlite-counts");
        sqlite_basis.source = "sqlite:sqlite-counts".into();
        let mut plans = Plans::production();
        let plan = plans
            .remember(
                1.0,
                sqlite_basis,
                Json::Null,
                survey,
                &BTreeMap::new(),
            )
            .unwrap();
        assert_eq!(plan.relational_new_counts(&brain).unwrap(), (3, 1));
    }

    #[test]
    fn overflow_spills_privately_then_is_verified_retained_and_removed() {
        let brain = root("spill-brain");
        let folder = root("spill-source");
        std::fs::write(folder.join("a.txt"), b"aaaa").unwrap();
        std::fs::write(folder.join("b.txt"), b"bbbb").unwrap();
        let stage = root("spill-cache")
            .join("filesystem-stages")
            .join("corpus-hash")
            .join("0".repeat(64));
        std::fs::create_dir_all(&stage).unwrap();
        let survey = crate::source_filesystem::survey_with_spill(
            &folder,
            &crate::source_filesystem::Scope {
                include: vec!["*".into()],
                exclude: vec![],
            },
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeMap::new(),
            crate::source_filesystem::Bounds {
                files: 10,
                staged_bytes: 8,
            },
            &crate::source_filesystem::NoProgress,
            crate::source_filesystem::Spill {
                brain: &brain,
                directory: &stage,
                memory_bytes: 4,
            },
        )
        .unwrap();
        assert_eq!(survey.memory_bytes(), 4);
        assert_eq!(survey.staged_bytes(), 8);
        assert_eq!(survey.spilled.len(), 1);
        assert!(stage.join(survey.spilled.keys().next().unwrap()).is_file());

        let mut plans = Plans::new(Limits {
            ttl_s: 10.0,
            plans: 2,
            bytes: 4,
        })
        .unwrap();
        let plan = plans
            .remember(
                1.0,
                basis("col-spill"),
                Json::Null,
                survey,
                &BTreeMap::new(),
            )
            .unwrap();
        assert_eq!(retain(&brain, &plan.survey).unwrap().len(), 2);
        let spilled = plan.survey.spilled.values().next().unwrap().0.clone();
        std::fs::write(&spilled, b"xxxx").unwrap();
        assert!(
            retain(&brain, &plan.survey)
                .unwrap_err()
                .contains("integrity")
        );
        plans.finish("corpus-1", &plan.id);
        assert!(
            stage.exists(),
            "the caller's Arc still pins the private stage"
        );
        drop(plan);
        assert!(!stage.exists());
    }
}
