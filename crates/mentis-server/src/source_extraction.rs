//! Derived Source representations made by optional capability hosts.
//!
//! Nothing here writes the Brain. A successful, identity-checked answer is published under the
//! existing `derived/extractions/<source digest>/<extractor id>` layout. Unavailability publishes
//! nothing and is an ordinary result.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Map, Value as Json};
use sha2::{Digest, Sha256};

use crate::capability_host::{self, Answer};

#[derive(Clone, Debug, PartialEq)]
pub enum Extracted {
    Stored {
        extractor_id: String,
        status: String,
        representation_digest: String,
    },
    Unavailable(String),
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn sha256(bytes: &[u8]) -> String {
    hex(Sha256::digest(bytes).as_slice())
}

fn digest(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn extractor_id(value: &str) -> bool {
    let Some((name, rest)) = value.split_once('@') else {
        return false;
    };
    let Some((version, suffix)) = rest.split_once('+') else {
        return false;
    };
    !name.is_empty()
        && !version.is_empty()
        && suffix.len() == 12
        && name
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || b".-".contains(&byte))
        && version
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b".-".contains(&byte))
        && suffix
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn canonical(value: &Json) -> Result<Vec<u8>, String> {
    serde_json::to_vec(value).map_err(|error| error.to_string())
}

fn identity(name: &str, version: &str, options: &Json, deps: &Json) -> Result<String, String> {
    let body = Json::Object(Map::from_iter([
        ("deps".into(), deps.clone()),
        ("options".into(), options.clone()),
    ]));
    Ok(format!(
        "{name}@{version}+{}",
        &sha256(&canonical(&body)?)[..12]
    ))
}

fn key_dir(root: &Path, source_digest: &str, id: &str) -> PathBuf {
    root.join("derived")
        .join("extractions")
        .join(source_digest)
        .join(id)
}

fn sync_file(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path).map_err(|error| error.to_string())?;
    file.write_all(bytes).map_err(|error| error.to_string())?;
    file.flush().map_err(|error| error.to_string())?;
    file.sync_all().map_err(|error| error.to_string())
}

fn now() -> Result<f64, String> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|value| value.as_secs_f64())
        .map_err(|error| error.to_string())
}

fn load(root: &Path, source_digest: &str, id: &str) -> Result<Option<Extracted>, String> {
    let dir = key_dir(root, source_digest, id);
    if !dir.exists() {
        return Ok(None);
    }
    let mut names = std::fs::read_dir(&dir)
        .map_err(|error| error.to_string())?
        .map(|entry| {
            entry
                .map(|entry| entry.file_name().to_string_lossy().into_owned())
                .map_err(|error| error.to_string())
        })
        .collect::<Result<Vec<_>, _>>()?;
    names.sort();
    if names != ["manifest", "map", "text"] {
        return Err(format!(
            "{id} under {} holds {names:?}, not exactly the extraction files",
            &source_digest[..12]
        ));
    }
    let text = std::fs::read(dir.join("text")).map_err(|error| error.to_string())?;
    let map = std::fs::read(dir.join("map")).map_err(|error| error.to_string())?;
    let manifest: Json = serde_json::from_slice(
        &std::fs::read(dir.join("manifest")).map_err(|error| error.to_string())?,
    )
    .map_err(|error| error.to_string())?;
    if manifest.get("source_digest").and_then(Json::as_str) != Some(source_digest)
        || manifest.get("extractor_id").and_then(Json::as_str) != Some(id)
    {
        return Err("the extraction manifest names another source or identity".into());
    }
    let representation_digest = sha256(&text);
    let map_digest = sha256(&map);
    if manifest.get("representation_digest").and_then(Json::as_str)
        != Some(representation_digest.as_str())
        || manifest.get("map_digest").and_then(Json::as_str) != Some(map_digest.as_str())
    {
        return Err("the stored PDF extraction does not match its manifest digests".into());
    }
    let status = manifest
        .get("status")
        .and_then(Json::as_str)
        .ok_or_else(|| "the extraction manifest has no status".to_string())?;
    Ok(Some(Extracted::Stored {
        extractor_id: id.into(),
        status: status.into(),
        representation_digest,
    }))
}

fn publish(root: &Path, source_digest: &str, answer: Json) -> Result<Extracted, String> {
    if !digest(source_digest) {
        return Err("not a source digest".into());
    }
    let object = answer
        .as_object()
        .ok_or_else(|| "the optional PDF answer is not an object".to_string())?;
    let id = object
        .get("extractor_id")
        .and_then(Json::as_str)
        .filter(|value| extractor_id(value))
        .ok_or_else(|| "the optional PDF answer has no valid extractor identity".to_string())?;
    let name = object
        .get("name")
        .and_then(Json::as_str)
        .ok_or_else(|| "the optional PDF answer has no extractor name".to_string())?;
    let version = object
        .get("extractor_version")
        .and_then(Json::as_str)
        .ok_or_else(|| "the optional PDF answer has no extractor version".to_string())?;
    let options = object
        .get("options")
        .filter(|value| value.is_object())
        .ok_or_else(|| "the optional PDF answer has no options object".to_string())?;
    let deps = object
        .get("deps")
        .filter(|value| value.is_object())
        .ok_or_else(|| "the optional PDF answer has no dependency object".to_string())?;
    if identity(name, version, options, deps)? != id {
        return Err("the optional PDF answer does not hash to its extractor identity".into());
    }
    let text = object
        .get("text")
        .and_then(Json::as_str)
        .ok_or_else(|| "the optional PDF answer has no text".to_string())?;
    let spans = object
        .get("map")
        .filter(|value| value.is_array())
        .ok_or_else(|| "the optional PDF answer has no origin map".to_string())?;
    let status = object
        .get("status")
        .and_then(Json::as_str)
        .filter(|value| {
            matches!(
                value.split(':').next().unwrap_or(""),
                "ok" | "empty" | "failed"
            )
        })
        .ok_or_else(|| "the optional PDF answer has no valid status".to_string())?;
    if object.get("locator_scheme").and_then(Json::as_str) != Some("pdf-page/1") {
        return Err("the optional PDF answer has another locator scheme".into());
    }

    let final_dir = key_dir(root, source_digest, id);
    if let Some(stored) = load(root, source_digest, id)? {
        return Ok(stored);
    }
    let parent = final_dir
        .parent()
        .ok_or_else(|| "an extraction key has no parent".to_string())?;
    std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    let temp = parent.join(format!(".incoming-{}", crate::mars::links::random_hex(16)?));
    std::fs::create_dir(&temp).map_err(|error| error.to_string())?;
    let result = (|| {
        let text_bytes = text.as_bytes();
        let map_bytes = canonical(spans)?;
        let representation_digest = sha256(text_bytes);
        let map_digest = sha256(&map_bytes);
        let manifest = Json::Object(Map::from_iter([
            ("source_digest".into(), Json::String(source_digest.into())),
            ("extractor_id".into(), Json::String(id.into())),
            ("name".into(), Json::String(name.into())),
            ("version".into(), Json::String(version.into())),
            ("options".into(), options.clone()),
            ("deps".into(), deps.clone()),
            ("locator_scheme".into(), Json::String("pdf-page/1".into())),
            (
                "representation_digest".into(),
                Json::String(representation_digest.clone()),
            ),
            ("map_digest".into(), Json::String(map_digest)),
            ("status".into(), Json::String(status.into())),
            ("chars".into(), Json::from(text.chars().count())),
            ("made_at".into(), Json::from(now()?)),
        ]));
        sync_file(&temp.join("text"), text_bytes)?;
        sync_file(&temp.join("map"), &map_bytes)?;
        sync_file(&temp.join("manifest"), &canonical(&manifest)?)?;
        match std::fs::rename(&temp, &final_dir) {
            Ok(()) => {}
            Err(_) if final_dir.join("manifest").is_file() => {
                return load(root, source_digest, id)?
                    .ok_or_else(|| "the competing extraction disappeared".to_string());
            }
            Err(error) => return Err(error.to_string()),
        }
        Ok(Extracted::Stored {
            extractor_id: id.into(),
            status: status.into(),
            representation_digest,
        })
    })();
    if temp.exists() {
        let _ = std::fs::remove_dir_all(&temp);
    }
    result
}

fn extract_pdf_with<F>(
    root: &Path,
    source_digest: &str,
    data: &[u8],
    host: F,
) -> Result<Extracted, String>
where
    F: FnOnce(&[u8]) -> Answer,
{
    if sha256(data) != source_digest {
        return Err("the retained PDF bytes do not match their source digest".into());
    }
    match host(data) {
        Answer::Unavailable(why) => Ok(Extracted::Unavailable(why)),
        Answer::Available(answer) => publish(root, source_digest, answer),
    }
}

/// Extract retained PDF bytes through the optional host. Absence is clean and stores nothing.
pub fn extract_pdf(root: &Path, source_digest: &str, data: &[u8]) -> Result<Extracted, String> {
    extract_pdf_with(root, source_digest, data, capability_host::pdf_text)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn root(name: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "mentis-source-extraction-{name}-{}",
            crate::mars::links::random_hex(6).unwrap()
        ));
        std::fs::create_dir_all(&path).unwrap();
        path
    }

    fn available(text: &str) -> Json {
        let options = serde_json::json!({"call": "pinned"});
        let deps = serde_json::json!({"pypdf": "6.14.2", "unicodedata": "14.0.0"});
        let id = identity("pdf-text", "1", &options, &deps).unwrap();
        serde_json::json!({
            "version": 1, "capability": "pdf-text", "state": "available",
            "extractor_id": id, "name": "pdf-text", "extractor_version": "1",
            "options": options, "deps": deps, "locator_scheme": "pdf-page/1",
            "status": "ok", "text": text,
            "map": [{"start": 0, "end": text.chars().count(),
                     "loc": {"page": 1, "char_start": 0,
                             "char_end": text.chars().count()}}]
        })
    }

    #[test]
    fn unavailable_host_writes_no_derived_state() {
        let root = root("unavailable");
        let data = b"%PDF-x";
        let digest = sha256(data);
        let got = extract_pdf_with(&root, &digest, data, |_| {
            Answer::Unavailable("not installed".into())
        })
        .unwrap();
        assert_eq!(got, Extracted::Unavailable("not installed".into()));
        assert!(!root.join("derived").exists());
    }

    #[test]
    fn available_output_is_identity_checked_and_atomically_stored() {
        let root = root("available");
        let data = b"%PDF-x";
        let digest = sha256(data);
        let got = extract_pdf_with(&root, &digest, data, |_| {
            Answer::Available(available("page\n"))
        })
        .unwrap();
        let Extracted::Stored {
            extractor_id,
            representation_digest,
            ..
        } = got
        else {
            panic!("stored")
        };
        let key = key_dir(&root, &digest, &extractor_id);
        assert_eq!(std::fs::read(key.join("text")).unwrap(), b"page\n");
        let manifest: Json =
            serde_json::from_slice(&std::fs::read(key.join("manifest")).unwrap()).unwrap();
        assert_eq!(manifest["representation_digest"], representation_digest);
        assert_eq!(manifest["source_digest"], digest);
        assert_eq!(manifest["chars"], 5);
        assert_eq!(std::fs::read_dir(key).unwrap().count(), 3);
    }

    #[test]
    fn a_host_cannot_relabel_output_as_another_identity() {
        let root = root("identity");
        let data = b"%PDF-x";
        let digest = sha256(data);
        let mut answer = available("");
        answer["extractor_id"] = Json::String("pdf-text@1+000000000000".into());
        assert!(
            extract_pdf_with(&root, &digest, data, |_| Answer::Available(answer))
                .unwrap_err()
                .contains("does not hash")
        );
        assert!(!root.join("derived").exists());
    }

    #[test]
    fn optional_python_host_output_is_published_in_the_derived_store() {
        let Some(python) = std::env::var_os("MENTIS_PARITY_PYTHON") else {
            return;
        };
        let project = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let words = vec![
            python.to_string_lossy().into_owned(),
            "-c".into(),
            format!(
                "import runpy,sys;sys.path.insert(0,{:?});runpy.run_module('mentis.capability_host',run_name='__main__')",
                project.to_string_lossy()
            ),
        ];
        let root = root("host-round-trip");
        let data = b"%PDF-1.4\nnot a complete PDF";
        let digest = sha256(data);
        let stored = extract_pdf_with(&root, &digest, data, |data| {
            capability_host::pdf_text_with(&words, data)
        })
        .unwrap();
        let Extracted::Stored {
            extractor_id,
            status,
            ..
        } = stored
        else {
            panic!("the parity host is available")
        };
        assert!(status.starts_with("failed:"));
        assert_eq!(
            std::fs::read_to_string(key_dir(&root, &digest, &extractor_id).join("text")).unwrap(),
            ""
        );
        assert!(load(&root, &digest, &extractor_id).unwrap().is_some());
    }
}
