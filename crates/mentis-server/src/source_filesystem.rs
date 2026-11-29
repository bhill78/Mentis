//! Read-only folder surveying for native Source acquisition.
//!
//! Selection is decided from names before bytes are opened. Excluded directories are boundaries
//! and are never entered; links/reparse points are never followed. The caller supplies explicit
//! file and staged-byte bounds, so this foundation has no unbounded walk or staging allocation.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value as Json};
use sha2::{Digest, Sha256};
use unicode_normalization::UnicodeNormalization;

use crate::artifacts::MAX_BYTES;
use crate::source_sweep::Prior;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Scope {
    pub include: Vec<String>,
    pub exclude: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Bounds {
    pub files: usize,
    pub staged_bytes: usize,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Survey {
    pub observations: Vec<Map<String, Json>>,
    pub bytes: BTreeMap<String, Vec<u8>>,
    pub withheld: BTreeMap<String, String>,
    pub visible: Vec<String>,
    pub refused: Vec<Json>,
    pub unexamined: Vec<Json>,
    pub excluded_folders: Vec<String>,
    blocked: Vec<String>,
    scope: Option<Scope>,
}

impl Survey {
    pub fn examined(&self, object: &str) -> bool {
        self.scope.as_ref().is_some_and(|scope| {
            selected(scope, object)
                && !self.blocked.iter().any(|path| {
                    path.is_empty() || object == path || object.starts_with(&format!("{path}/"))
                })
        })
    }
}

fn wildcard(pattern: &str, value: &str) -> bool {
    fn class(pattern: &[char], value: char) -> Option<(bool, usize)> {
        let end = pattern.iter().position(|char| *char == ']')?;
        if end == 0 {
            return None;
        }
        let (negated, mut at) = (matches!(pattern[0], '!' | '^'), 0usize);
        if negated {
            at = 1;
        }
        let mut matched = false;
        while at < end {
            if at + 2 < end && pattern[at + 1] == '-' {
                matched |= pattern[at] <= value && value <= pattern[at + 2];
                at += 3;
            } else {
                matched |= pattern[at] == value;
                at += 1;
            }
        }
        Some((if negated { !matched } else { matched }, end + 1))
    }

    fn matches(
        pattern: &[char],
        value: &[char],
        pi: usize,
        vi: usize,
        memo: &mut BTreeMap<(usize, usize), bool>,
    ) -> bool {
        if let Some(answer) = memo.get(&(pi, vi)) {
            return *answer;
        }
        let answer = if pi == pattern.len() {
            vi == value.len()
        } else {
            match pattern[pi] {
                '*' => {
                    matches(pattern, value, pi + 1, vi, memo)
                        || (vi < value.len() && matches(pattern, value, pi, vi + 1, memo))
                }
                '?' => vi < value.len() && matches(pattern, value, pi + 1, vi + 1, memo),
                '[' if vi < value.len() => match class(&pattern[pi + 1..], value[vi]) {
                    Some((yes, used)) => {
                        yes && matches(pattern, value, pi + 1 + used, vi + 1, memo)
                    }
                    None => value[vi] == '[' && matches(pattern, value, pi + 1, vi + 1, memo),
                },
                literal => {
                    vi < value.len()
                        && literal == value[vi]
                        && matches(pattern, value, pi + 1, vi + 1, memo)
                }
            }
        };
        memo.insert((pi, vi), answer);
        answer
    }

    matches(
        &pattern.chars().collect::<Vec<_>>(),
        &value.chars().collect::<Vec<_>>(),
        0,
        0,
        &mut BTreeMap::new(),
    )
}

fn under(patterns: &[String], path: &str) -> bool {
    let parts: Vec<&str> = path.split('/').collect();
    patterns
        .iter()
        .any(|pattern| (1..=parts.len()).any(|end| wildcard(pattern, &parts[..end].join("/"))))
}

pub fn selected(scope: &Scope, path: &str) -> bool {
    under(&scope.include, path) && !under(&scope.exclude, path)
}

fn excluded_by<'a>(scope: &'a Scope, path: &str) -> Option<&'a str> {
    scope
        .exclude
        .iter()
        .find(|pattern| under(std::slice::from_ref(*pattern), path))
        .map(String::as_str)
}

fn nfc(value: &str) -> String {
    value.nfc().collect()
}

fn git_path(value: &str) -> bool {
    value
        .split('/')
        .any(|part| part.eq_ignore_ascii_case(".git"))
}

fn sensitive_rule(path: &str) -> Option<&'static str> {
    const RULES: [&str; 14] = [
        ".env*",
        "*.pem",
        "*.key",
        "*.p12",
        "*.pfx",
        "id_rsa*",
        "id_ed25519*",
        "*credential*",
        "*secret*",
        ".npmrc",
        ".netrc",
        ".pgpass",
        "*.kdbx",
        "*service*account*.json",
    ];
    let name = path.rsplit('/').next().unwrap_or(path).to_lowercase();
    RULES.into_iter().find(|rule| wildcard(rule, &name))
}

fn categories(path: &str) -> Vec<&'static str> {
    let logs = ["logs", "*/logs", "*.log"];
    let build = [
        "dist",
        "*/dist",
        "build",
        "*/build",
        "out",
        "*/out",
        "coverage",
        "*/coverage",
        "target",
        "*/target",
        ".next",
        "*/.next",
    ];
    let mut out = Vec::new();
    if logs
        .into_iter()
        .any(|pattern| under(&[pattern.into()], path))
    {
        out.push("logs");
    }
    if build
        .into_iter()
        .any(|pattern| under(&[pattern.into()], path))
    {
        out.push("build");
    }
    out
}

fn encoding(data: &[u8]) -> Json {
    let bom = if data.starts_with(b"\xef\xbb\xbf") {
        Some("utf-8")
    } else if data.starts_with(b"\xff\xfe\0\0") {
        Some("utf-32-le")
    } else if data.starts_with(b"\0\0\xfe\xff") {
        Some("utf-32-be")
    } else if data.starts_with(b"\xff\xfe") {
        Some("utf-16-le")
    } else if data.starts_with(b"\xfe\xff") {
        Some("utf-16-be")
    } else {
        None
    };
    let utf8 = std::str::from_utf8(data).is_ok();
    let nul = data.contains(&0);
    serde_json::json!({"bom": bom, "utf8_strict": utf8, "nul": nul, "text": utf8 && !nul})
}

fn media_type(path: &str) -> &'static str {
    match path
        .rsplit('.')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase()
        .as_str()
    {
        "txt" | "md" | "markdown" | "log" => "text/plain",
        "csv" => "text/csv",
        "json" => "application/json",
        "pdf" => "application/pdf",
        "html" | "htm" => "text/html",
        "xml" => "application/xml",
        "yaml" | "yml" => "application/yaml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "svg" => "image/svg+xml",
        "zip" => "application/zip",
        _ => "application/octet-stream",
    }
}

#[cfg(unix)]
fn same_file(before: &std::fs::Metadata, after: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    before.dev() == after.dev() && before.ino() == after.ino()
}

#[cfg(windows)]
fn same_file(before: &std::fs::Metadata, after: &std::fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    before.file_size() == after.file_size()
        && before.last_write_time() == after.last_write_time()
        && before.creation_time() == after.creation_time()
}

fn read_exact(
    path: &Path,
    before: &std::fs::Metadata,
    root: &Path,
) -> Result<Option<Vec<u8>>, String> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW);
    }
    let mut file = options.open(path).map_err(|error| error.to_string())?;
    let after = file.metadata().map_err(|error| error.to_string())?;
    if !after.is_file() || !same_file(before, &after) {
        return Err("replaced while being read".into());
    }
    let opened = opened_path(&file, path).map_err(|error| error.to_string())?;
    if !opened.starts_with(root) {
        return Err("resolved outside the bound folder".into());
    }
    let mut data = Vec::with_capacity((after.len() as usize).min(MAX_BYTES + 1));
    file.by_ref()
        .take((MAX_BYTES + 1) as u64)
        .read_to_end(&mut data)
        .map_err(|error| error.to_string())?;
    Ok((data.len() <= MAX_BYTES).then_some(data))
}

#[cfg(target_os = "linux")]
fn opened_path(file: &File, _path: &Path) -> std::io::Result<PathBuf> {
    use std::os::fd::AsRawFd;
    std::fs::canonicalize(format!("/proc/self/fd/{}", file.as_raw_fd()))
}

#[cfg(not(target_os = "linux"))]
fn opened_path(_file: &File, path: &Path) -> std::io::Result<PathBuf> {
    std::fs::canonicalize(path)
}

fn refused(path: &str, reason: impl Into<String>) -> Json {
    serde_json::json!({"path": path, "reason": reason.into()})
}

/// Survey one folder without writing the held store or record.
pub fn survey(
    root: &Path,
    scope: &Scope,
    prior: &BTreeMap<String, Prior>,
    sensitive: &BTreeMap<String, String>,
    category_decisions: &BTreeMap<String, String>,
    bounds: Bounds,
) -> Result<Survey, String> {
    if category_decisions.iter().any(|(category, choice)| {
        !matches!(category.as_str(), "logs" | "build")
            || !matches!(choice.as_str(), "include" | "exclude")
    }) {
        return Err("category decisions map logs or build to include or exclude".into());
    }
    if sensitive.iter().any(|(path, choice)| {
        path.is_empty()
            || path.contains('\\')
            || path.starts_with('/')
            || path.contains(':')
            || path.split('/').any(|part| matches!(part, "" | "." | ".."))
            || sensitive_rule(path).is_none()
            || !matches!(choice.as_str(), "include" | "exclude")
    }) {
        return Err(
            "each sensitive decision needs a credential-like relative path and include or exclude"
                .into(),
        );
    }
    let root = std::fs::canonicalize(root).map_err(|error| error.to_string())?;
    let mut out = Survey {
        scope: Some(scope.clone()),
        ..Survey::default()
    };
    let mut stack = vec![(String::new(), root.clone())];
    let mut identities: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut files = Vec::new();
    while let Some((relative, directory)) = stack.pop() {
        let metadata = std::fs::symlink_metadata(&directory).map_err(|error| error.to_string())?;
        if metadata.file_type().is_symlink() {
            out.unexamined
                .push(refused(&relative, "folder replaced by a reparse point"));
            out.blocked.push(nfc(&relative));
            continue;
        }
        if !std::fs::canonicalize(&directory).is_ok_and(|path| path.starts_with(&root)) {
            out.unexamined
                .push(refused(&relative, "resolves outside the bound folder"));
            out.blocked.push(nfc(&relative));
            continue;
        }
        let entries = match std::fs::read_dir(&directory) {
            Ok(entries) => entries,
            Err(error) => {
                out.unexamined.push(refused(
                    &relative,
                    format!("folder could not be listed ({})", error.kind()),
                ));
                out.blocked.push(nfc(&relative));
                continue;
            }
        };
        let mut entries = entries
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| error.to_string())?;
        entries.sort_by_key(std::fs::DirEntry::file_name);
        for entry in entries {
            let name = entry.file_name().to_string_lossy().into_owned();
            let spelled = if relative.is_empty() {
                name
            } else {
                format!("{relative}/{name}")
            };
            let identity = nfc(&spelled);
            let metadata = match std::fs::symlink_metadata(entry.path()) {
                Ok(metadata) => metadata,
                Err(error) => {
                    out.refused.push(refused(
                        &identity,
                        format!("not examined ({})", error.kind()),
                    ));
                    out.blocked.push(identity);
                    continue;
                }
            };
            if metadata.file_type().is_symlink() {
                out.refused.push(refused(
                    &identity,
                    "refused: a symlink, junction or other reparse point; not followed",
                ));
                out.blocked.push(identity);
            } else if metadata.is_dir() {
                if excluded_by(scope, &identity).is_some() {
                    out.excluded_folders.push(identity);
                } else if git_path(&identity) {
                    out.refused.push(refused(
                        &identity,
                        "refused: Git metadata is never acquired through the folder connector",
                    ));
                    out.blocked.push(identity);
                } else {
                    stack.push((spelled, entry.path()));
                }
            } else if !metadata.is_file() {
                out.refused
                    .push(refused(&identity, "refused: not a regular file"));
                out.blocked.push(identity);
            } else if !selected(scope, &identity) {
                out.visible.push(identity);
            } else if git_path(&identity) {
                out.refused.push(refused(
                    &identity,
                    "refused: Git metadata is never acquired through the folder connector",
                ));
                out.blocked.push(identity);
            } else {
                identities
                    .entry(identity.clone())
                    .or_default()
                    .insert(spelled);
                files.push((identity, entry.path(), metadata));
                if files.len() > bounds.files {
                    return Err(format!(
                        "a folder preview is bounded to {} selected files",
                        bounds.files
                    ));
                }
            }
        }
    }
    let clashes: Vec<_> = identities
        .iter()
        .filter(|(_, names)| names.len() > 1)
        .collect();
    if !clashes.is_empty() {
        return Err(format!(
            "{} source identities would come from more than one file",
            clashes.len()
        ));
    }
    if sensitive.keys().any(|path| {
        prior.get(path).is_some_and(|entry| {
            entry.observation.get("state").and_then(Json::as_str) == Some("present")
        })
    }) {
        return Err("previously acquired flagged files cannot be changed by a sensitive decision; revise the scope explicitly".into());
    }
    if sensitive.keys().any(|path| !identities.contains_key(path)) {
        return Err(
            "a sensitive decision does not name a selected file in this preview; preview again"
                .into(),
        );
    }
    files.sort_by(|a, b| a.0.cmp(&b.0));
    let mut staged = 0usize;
    for (identity, path, metadata) in files {
        let previous = prior.get(&identity).is_some_and(|prior| {
            prior.observation.get("state").and_then(Json::as_str) == Some("present")
        });
        if let Some(rule) = sensitive_rule(&identity) {
            let choice = sensitive.get(&identity).map(String::as_str);
            if previous && choice.is_some() {
                return Err("previously acquired flagged files cannot be changed by a sensitive decision; revise the scope explicitly".into());
            }
            if !previous && choice != Some("include") {
                if choice == Some("exclude") {
                    out.visible.push(identity);
                } else {
                    out.withheld.insert(
                        identity,
                        format!(
                            "sensitive file ({rule}): explicit include/exclude decision required"
                        ),
                    );
                }
                continue;
            }
        }
        let evidence_categories = categories(&identity);
        if !previous
            && evidence_categories.iter().any(|category| {
                category_decisions.get(*category).map(String::as_str) == Some("exclude")
            })
        {
            out.visible.push(identity);
            continue;
        }
        let pending: Vec<&str> = evidence_categories
            .into_iter()
            .filter(|category| {
                category_decisions.get(*category).map(String::as_str) != Some("include")
            })
            .collect();
        if !previous && !pending.is_empty() {
            out.withheld.insert(
                identity,
                format!(
                    "evidence category ({}): explicit category include/exclude decision required",
                    pending.join(", ")
                ),
            );
            continue;
        }
        if metadata.len() as usize > MAX_BYTES {
            out.withheld
                .insert(identity, "not acquired: over held limit".into());
            continue;
        }
        let data = match read_exact(&path, &metadata, &root) {
            Ok(Some(data)) => data,
            Ok(None) => {
                out.withheld
                    .insert(identity, "not acquired: over held limit".into());
                continue;
            }
            Err(reason) => {
                out.withheld
                    .insert(identity, format!("not acquired: {reason}"));
                continue;
            }
        };
        staged = staged.saturating_add(data.len());
        if staged > bounds.staged_bytes {
            return Err(format!(
                "a folder preview is bounded to {} staged bytes",
                bounds.staged_bytes
            ));
        }
        let digest: String = Sha256::digest(&data)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        let modified = metadata
            .modified()
            .ok()
            .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|time| time.as_nanos().min(u64::MAX as u128) as u64);
        out.observations.push(
            serde_json::json!({
                "object": identity, "state": "present", "retention": "held",
                "digest": digest, "size": data.len(), "payload_type": media_type(path.to_string_lossy().as_ref()),
                "encoding": encoding(&data), "relations": [],
                "native": {"mtime_ns": modified, "media_type_from": "extension"}
            })
            .as_object().unwrap().clone(),
        );
        out.bytes.entry(digest).or_insert(data);
    }
    out.visible.sort();
    out.excluded_folders.sort();
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn star_crosses_folders_and_exclude_wins_at_ancestors() {
        let scope = Scope {
            include: vec!["*.md".into()],
            exclude: vec!["private".into()],
        };
        assert!(selected(&scope, "docs/a.md"));
        assert!(!selected(&scope, "private/a.md"));
        assert!(wildcard("file[0-9].?", "file7.x"));
    }

    #[test]
    fn survey_never_enters_excluded_or_linked_folders_and_normalises_identity() {
        let root = std::env::temp_dir().join(format!(
            "mentis-fs-survey-{}",
            crate::mars::links::random_hex(6).unwrap()
        ));
        std::fs::create_dir_all(root.join("private")).unwrap();
        std::fs::write(root.join("private/secret.txt"), b"never read").unwrap();
        std::fs::write(root.join("cafe\u{301}.txt"), b"yes").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(root.join("private"), root.join("linked")).unwrap();
        let survey = survey(
            &root,
            &Scope {
                include: vec!["*".into()],
                exclude: vec!["private".into()],
            },
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeMap::new(),
            Bounds {
                files: 10,
                staged_bytes: 1024,
            },
        )
        .unwrap();
        assert_eq!(survey.excluded_folders, ["private"]);
        assert_eq!(survey.observations[0]["object"], "caf\u{e9}.txt");
        #[cfg(unix)]
        assert!(survey.refused.iter().any(|row| row["path"] == "linked"));
    }

    #[test]
    fn sensitive_name_is_not_opened_without_a_decision() {
        let root = std::env::temp_dir().join(format!(
            "mentis-fs-sensitive-{}",
            crate::mars::links::random_hex(6).unwrap()
        ));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join(".env"), b"secret").unwrap();
        let survey = survey(
            &root,
            &Scope {
                include: vec!["*".into()],
                exclude: vec![],
            },
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeMap::new(),
            Bounds {
                files: 10,
                staged_bytes: 0,
            },
        )
        .unwrap();
        assert!(survey.observations.is_empty());
        assert!(survey.bytes.is_empty());
        assert!(survey.withheld[".env"].contains("explicit"));
    }

    #[test]
    fn explicit_excludes_are_visible_and_never_opened() {
        let root = std::env::temp_dir().join(format!(
            "mentis-fs-exclude-{}",
            crate::mars::links::random_hex(6).unwrap()
        ));
        std::fs::create_dir_all(root.join("logs")).unwrap();
        std::fs::write(root.join(".env"), b"secret").unwrap();
        std::fs::write(root.join("logs/run.log"), b"evidence").unwrap();
        let survey = survey(
            &root,
            &Scope {
                include: vec!["*".into()],
                exclude: vec![],
            },
            &BTreeMap::new(),
            &BTreeMap::from([(".env".into(), "exclude".into())]),
            &BTreeMap::from([("logs".into(), "exclude".into())]),
            Bounds {
                files: 10,
                staged_bytes: 0,
            },
        )
        .unwrap();
        assert!(survey.observations.is_empty());
        assert!(survey.bytes.is_empty());
        assert_eq!(survey.visible, [".env", "logs/run.log"]);
    }

    #[test]
    fn decisions_are_strictly_validated() {
        let root = std::env::temp_dir().join(format!(
            "mentis-fs-decisions-{}",
            crate::mars::links::random_hex(6).unwrap()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let scope = Scope {
            include: vec!["*".into()],
            exclude: vec![],
        };
        assert!(
            survey(
                &root,
                &scope,
                &BTreeMap::new(),
                &BTreeMap::from([("plain.txt".into(), "exclude".into())]),
                &BTreeMap::new(),
                Bounds {
                    files: 10,
                    staged_bytes: 0,
                },
            )
            .unwrap_err()
            .contains("credential-like")
        );
        assert!(
            survey(
                &root,
                &scope,
                &BTreeMap::new(),
                &BTreeMap::new(),
                &BTreeMap::from([("unknown".into(), "include".into())]),
                Bounds {
                    files: 10,
                    staged_bytes: 0,
                },
            )
            .unwrap_err()
            .contains("logs or build")
        );
    }
}
