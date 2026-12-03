//! Per-instance, machine-local Source bindings. Paths never enter the Brain.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use mentis_record::{Flow, Param, ReadScope};
use serde_json::{Map, Value as Json};

pub const ENV: &str = "MENTIS_SOURCE_BINDINGS";
pub const SUFFIX: &str = ".source-bindings.json";
const UNBOUND: &str = "unbound";
const DECLARED: &str = "SELECT json_extract(detail, '$.connector') FROM operational \
    INDEXED BY idx_operational_act WHERE act = 'source-collection-declared' \
    AND json_extract(detail, '$.collection') = ?1 ORDER BY seq DESC LIMIT 1";

pub const STATEMENTS: [&str; 1] = [DECLARED];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Folder,
    File,
}

pub fn store_path(brain: &Path) -> PathBuf {
    std::env::var_os(ENV).map(PathBuf::from).unwrap_or_else(|| {
        let mut path = brain.as_os_str().to_os_string();
        path.push(SUFFIX);
        PathBuf::from(path)
    })
}

fn load(path: &Path) -> Result<Json, String> {
    match std::fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(|e| e.to_string()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Json::Object(Map::new())),
        Err(error) => Err(error.to_string()),
    }
}

fn map(value: &mut Json) -> Result<&mut Map<String, Json>, String> {
    value
        .as_object_mut()
        .ok_or_else(|| "the machine-local binding file is not a JSON object".into())
}

fn sorted(value: &Json) -> Json {
    match value {
        Json::Object(values) => Json::Object(
            values
                .iter()
                .map(|(key, value)| (key.clone(), sorted(value)))
                .collect::<BTreeMap<_, _>>()
                .into_iter()
                .collect(),
        ),
        Json::Array(values) => Json::Array(values.iter().map(sorted).collect()),
        value => value.clone(),
    }
}

#[cfg(unix)]
fn replace(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::rename(from, to)
}

#[cfg(windows)]
fn replace(from: &Path, to: &Path) -> std::io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{
        MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW,
    };
    let from: Vec<u16> = from.as_os_str().encode_wide().chain(Some(0)).collect();
    let to: Vec<u16> = to.as_os_str().encode_wide().chain(Some(0)).collect();
    // SAFETY: both arguments are live, NUL-terminated UTF-16 paths.
    if unsafe {
        MoveFileExW(
            from.as_ptr(),
            to.as_ptr(),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
    } == 0
    {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(())
    }
}

fn save(path: &Path, value: &Json) -> Result<(), String> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    let temp = parent.join(format!(".bindings-{}", crate::mars::links::random_hex(6)?));
    let result = (|| {
        std::fs::write(
            &temp,
            serde_json::to_vec_pretty(&sorted(value)).map_err(|e| e.to_string())?,
        )
        .map_err(|e| e.to_string())?;
        replace(&temp, path).map_err(|e| e.to_string())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(temp);
    }
    result
}

#[cfg(unix)]
pub(crate) fn is_reparse(metadata: &std::fs::Metadata) -> bool {
    metadata.file_type().is_symlink()
}

#[cfg(windows)]
pub(crate) fn is_reparse(metadata: &std::fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    metadata.file_type().is_symlink() || metadata.file_attributes() & 0x400 != 0
}

fn checked_root(brain: &Path, root: &Path, kind: Kind) -> Result<PathBuf, String> {
    if !root.is_absolute() {
        return Err(match kind {
            Kind::Folder => "a binding needs an absolute folder path",
            Kind::File => "a file binding needs an absolute path",
        }
        .into());
    }
    let metadata = std::fs::symlink_metadata(root).map_err(|error| match kind {
        Kind::Folder => format!("cannot bind {:?}: {error}", root.as_os_str()),
        Kind::File => format!("cannot bind file: {error}"),
    })?;
    if is_reparse(&metadata) {
        return Err(match kind {
            Kind::Folder => format!(
                "{:?} is a symlink, junction or other reparse point; bind the folder it names instead",
                root.as_os_str()
            ),
            Kind::File => "bind an ordinary file, not a link or reparse point".into(),
        });
    }
    if (kind == Kind::Folder && !metadata.is_dir()) || (kind == Kind::File && !metadata.is_file()) {
        return Err(match kind {
            Kind::Folder => format!("{:?} is not a folder", root.as_os_str()),
            Kind::File => "bind an ordinary file, not a link or reparse point".into(),
        });
    }
    let real = std::fs::canonicalize(root).map_err(|e| e.to_string())?;
    let brain = std::fs::canonicalize(brain).map_err(|e| e.to_string())?;
    if brain.starts_with(&real) || real.starts_with(&brain) {
        return Err("a collection root may not contain the corpus or lie inside it: a sweep would acquire the record itself".into());
    }
    Ok(real)
}

pub fn checked_folder(brain: &Path, root: &Path) -> Result<PathBuf, String> {
    checked_root(brain, root, Kind::Folder)
}

fn check_store(brain: &Path, path: &Path) -> Result<(), String> {
    let brain = std::fs::canonicalize(brain).map_err(|e| e.to_string())?;
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    let candidate = std::fs::canonicalize(parent)
        .map_err(|e| e.to_string())?
        .join(path.file_name().unwrap_or_default());
    if candidate.starts_with(brain) {
        Err("the machine-local binding file may not live inside the corpus; it would travel with it".into())
    } else {
        Ok(())
    }
}

fn now() -> Result<f64, String> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|value| value.as_secs_f64())
        .map_err(|e| e.to_string())
}

pub fn binding(brain: &Path, corpus: &str, collection: &str) -> Result<Option<Json>, String> {
    Ok(load(&store_path(brain))?
        .get(corpus)
        .and_then(|value| value.get(collection))
        .cloned())
}

/// The declaration is durable authority for what kind of location a binding may name.
pub fn declared_connector(
    scope: &mut dyn ReadScope,
    collection: &str,
) -> Result<Option<String>, mentis_record::RecordError> {
    let mut connector = None;
    scope.query(DECLARED, &[Param::Text(collection)], &mut |row| {
        connector = row.value(0)?.text().map(str::to_owned);
        Ok(Flow::Stop)
    })?;
    Ok(connector)
}

/// Bind after the caller has proved the collection is declared and supplied its connector.
#[allow(clippy::too_many_arguments)]
pub fn bind(
    brain: &Path,
    corpus: &str,
    collection: &str,
    connector: &str,
    root: &Path,
    kind: Kind,
    written_by: Option<&str>,
    extra: Option<&Map<String, Json>>,
) -> Result<Json, String> {
    bind_with_token(
        brain, corpus, collection, connector, root, kind, written_by, extra, None,
    )
}

/// Publish a previewed binding token. Used only by new-folder confirmation so the sweep record and
/// the per-instance sidecar name the same opaque binding.
#[allow(clippy::too_many_arguments)]
pub fn bind_prepared(
    brain: &Path,
    corpus: &str,
    collection: &str,
    connector: &str,
    root: &Path,
    kind: Kind,
    written_by: Option<&str>,
    extra: Option<&Map<String, Json>>,
    token: &str,
) -> Result<Json, String> {
    if token.len() != 16
        || !token.starts_with("bnd-")
        || !token[4..].bytes().all(|byte| byte.is_ascii_hexdigit())
    {
        return Err("a prepared binding token is malformed".into());
    }
    bind_with_token(
        brain,
        corpus,
        collection,
        connector,
        root,
        kind,
        written_by,
        extra,
        Some(token),
    )
}

#[allow(clippy::too_many_arguments)]
fn bind_with_token(
    brain: &Path,
    corpus: &str,
    collection: &str,
    connector: &str,
    root: &Path,
    kind: Kind,
    written_by: Option<&str>,
    extra: Option<&Map<String, Json>>,
    prepared: Option<&str>,
) -> Result<Json, String> {
    if kind == Kind::File && connector != "sqlite" {
        return Err("file bindings are for SQLite collections only".into());
    }
    let real = checked_root(brain, root, kind)?;
    let path = store_path(brain);
    check_store(brain, &path)?;
    let mut doc = load(&path)?;
    let mine = map(&mut doc)?
        .entry(corpus)
        .or_insert_with(|| Json::Object(Map::new()))
        .as_object_mut()
        .ok_or_else(|| "this corpus's machine-local bindings are not an object".to_string())?;
    let replaced = mine
        .get(collection)
        .and_then(|value| value.get("binding"))
        .cloned()
        .unwrap_or(Json::Null);
    let token = prepared
        .map(str::to_owned)
        .unwrap_or(format!("bnd-{}", crate::mars::links::random_hex(6)?));
    let mut entry = Map::new();
    entry.insert(
        "root".into(),
        Json::String(real.to_string_lossy().into_owned()),
    );
    entry.insert("binding".into(), Json::String(token.clone()));
    entry.insert("bound_at".into(), Json::from(now()?));
    entry.insert(
        "bound_by".into(),
        written_by.map_or(Json::Null, |value| Json::String(value.into())),
    );
    if let Some(extra) = extra {
        for (key, value) in extra {
            if !["root", "binding", "bound_at", "bound_by"].contains(&key.as_str()) {
                entry.insert(key.clone(), value.clone());
            }
        }
    }
    mine.insert(collection.into(), Json::Object(entry));
    save(&path, &doc)?;
    Ok(serde_json::json!({
        "collection": collection, "binding": token, "replaced": replaced,
        "note": "the path is kept on this machine only; the record will see the binding token, never the path"
    }))
}

pub fn unbind(
    brain: &Path,
    corpus: &str,
    collection: &str,
    written_by: Option<&str>,
) -> Result<Json, String> {
    let path = store_path(brain);
    let mut doc = load(&path)?;
    let was = map(&mut doc)?
        .get_mut(corpus)
        .and_then(Json::as_object_mut)
        .and_then(|values| values.remove(collection));
    if let Some(was) = &was {
        let histories = map(&mut doc)?
            .entry(UNBOUND)
            .or_insert_with(|| Json::Object(Map::new()))
            .as_object_mut()
            .ok_or_else(|| "the machine-local unbound history is not an object".to_string())?;
        let mine = histories
            .entry(corpus)
            .or_insert_with(|| Json::Object(Map::new()))
            .as_object_mut()
            .ok_or_else(|| "this corpus's unbound history is not an object".to_string())?;
        mine.insert(
            collection.into(),
            serde_json::json!({
                "binding": was.get("binding").cloned().unwrap_or(Json::Null),
                "unbound_at": now()?, "unbound_by": written_by,
            }),
        );
    }
    save(&path, &doc)?;
    Ok(serde_json::json!({
        "collection": collection, "unbound": was.is_some(),
        "note": "nothing in the record changed; acquired material and its retained bytes are untouched"
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "mentis-source-bindings-{name}-{}",
            crate::mars::links::random_hex(6).unwrap()
        ));
        std::fs::create_dir_all(&root).unwrap();
        root
    }

    #[test]
    fn copied_brains_with_one_corpus_identity_keep_separate_bindings() {
        if std::env::var_os(ENV).is_some() {
            return;
        }
        let place = folder("copy");
        let original = place.join("original/brain");
        let copied = place.join("copied/brain");
        let source = place.join("source");
        let other = place.join("other");
        for path in [&original, &copied, &source, &other] {
            std::fs::create_dir_all(path).unwrap();
        }
        bind(
            &original,
            "corpus-same",
            "col-a",
            "filesystem",
            &source,
            Kind::Folder,
            Some("owner"),
            None,
        )
        .unwrap();
        assert!(binding(&copied, "corpus-same", "col-a").unwrap().is_none());
        bind(
            &copied,
            "corpus-same",
            "col-a",
            "filesystem",
            &other,
            Kind::Folder,
            Some("owner"),
            None,
        )
        .unwrap();
        assert_ne!(
            binding(&original, "corpus-same", "col-a").unwrap().unwrap()["root"],
            binding(&copied, "corpus-same", "col-a").unwrap().unwrap()["root"]
        );
        assert_eq!(
            unbind(&original, "corpus-same", "col-a", Some("owner")).unwrap()["unbound"],
            true
        );
        assert!(
            binding(&original, "corpus-same", "col-a")
                .unwrap()
                .is_none()
        );
        assert!(binding(&copied, "corpus-same", "col-a").unwrap().is_some());
        std::fs::remove_dir_all(place).unwrap();
    }

    #[test]
    fn a_binding_never_contains_or_sits_inside_the_brain() {
        if std::env::var_os(ENV).is_some() {
            return;
        }
        let place = folder("bounds");
        let brain = place.join("brain");
        let inside = brain.join("source");
        std::fs::create_dir_all(&inside).unwrap();
        let error = bind(
            &brain,
            "corpus-a",
            "col-a",
            "filesystem",
            &inside,
            Kind::Folder,
            None,
            None,
        )
        .unwrap_err();
        assert!(error.contains("may not contain the corpus or lie inside it"));
        assert_eq!(
            bind_prepared(
                &brain,
                "corpus-a",
                "col-a",
                "filesystem",
                &place,
                Kind::Folder,
                None,
                None,
                "bnd-not-hex!",
            )
            .unwrap_err(),
            "a prepared binding token is malformed"
        );
        std::fs::remove_dir_all(place).unwrap();
    }
}
