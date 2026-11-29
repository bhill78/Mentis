//! Bounded verification of immutable Perspective inputs.
//!
//! This is the record-side half of `mentis.magnet.perspectives_evidence.Closure`: every node is an
//! Admission point read, every byte is verified before JSON is trusted, and native packages may
//! only name more immutable dependencies inside one 32-reference / 8-MiB closure.  It grants no
//! authority and follows no incidental reference in captured prose.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use mentis_record::write::{Txn, WriteError};
use mentis_record::{Flow, Param, Row, Value};
use serde_json::Value as Json;
use sha2::{Digest, Sha256};

pub const MAX_REFS: usize = 32;
pub const MAX_BYTES: usize = 8 * 1024 * 1024;

pub const ADMISSION: &str = "SELECT family,body FROM entry WHERE id=?1";
pub const PURGED: &str = "SELECT 1 FROM entry INDEXED BY idx_entry_link_to \
    WHERE link_to=?1 AND link_relation='purged' LIMIT 1";
pub const BATCH_EVENT: &str = "SELECT actor,turn,at,about,detail FROM operational \
    INDEXED BY idx_operational_conversation WHERE conversation=?1 AND act='magnet-extracted' \
    AND json_extract(detail,'$.magnet')=?2 AND EXISTS \
    (SELECT 1 FROM json_each(about) WHERE value=?3) ORDER BY seq LIMIT 2";

fn text(row: &dyn Row, at: usize) -> Option<String> {
    row.value(at).ok()?.text().map(str::to_owned)
}

fn refusal(code: &str, error: &str, extra: Json) -> WriteError {
    let mut value = serde_json::json!({"refused": true, "code": code, "error": error});
    if let (Some(value), Some(extra)) = (value.as_object_mut(), extra.as_object()) {
        value.extend(extra.clone());
    }
    WriteError::Refused {
        detail: value.to_string(),
    }
}

fn valid_ref(reference: &str) -> bool {
    let Some(tail) = reference.strip_prefix("adm-") else {
        return false;
    };
    (6..=40).contains(&tail.len()) && tail.bytes().all(|byte| byte.is_ascii_alphanumeric())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Descriptor {
    pub reference: String,
    pub digest: String,
    pub size: usize,
    pub media_type: String,
    pub door: String,
    pub source: String,
    body: Json,
}

impl Descriptor {
    pub fn json(&self) -> Json {
        serde_json::json!({
            "ref": self.reference, "digest": self.digest, "size": self.size,
            "media_type": self.media_type,
        })
    }
}

fn descriptor(tx: &mut Txn<'_>, reference: &str) -> Result<Descriptor, WriteError> {
    if !valid_ref(reference) {
        return Err(refusal(
            "invalid-reference",
            "an input must name an immutable artifact Admission",
            serde_json::json!({"ref": reference}),
        ));
    }
    let mut family = None;
    let mut body = Json::Null;
    tx.query(ADMISSION, &[Param::Text(reference)], &mut |row| {
        family = text(row, 0);
        body = text(row, 1)
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or(Json::Null);
        Ok(Flow::Stop)
    })?;
    let mut purged = false;
    tx.query(PURGED, &[Param::Text(reference)], &mut |_row| {
        purged = true;
        Ok(Flow::Stop)
    })?;
    let envelope = body.get("envelope").and_then(Json::as_object);
    let digest = body
        .get("locator")
        .and_then(Json::as_str)
        .and_then(|value| value.strip_prefix("sha256:"));
    let size = envelope
        .and_then(|value| value.get("size"))
        .and_then(Json::as_u64)
        .and_then(|value| usize::try_from(value).ok());
    let readable = family.as_deref() == Some("admission")
        && !purged
        && body.get("content").and_then(Json::as_str) == Some("held")
        && digest.is_some_and(|value| {
            value.len() == 64
                && value
                    .bytes()
                    .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
        })
        && size.is_some();
    if !readable {
        let state = if family.is_none() {
            "unknown"
        } else if family.as_deref() != Some("admission") {
            "not-an-artifact"
        } else if purged {
            "purged"
        } else {
            "not-held"
        };
        return Err(refusal(
            "input-unreadable",
            "a required immutable input is missing, purged or unreadable",
            serde_json::json!({"ref": reference, "state": state}),
        ));
    }
    Ok(Descriptor {
        reference: reference.into(),
        digest: digest.unwrap().into(),
        size: size.unwrap(),
        media_type: body
            .get("payload_type")
            .and_then(Json::as_str)
            .unwrap_or("application/octet-stream")
            .into(),
        door: envelope
            .and_then(|value| value.get("door"))
            .and_then(Json::as_str)
            .unwrap_or("")
            .into(),
        source: body
            .get("source")
            .and_then(Json::as_str)
            .unwrap_or("")
            .into(),
        body,
    })
}

pub fn recorded_descriptor(tx: &mut Txn<'_>, reference: &str) -> Result<Json, WriteError> {
    descriptor(tx, reference).map(|value| value.json())
}

/// Verify and read one native package without following its dependency edges. Summary context
/// quotes prior interpretations as untrusted text; their historical graphs confer no new reach.
pub fn native_leaf(
    tx: &mut Txn<'_>, root: &Path, brain: &str, mid: &str, reference: &str,
    expected: Option<&Json>, remaining: usize, kind: &str,
) -> Result<(Json, Json, usize), WriteError> {
    let held = descriptor(tx, reference)?;
    if !expected_matches(expected, &held) {
        return Err(refusal("dependency-mismatch", "the recorded answer descriptor disagrees", Json::Null));
    }
    let raw = bytes(root, &held, remaining)?;
    let object: Json = serde_json::from_slice(&raw).unwrap_or(Json::Null);
    if held.door != "magnet-perspective"
        || held.source != format!("magnet-perspective:{mid}")
        || object.get("format").and_then(Json::as_str) != Some("mentis.magnet-perspective")
        || object.get("version").and_then(Json::as_i64) != Some(1)
        || object.get("brain").and_then(Json::as_str) != Some(brain)
        || object.get("magnet").and_then(Json::as_str) != Some(mid)
        || object.get("kind").and_then(Json::as_str) != Some(kind)
    {
        return Err(refusal("wrong-package",
            "this is not the expected immutable Perspective package", Json::Null));
    }
    Ok((held.json(), object, raw.len()))
}

fn bytes(root: &Path, descriptor: &Descriptor, remaining: usize) -> Result<Vec<u8>, WriteError> {
    if descriptor.size > remaining {
        return Err(refusal(
            "byte-limit",
            "the complete input package exceeds the 8 MiB (8388608 byte) limit",
            serde_json::json!({"ref": descriptor.reference, "size": descriptor.size,
                "limit": MAX_BYTES}),
        ));
    }
    let path = root
        .join("artifacts")
        .join("sha256")
        .join(&descriptor.digest[..2])
        .join(&descriptor.digest);
    let raw = std::fs::read(path).map_err(|_| {
        refusal(
            "input-unreadable",
            "a required immutable input's bytes could not be verified",
            serde_json::json!({"ref": descriptor.reference}),
        )
    })?;
    let actual: String = Sha256::digest(&raw)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    if raw.len() != descriptor.size || actual != descriptor.digest {
        return Err(refusal(
            "input-unreadable",
            "a required immutable input's bytes could not be verified",
            serde_json::json!({"ref": descriptor.reference}),
        ));
    }
    Ok(raw)
}

fn expected_matches(expected: Option<&Json>, descriptor: &Descriptor) -> bool {
    expected.is_none_or(|expected| {
        expected
            .get("digest")
            .and_then(Json::as_str)
            .is_none_or(|value| value == descriptor.digest)
            && expected
                .get("size")
                .and_then(Json::as_u64)
                .is_none_or(|value| value == descriptor.size as u64)
    })
}

#[derive(Debug)]
pub struct Closure {
    root: PathBuf,
    brain: String,
    magnet: String,
    conversation: String,
    reserve_refs: usize,
    order: Vec<String>,
    nodes: HashMap<String, Descriptor>,
    objects: HashMap<String, Json>,
    raw: HashMap<String, Vec<u8>>,
    active: HashSet<String>,
    edges: Vec<Json>,
    bytes: usize,
    inspected: usize,
}

impl Closure {
    pub fn new(
        root: &Path,
        brain: &str,
        magnet: &str,
        conversation: &str,
        reserve_refs: usize,
    ) -> Self {
        Self {
            root: root.into(),
            brain: brain.into(),
            magnet: magnet.into(),
            conversation: conversation.into(),
            reserve_refs,
            order: Vec::new(),
            nodes: HashMap::new(),
            objects: HashMap::new(),
            raw: HashMap::new(),
            active: HashSet::new(),
            edges: Vec::new(),
            bytes: 0,
            inspected: 0,
        }
    }

    pub fn add(
        &mut self,
        tx: &mut Txn<'_>,
        reference: &str,
        expected: Option<&Json>,
        parent: Option<&str>,
    ) -> Result<(), WriteError> {
        if self.active.contains(reference) {
            return Err(refusal(
                "dependency-cycle",
                "the input dependency graph has an active-stack cycle",
                serde_json::json!({"ref": reference, "parent": parent}),
            ));
        }
        if let Some(parent) = parent {
            self.edges
                .push(serde_json::json!({"from": parent, "to": reference}));
        }
        if let Some(held) = self.nodes.get(reference) {
            if !expected_matches(expected, held) {
                return Err(refusal(
                    "dependency-mismatch",
                    "two dependency edges disagree about the immutable input",
                    serde_json::json!({"ref": reference}),
                ));
            }
            return Ok(());
        }
        self.inspected += 1;
        if self.nodes.len() + self.reserve_refs >= MAX_REFS {
            return Err(refusal(
                "reference-limit",
                "the complete input package exceeds 32 distinct artifact Admissions",
                serde_json::json!({"inspected": self.inspected, "limit": MAX_REFS}),
            ));
        }
        let held = descriptor(tx, reference)?;
        if !expected_matches(expected, &held) {
            return Err(refusal(
                "dependency-mismatch",
                "a dependency no longer matches its immutable descriptor",
                serde_json::json!({"ref": reference}),
            ));
        }
        let raw = bytes(&self.root, &held, MAX_BYTES - self.bytes)?;
        self.bytes += raw.len();
        let object: Json = serde_json::from_slice(&raw).unwrap_or(Json::Null);
        self.order.push(reference.into());
        self.nodes.insert(reference.into(), held.clone());
        self.raw.insert(reference.into(), raw);
        self.active.insert(reference.into());
        let dependencies = if held.door == "magnet-perspective" {
            if held.source != format!("magnet-perspective:{}", self.magnet)
                || object.get("format").and_then(Json::as_str) != Some("mentis.magnet-perspective")
                || object.get("version").and_then(Json::as_i64) != Some(1)
                || object.get("brain").and_then(Json::as_str) != Some(&self.brain)
                || object.get("magnet").and_then(Json::as_str) != Some(&self.magnet)
            {
                return Err(refusal(
                    "wrong-package",
                    "this is not an immutable Perspective package for this Brain and Magnet",
                    serde_json::json!({"ref": reference}),
                ));
            }
            match object.get("dependencies") {
                None => Vec::new(),
                Some(value) => value.as_array().cloned().ok_or_else(|| {
                    refusal(
                        "invalid-dependencies",
                        "a Perspective package has invalid dependency edges",
                        serde_json::json!({"ref": reference}),
                    )
                })?,
            }
        } else if held.door == "magnet-extract" {
            let mut rows = Vec::new();
            tx.query(
                BATCH_EVENT,
                &[
                    Param::Text(&self.conversation),
                    Param::Text(&self.magnet),
                    Param::Text(reference),
                ],
                &mut |row| {
                    let at = match row.value(2).ok() {
                        Some(Value::Integer(value)) => Json::from(value),
                        Some(Value::Real(value)) if value.is_finite() => Json::from(value),
                        _ => Json::Null,
                    };
                    rows.push((
                        text(row, 0).unwrap_or_default(),
                        text(row, 1).unwrap_or_default(),
                        at,
                        text(row, 3)
                            .and_then(|raw| serde_json::from_str(&raw).ok())
                            .unwrap_or(Json::Null),
                        text(row, 4)
                            .and_then(|raw| serde_json::from_str(&raw).ok())
                            .unwrap_or(Json::Null),
                    ));
                    Ok(Flow::Continue)
                },
            )?;
            let valid = rows.len() == 1
                && crate::handlers::magnet_collection::verify_batch(
                    &self.root,
                    &self.magnet,
                    rows[0].0.clone(),
                    rows[0].1.clone(),
                    rows[0].2.clone(),
                    rows[0].3.clone(),
                    rows[0].4.clone(),
                    &held.body,
                );
            if held.source != format!("magnet:{}", self.magnet) || !valid {
                return Err(refusal(
                    "invalid-batch",
                    "the retained batch's captured definition, operation or ranges are invalid",
                    serde_json::json!({"ref": reference}),
                ));
            }
            let mut found = Vec::new();
            attachments(object.get("page").unwrap_or(&Json::Null), &mut found);
            found
                .into_iter()
                .map(|reference| serde_json::json!({"ref": reference}))
                .collect()
        } else {
            Vec::new()
        };
        if dependencies.len() > MAX_REFS {
            return Err(refusal(
                "invalid-dependencies",
                "a Perspective package has invalid dependency edges",
                serde_json::json!({"ref": reference}),
            ));
        }
        self.objects.insert(reference.into(), object);
        for dependency in dependencies {
            let Some(child) = dependency.get("ref").and_then(Json::as_str) else {
                return Err(refusal(
                    "invalid-dependency",
                    "an immutable package contains an unresolved dependency",
                    serde_json::json!({"ref": reference}),
                ));
            };
            self.add(
                tx,
                child,
                dependency.get("digest").is_some().then_some(&dependency),
                Some(reference),
            )?;
        }
        self.active.remove(reference);
        Ok(())
    }

    pub fn descriptor(&self, reference: &str) -> Option<Json> {
        self.nodes.get(reference).map(Descriptor::json)
    }

    pub fn object(&self, reference: &str) -> Option<&Json> {
        self.objects.get(reference)
    }

    pub fn descriptors(&self) -> Vec<Json> {
        self.order.iter().filter_map(|reference| self.nodes.get(reference).map(Descriptor::json)).collect()
    }

    pub fn edges(&self) -> &[Json] {
        &self.edges
    }

    pub fn bytes(&self) -> usize {
        self.bytes
    }

    pub fn summary(&self) -> Json {
        serde_json::json!({"count": self.nodes.len() + self.reserve_refs, "bytes": self.bytes})
    }

}

pub fn references(value: Option<&Json>, label: &str) -> Result<Vec<String>, WriteError> {
    let values = value.and_then(Json::as_array).filter(|values| values.len() <= MAX_REFS + 1)
        .ok_or_else(|| refusal("invalid-references",
            &format!("{label} is a list of at most 33 immutable Admission references"), Json::Null))?;
    let mut found = Vec::new();
    for value in values {
        let reference = value.as_str().filter(|value| valid_ref(value)).ok_or_else(|| {
            refusal("invalid-references",
                &format!("{label} is a list of at most 33 immutable Admission references"), Json::Null)
        })?;
        if !found.iter().any(|held| held == reference) {
            found.push(reference.into());
        }
    }
    Ok(found)
}

fn invalid_selection(error: &str) -> WriteError {
    refusal("invalid-selection", error, Json::Null)
}

fn invalid_range(error: &str) -> WriteError {
    refusal("invalid-range", error, Json::Null)
}

fn integer(value: Option<&Json>) -> Option<i64> {
    value.and_then(Json::as_i64)
}

fn post_text<'a>(row: &'a Json, part: i64) -> Result<&'a str, WriteError> {
    let value = row.get("value").and_then(Json::as_object).ok_or_else(|| {
        invalid_range("the captured post has no such text part")
    })?;
    if let Some(parts) = value.get("parts").and_then(Json::as_array) {
        let part = usize::try_from(part).ok().and_then(|part| parts.get(part))
            .filter(|part| part.get("type").and_then(Json::as_str) == Some("text"))
            .ok_or_else(|| invalid_range("the captured post has no such text part"))?;
        return part.get("text").and_then(Json::as_str)
            .ok_or_else(|| invalid_range("the captured text part is unreadable"));
    }
    if part == 0 && let Some(text) = value.get("text").and_then(Json::as_str) {
        return Ok(text);
    }
    Err(invalid_range("the captured post has no such text part"))
}

fn source_rows<'a>(batch: &'a Json) -> impl Iterator<Item = (&'a Json, &'a Json)> {
    batch.get("page").and_then(|page| page.get("sources")).and_then(Json::as_array)
        .into_iter().flatten().flat_map(|source| {
            source.get("results").and_then(Json::as_array).into_iter().flatten()
                .map(move |row| (source, row))
        })
}

/// Exact retained ranges offered to a Perspective preparation.
///
/// This mirrors `perspectives_evidence.originals`: an omitted/empty selection means every captured
/// text range, held-source offsets remain UTF-8 byte offsets, and duplicate interpretations of one
/// immutable range merge their stances and citation paths without becoming independent support.
pub fn originals(batches: &[(String, Json)], selections: &Json) -> Result<Vec<Json>, WriteError> {
    let supplied = selections.as_array().ok_or_else(|| {
        invalid_selection("selections is a bounded list of captured ranges")
    })?;
    if supplied.len() > 1000 {
        return Err(invalid_selection("selections is a bounded list of captured ranges"));
    }
    let mut choices = supplied.clone();
    if choices.is_empty() {
        for (batch_ref, batch) in batches {
            for (source, row) in source_rows(batch) {
                let source_key = source.get("key").cloned().unwrap_or(Json::Null);
                let item = row.get("id").cloned().unwrap_or(Json::Null);
                let version = row.get("version").cloned().unwrap_or(Json::Null);
                if row.get("kind").and_then(Json::as_str) == Some("file")
                    && row.get("via").and_then(Json::as_str) == Some("held-source")
                {
                    let value = row.get("value").cloned().unwrap_or(Json::Null);
                    choices.push(serde_json::json!({
                        "batch": batch_ref, "source": source_key, "item": item,
                        "version": version, "start": value.get("offset").cloned().unwrap_or(Json::Null),
                        "end": value.get("end").cloned().unwrap_or(Json::Null), "stance": "supporting"
                    }));
                    continue;
                }
                let value = row.get("value").cloned().unwrap_or(Json::Null);
                let parts = value.get("parts").and_then(Json::as_array).cloned().unwrap_or_else(|| {
                    value.get("text").and_then(Json::as_str)
                        .map(|text| vec![serde_json::json!({"type": "text", "text": text})])
                        .unwrap_or_default()
                });
                for (part_number, part) in parts.iter().enumerate() {
                    if part.get("type").and_then(Json::as_str) == Some("text")
                        && let Some(text) = part.get("text").and_then(Json::as_str)
                    {
                        choices.push(serde_json::json!({
                            "batch": batch_ref, "source": source_key, "item": item,
                            "version": version, "part": part_number, "start": 0,
                            "end": text.chars().count(), "stance": "supporting"
                        }));
                    }
                }
            }
        }
    }

    let allowed = ["batch", "source", "item", "version", "part", "start", "end", "stance"];
    let mut found: Vec<((Json, String, Option<i64>, i64, i64, &'static str), Json)> = Vec::new();
    for selection in choices {
        let selection = selection.as_object().filter(|value| {
            value.keys().all(|key| allowed.contains(&key.as_str()))
        }).ok_or_else(|| invalid_selection("a selection must name an exact captured original range"))?;
        let batch_ref = selection.get("batch").and_then(Json::as_str).unwrap_or("");
        let batch = batches.iter().find(|(reference, _)| reference == batch_ref)
            .map(|(_, batch)| batch)
            .ok_or_else(|| invalid_range("the selection names a batch outside this question"))?;
        let source_key = selection.get("source");
        let item = selection.get("item");
        let version = selection.get("version");
        let row = source_rows(batch).find_map(|(source, row)| {
            (source.get("key") == source_key && row.get("id") == item && row.get("version") == version)
                .then_some(row)
        }).ok_or_else(|| invalid_range("the selected original version is not in the retained batch"))?;
        let start = integer(selection.get("start"));
        let end = integer(selection.get("end"));
        let stance = selection.get("stance").and_then(Json::as_str);
        if start.is_none_or(|value| value < 0) || end.is_none_or(|value| value < start.unwrap_or(0))
            || !matches!(stance, Some("supporting" | "contradicting" | "context"))
        {
            return Err(invalid_range("the selection has an invalid range or evidence stance"));
        }
        let (start, end, stance) = (start.unwrap(), end.unwrap(), stance.unwrap());
        let (digest, part, unit) = if row.get("kind").and_then(Json::as_str) == Some("file")
            && row.get("via").and_then(Json::as_str) == Some("held-source")
        {
            let value = row.get("value").and_then(Json::as_object)
                .ok_or_else(|| invalid_range("the selected bytes exceed the captured file range"))?;
            let offset = integer(value.get("offset"));
            let finish = integer(value.get("end"));
            let text = value.get("text").and_then(Json::as_str).unwrap_or("");
            if offset.is_none_or(|offset| start < offset) || finish.is_none_or(|finish| end > finish) {
                return Err(invalid_range("the selected bytes exceed the captured file range"));
            }
            let offset = offset.unwrap();
            let raw = text.as_bytes();
            let from = usize::try_from(start - offset).unwrap_or(usize::MAX);
            let through = usize::try_from(end - offset).unwrap_or(usize::MAX);
            if from > raw.len() || through > raw.len() || !text.is_char_boundary(from)
                || !text.is_char_boundary(through)
            {
                return Err(invalid_range("the selected file range splits a UTF-8 character"));
            }
            (value.get("digest").and_then(Json::as_str).unwrap_or("").to_owned(), None, "byte")
        } else {
            let part = integer(selection.get("part")).unwrap_or(0);
            let words = post_text(row, part)?;
            if usize::try_from(end).ok().is_none_or(|end| end > words.chars().count()) {
                return Err(invalid_range("the selected text exceeds its captured original"));
            }
            let digest: String = Sha256::digest(words.as_bytes()).iter()
                .map(|byte| format!("{byte:02x}")).collect();
            (digest, Some(part), "codepoint")
        };
        let key = (version.cloned().unwrap_or(Json::Null), digest.clone(), part, start, end, unit);
        let citation = serde_json::json!({"batch": batch_ref,
            "source": selection.get("source").cloned().unwrap_or(Json::Null),
            "item": selection.get("item").cloned().unwrap_or(Json::Null)});
        if let Some((_, held)) = found.iter_mut().find(|(held, _)| *held == key) {
            let stances = held.get_mut("stances").and_then(Json::as_array_mut).unwrap();
            if !stances.iter().any(|value| value.as_str() == Some(stance)) {
                stances.push(Json::String(stance.into()));
            }
            held.get_mut("citations").and_then(Json::as_array_mut).unwrap().push(citation);
        } else {
            found.push((key, serde_json::json!({
                "version": version.cloned().unwrap_or(Json::Null), "digest": digest,
                "part": part, "start": start, "end": end, "unit": unit,
                "stances": [stance], "citations": [citation]
            })));
        }
    }
    Ok(found.into_iter().map(|(_, value)| value).collect())
}

fn attachments(value: &Json, found: &mut Vec<String>) {
    match value {
        Json::Object(object) => {
            let reference = object
                .get("type")
                .and_then(Json::as_str)
                .filter(|kind| matches!(*kind, "file" | "image" | "artifact"))
                .and_then(|_| object.get("ref"))
                .and_then(Json::as_str)
                .filter(|value| valid_ref(value));
            if let Some(reference) = reference
                && !found.iter().any(|held| held == reference)
            {
                found.push(reference.into());
            }
            for child in object.values() {
                attachments(child, found);
            }
        }
        Json::Array(values) => {
            for child in values {
                attachments(child, found);
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn admission_reference_shape_is_exact() {
        assert!(valid_ref("adm-abcdef"));
        assert!(valid_ref("adm-aB09xyZ"));
        assert!(!valid_ref("adm-short"));
        assert!(!valid_ref("ent-abcdef"));
        assert!(!valid_ref("adm-abcdef_"));
        assert!(!valid_ref(&format!("adm-{}", "a".repeat(41))));
    }

    #[test]
    fn only_structured_artifact_parts_become_batch_dependencies() {
        let value = serde_json::json!({
            "prose": "adm-incidental is only text",
            "parts": [
                {"type": "file", "ref": "adm-abcdef"},
                {"type": "image", "ref": "adm-ghijkl"},
                {"type": "artifact", "ref": "adm-abcdef"},
                {"type": "held-source", "ref": "adm-mnopqr"},
                {"type": "file", "ref": "ent-notone"}
            ]
        });
        let mut found = Vec::new();
        attachments(&value, &mut found);
        assert_eq!(found, ["adm-abcdef", "adm-ghijkl"]);
    }

    #[test]
    fn selections_preserve_codepoint_and_file_byte_identities() {
        let batches = vec![("adm-batch1".into(), serde_json::json!({"page": {"sources": [{
            "key": "source-a", "results": [
                {"id": "post-a", "version": "v1", "value": {"parts": [
                    {"type": "text", "text": "héllo"}]}},
                {"id": "file-a", "version": "v2", "kind": "file", "via": "held-source",
                 "value": {"text": "éx", "offset": 10, "end": 13, "digest": "file-digest"}}
            ]
        }]}}))];
        let selected = serde_json::json!([
            {"batch": "adm-batch1", "source": "source-a", "item": "post-a", "version": "v1",
             "part": 0, "start": 0, "end": 5, "stance": "supporting"},
            {"batch": "adm-batch1", "source": "source-a", "item": "post-a", "version": "v1",
             "part": 0, "start": 0, "end": 5, "stance": "contradicting"},
            {"batch": "adm-batch1", "source": "source-a", "item": "file-a", "version": "v2",
             "start": 10, "end": 12, "stance": "context"}
        ]);
        let got = originals(&batches, &selected).unwrap();
        assert_eq!(got.len(), 2);
        assert_eq!(got[0]["unit"], "codepoint");
        assert_eq!(got[0]["stances"], serde_json::json!(["supporting", "contradicting"]));
        assert_eq!(got[1]["unit"], "byte");
        assert_eq!(got[1]["digest"], "file-digest");
    }

    #[test]
    fn empty_selection_expands_every_captured_text_range() {
        let batches = vec![("adm-batch1".into(), serde_json::json!({"page": {"sources": [{
            "key": "source-a", "results": [{"id": "post-a", "version": "v1",
                "value": {"text": "whole row"}}]
        }]}}))];
        let got = originals(&batches, &serde_json::json!([])).unwrap();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0]["start"], 0);
        assert_eq!(got[0]["end"], 9);
        assert_eq!(got[0]["stances"], serde_json::json!(["supporting"]));
    }
}
