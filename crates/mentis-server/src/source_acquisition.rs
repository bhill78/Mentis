//! The native folder acquisition seam: private survey bytes become held possession, then one
//! atomic sweep records them, and optional derived work begins only after that commit succeeds.

use std::collections::BTreeSet;
use std::path::Path;

use mentis_record::write::{Txn, WriteError};
use serde_json::{Map, Value as Json};
use sha2::{Digest, Sha256};

use crate::artifacts::{self, Stop};
use crate::source_extraction::{self, Extracted};
use crate::source_filesystem::Survey;
use crate::source_sweep::{self, Applied};

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Publish every privately staged digest into the Brain's held store. A digest is recomputed before
/// any write; the content-addressed store then verifies an already-existing destination too.
pub fn retain(root: &Path, survey: &Survey) -> Result<BTreeSet<String>, String> {
    let mut retained = BTreeSet::new();
    for (digest, data) in &survey.bytes {
        if hex(Sha256::digest(data).as_slice()) != *digest {
            return Err(format!(
                "staged bytes for {digest} failed integrity verification; preview again"
            ));
        }
        let target = source_sweep::blob(root, digest)
            .ok_or_else(|| format!("{digest:?} is not a source digest"))?;
        match artifacts::put(&target, data, digest) {
            Ok(_) => {
                retained.insert(digest.clone());
            }
            Err(Stop::Forward(why)) => return Err(why.into()),
            Err(Stop::Write(error)) => return Err(error.to_string()),
        }
    }
    Ok(retained)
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
    let withheld = survey.withheld.keys().cloned().collect::<BTreeSet<_>>();
    source_sweep::apply_plain(
        tx,
        root,
        now,
        source,
        collection,
        "filesystem",
        &survey.observations,
        |object| survey.examined(object),
        &withheld,
        scope,
        act_detail,
        actor,
        written_by,
    )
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
}
