//! Read-only folder surveying for native Source acquisition.
//!
//! Selection is decided from names before bytes are opened. Excluded directories are boundaries
//! and are never entered; links/reparse points are never followed. The caller supplies explicit
//! file and staged-byte bounds, so this foundation has no unbounded walk or staging allocation.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

use blake2::Blake2bVar;
use blake2::digest::{Update, VariableOutput};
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

pub trait SurveyProgress {
    fn folder(&self, relative: &str);
    fn read(&self, bytes: usize);
    fn check(&self) -> Result<(), String>;
}

pub struct NoProgress;

impl SurveyProgress for NoProgress {
    fn folder(&self, _relative: &str) {}
    fn read(&self, _bytes: usize) {}
    fn check(&self) -> Result<(), String> {
        Ok(())
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Survey {
    pub observations: Vec<Map<String, Json>>,
    pub bytes: BTreeMap<String, Vec<u8>>,
    pub(crate) spilled: BTreeMap<String, (PathBuf, usize)>,
    pub(crate) stage_dir: Option<PathBuf>,
    pub withheld: BTreeMap<String, String>,
    pub visible: Vec<String>,
    pub refused: Vec<Json>,
    pub unexamined: Vec<Json>,
    pub excluded_folders: Vec<String>,
    pub sensitive_files: Vec<Json>,
    pub sensitive_decisions: BTreeMap<String, String>,
    pub categories: Vec<Json>,
    pub category_decisions: BTreeMap<String, String>,
    pub not_selected: Json,
    blocked: Vec<String>,
    scope: Option<Scope>,
    capability_examined: Option<CapabilityExamined>,
}

#[derive(Clone, Debug, PartialEq)]
enum CapabilityExamined {
    Git,
    Sqlite {
        coverage: BTreeMap<String, String>,
        source_keys: BTreeMap<String, BTreeSet<String>>,
    },
}

impl Survey {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn from_capability(
        observations: Vec<Map<String, Json>>,
        bytes: BTreeMap<String, Vec<u8>>,
        withheld: BTreeMap<String, String>,
        visible: Vec<String>,
        refused: Vec<Json>,
        unexamined: Vec<Json>,
        connector: &str,
        scope: Scope,
        metadata: &Json,
    ) -> Self {
        let blocked = refused
            .iter()
            .filter_map(|value| value.get("path").and_then(Json::as_str).map(str::to_owned))
            .collect();
        let capability_examined = if connector == "git" {
            Some(CapabilityExamined::Git)
        } else if connector == "sqlite" {
            let coverage = metadata
                .get("coverage")
                .and_then(Json::as_object)
                .map(|values| {
                    values
                        .iter()
                        .filter_map(|(key, value)| {
                            value.as_str().map(|value| (key.clone(), value.to_owned()))
                        })
                        .collect()
                })
                .unwrap_or_default();
            let source_keys = metadata
                .get("source_keys")
                .and_then(Json::as_object)
                .map(|values| {
                    values
                        .iter()
                        .filter_map(|(key, value)| {
                            value.as_array().and_then(|values| {
                                values
                                    .iter()
                                    .map(|value| value.as_str().map(str::to_owned))
                                    .collect::<Option<BTreeSet<_>>>()
                                    .map(|values| (key.clone(), values))
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();
            Some(CapabilityExamined::Sqlite {
                coverage,
                source_keys,
            })
        } else {
            None
        };
        Self {
            observations,
            bytes,
            withheld,
            visible,
            refused,
            unexamined,
            not_selected: Json::Null,
            blocked,
            scope: matches!(connector, "git" | "sqlite").then_some(scope),
            capability_examined,
            ..Self::default()
        }
    }

    pub fn scope(&self) -> Option<&Scope> {
        self.scope.as_ref()
    }

    pub fn examined(&self, object: &str) -> bool {
        let selected = self.scope.as_ref().is_some_and(|scope| {
            selected(scope, object)
                && !self.blocked.iter().any(|path| {
                    path.is_empty() || object == path || object.starts_with(&format!("{path}/"))
                })
        });
        if !selected {
            return false;
        }
        match &self.capability_examined {
            None => true,
            Some(CapabilityExamined::Git) => !object.starts_with(".git/"),
            Some(CapabilityExamined::Sqlite {
                coverage,
                source_keys,
            }) => {
                let table = object.split('/').next().unwrap_or(object);
                if coverage.get(table).map(String::as_str) != Some("complete") {
                    return false;
                }
                let Some(keys) = source_keys.get(table) else {
                    return true;
                };
                let mut hash = Blake2bVar::new(12).expect("BLAKE2b-96 is valid");
                hash.update(object.as_bytes());
                let mut out = [0u8; 12];
                hash.finalize_variable(&mut out).expect("fixed output fits");
                !keys.contains(
                    &out.iter()
                        .map(|byte| format!("{byte:02x}"))
                        .collect::<String>(),
                )
            }
        }
    }

    pub fn can_confirm(&self) -> bool {
        !self.sensitive_files.iter().any(|file| {
            file.get("previously_acquired").and_then(Json::as_bool) == Some(false)
                && file.get("decision").is_none_or(Json::is_null)
        }) && !self.categories.iter().any(|category| {
            category
                .get("new_files")
                .and_then(Json::as_u64)
                .unwrap_or(0)
                > 0
                && category.get("decision").is_none_or(Json::is_null)
        })
    }

    pub(crate) fn staged_bytes(&self) -> usize {
        self.bytes.values().map(Vec::len).sum::<usize>()
            + self.spilled.values().map(|(_, size)| *size).sum::<usize>()
    }

    pub(crate) fn memory_bytes(&self) -> usize {
        self.bytes.values().map(Vec::len).sum()
    }
}

pub struct Spill<'a> {
    pub brain: &'a Path,
    pub directory: &'a Path,
    pub memory_bytes: usize,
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

fn category_patterns(category: &str) -> &'static [&'static str] {
    match category {
        "logs" => &["logs", "*/logs", "*.log"],
        "build" => &[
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
        ],
        _ => &[],
    }
}

fn literal_pattern(path: &str) -> String {
    path.chars()
        .map(|char| match char {
            '[' => "[[]".to_owned(),
            '*' => "[*]".to_owned(),
            '?' => "[?]".to_owned(),
            _ => char.to_string(),
        })
        .collect()
}

fn category_of_pattern(pattern: Option<&str>) -> Option<&'static str> {
    let pattern = pattern?;
    ["logs", "build"]
        .into_iter()
        .find(|category| category_patterns(category).contains(&pattern))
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

fn markdown_body(text: &str) -> Vec<u8> {
    let mut body = text.as_bytes().to_vec();
    let mut opening: Option<(usize, &[u8])> = None;
    let mut at = 0usize;
    while at < body.len() {
        let end = body[at..]
            .iter()
            .position(|byte| *byte == b'\n')
            .map_or(body.len(), |offset| at + offset + 1);
        let line_end = end - usize::from(end > at && body[end - 1] == b'\n');
        let line = &text.as_bytes()[at..line_end];
        if let Some((start, marker)) = opening {
            if line.starts_with(marker) {
                for byte in &mut body[start..end] {
                    if *byte != b'\n' && *byte != b'\r' {
                        *byte = b' ';
                    }
                }
                opening = None;
            }
        } else if line.starts_with(b"```") {
            opening = Some((at, b"```"));
        } else if line.starts_with(b"~~~") {
            opening = Some((at, b"~~~"));
        }
        at = end;
    }
    body
}

fn markdown_destination(body: &[u8], open: usize) -> Option<(String, usize)> {
    if body.get(open) != Some(&b'(') {
        return None;
    }
    let mut at = open + 1;
    while body.get(at).is_some_and(u8::is_ascii_whitespace) {
        at += 1;
    }
    let start = at;
    if body.get(at) == Some(&b'<') {
        at += 1;
        while !matches!(body.get(at), None | Some(b'>') | Some(b'\n') | Some(b'\r')) {
            at += 1;
        }
        if body.get(at) != Some(&b'>') {
            return None;
        }
        at += 1;
    } else {
        while body
            .get(at)
            .is_some_and(|byte| *byte != b')' && !byte.is_ascii_whitespace())
        {
            at += 1;
        }
        if at == start {
            return None;
        }
    }
    let raw = std::str::from_utf8(&body[start..at]).ok()?.to_owned();
    let before_space = at;
    while body.get(at).is_some_and(u8::is_ascii_whitespace) {
        at += 1;
    }
    if body.get(at) != Some(&b')') {
        if at == before_space {
            return None;
        }
        let close = match *body.get(at)? {
            b'\'' => b'\'',
            b'"' => b'"',
            b'(' => b')',
            _ => return None,
        };
        at += 1;
        while !matches!(body.get(at), None | Some(b'\n') | Some(b'\r')) && body[at] != close {
            at += 1;
        }
        if body.get(at) != Some(&close) {
            return None;
        }
        at += 1;
        while body.get(at).is_some_and(u8::is_ascii_whitespace) {
            at += 1;
        }
    }
    (body.get(at) == Some(&b')')).then_some((raw, at + 1))
}

fn markdown_inline(body: &[u8], start: usize, image: bool) -> Option<(String, usize)> {
    let mut at = start + if image { 2 } else { 1 };
    while at < body.len() {
        match body[at] {
            b'\\' => at = at.saturating_add(2),
            b'\n' | b'\r' => return None,
            b'!' if !image && body.get(at + 1) == Some(&b'[') => {
                let (_, end) = markdown_inline(body, at, true)?;
                at = end;
            }
            b']' => return markdown_destination(body, at + 1),
            _ => at += 1,
        }
    }
    None
}

fn percent_decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0usize;
    while at < bytes.len() {
        if bytes[at] == b'%'
            && at + 2 < bytes.len()
            && let (Some(high), Some(low)) = (
                (bytes[at + 1] as char).to_digit(16),
                (bytes[at + 2] as char).to_digit(16),
            )
        {
            out.push(((high << 4) | low) as u8);
            at += 3;
        } else {
            out.push(bytes[at]);
            at += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn normalized_join(source: &str, target: &str) -> String {
    let base = source.rsplit_once('/').map_or("", |(base, _)| base);
    let joined = if base.is_empty() {
        target.to_owned()
    } else {
        format!("{base}/{target}")
    };
    let mut parts = Vec::new();
    for part in joined.split('/') {
        match part {
            "" | "." => {}
            ".." if parts.last().is_some_and(|part| *part != "..") => {
                parts.pop();
            }
            _ => parts.push(part),
        }
    }
    let normalized = parts.join("/");
    nfc(if normalized.is_empty() {
        "."
    } else {
        &normalized
    })
}

fn resolved(source: &str, raw: &str, syntax: &str) -> Map<String, Json> {
    if syntax == "wiki" {
        return serde_json::json!({
            "resolution": "not-resolved", "resolved": null,
            "why": "a wiki link names a note, not a path; resolving it is not built"
        })
        .as_object()
        .unwrap()
        .clone();
    }
    let mut target = raw.trim();
    if target.starts_with('<') && target.ends_with('>') {
        target = &target[1..target.len() - 1];
    }
    let scheme = target.find(':').is_some_and(|colon| {
        let scheme = &target[..colon];
        scheme
            .chars()
            .next()
            .is_some_and(|char| char.is_ascii_alphabetic())
            && scheme
                .chars()
                .all(|char| char.is_ascii_alphanumeric() || matches!(char, '+' | '.' | '-'))
            && !(colon == 1
                && target
                    .as_bytes()
                    .get(2)
                    .is_some_and(|byte| matches!(*byte, b'/' | b'\\')))
    });
    if scheme {
        return serde_json::json!({"resolution": "external", "resolved": null})
            .as_object()
            .unwrap()
            .clone();
    }
    let before_fragment = target.split(['#', '?']).next().unwrap_or_default();
    let target = percent_decode(before_fragment).replace('\\', "/");
    if target.is_empty() {
        return serde_json::json!({"resolution": "same-document", "resolved": null})
            .as_object()
            .unwrap()
            .clone();
    }
    if target.starts_with('/')
        || (target.len() >= 2
            && target.as_bytes()[0].is_ascii_alphabetic()
            && target.as_bytes()[1] == b':')
    {
        return serde_json::json!({"resolution": "absolute", "resolved": null})
            .as_object()
            .unwrap()
            .clone();
    }
    let joined = normalized_join(source, &target);
    if joined == ".." || joined.starts_with("../") {
        serde_json::json!({"resolution": "outside-collection", "resolved": null})
            .as_object()
            .unwrap()
            .clone()
    } else {
        serde_json::json!({"resolution": "in-collection", "resolved": joined})
            .as_object()
            .unwrap()
            .clone()
    }
}

fn markdown_links(source: &str, text: &str) -> Vec<Json> {
    let body = markdown_body(text);
    let mut found: Vec<(usize, &'static str, &'static str, String)> = Vec::new();
    let mut at = 0usize;
    while at < body.len() {
        if body[at] == b'!'
            && body.get(at + 1) == Some(&b'[')
            && let Some((raw, _)) = markdown_inline(&body, at, true)
        {
            found.push((at, "embeds", "inline", raw));
        }
        if body[at] == b'['
            && (at == 0 || body[at - 1] != b'!')
            && let Some((raw, _)) = markdown_inline(&body, at, false)
        {
            found.push((at, "links-to", "inline", raw));
        }
        if at == 0 || body[at - 1] == b'\n' {
            let mut label = at;
            while label < body.len() && label - at < 3 && body[label] == b' ' {
                label += 1;
            }
            if body.get(label) == Some(&b'[')
                && let Some(close) = body[label + 1..]
                    .iter()
                    .position(|byte| *byte == b']' || *byte == b'\n')
                    .filter(|close| *close > 0 && body[label + 1 + close] == b']')
            {
                let mut colon = label + close + 2;
                if body.get(colon) == Some(&b':') {
                    colon += 1;
                    while body.get(colon).is_some_and(u8::is_ascii_whitespace) {
                        colon += 1;
                    }
                    let start = colon;
                    if body.get(colon) == Some(&b'<') {
                        colon += 1;
                        while !matches!(body.get(colon), None | Some(b'>') | Some(b'\n')) {
                            colon += 1;
                        }
                        if body.get(colon) == Some(&b'>') {
                            colon += 1;
                        } else {
                            at += 1;
                            continue;
                        }
                    } else {
                        while body
                            .get(colon)
                            .is_some_and(|byte| !byte.is_ascii_whitespace())
                        {
                            colon += 1;
                        }
                    }
                    if colon > start
                        && let Ok(raw) = std::str::from_utf8(&body[start..colon])
                    {
                        found.push((at, "links-to", "reference", raw.to_owned()));
                    }
                }
            }
        }
        if body[at] == b'[' && body.get(at + 1) == Some(&b'[') && (at == 0 || body[at - 1] != b'!')
            || (body[at] == b'!'
                && body.get(at + 1) == Some(&b'[')
                && body.get(at + 2) == Some(&b'['))
        {
            let content = at + if body[at] == b'!' { 3 } else { 2 };
            if let Some(close) = body[content..]
                .windows(2)
                .position(|pair| pair == b"]]")
                .filter(|close| !body[content..content + close].contains(&b'\n'))
            {
                let raw = std::str::from_utf8(&body[content..content + close])
                    .unwrap_or_default()
                    .split(['|', '#'])
                    .next()
                    .unwrap_or_default()
                    .to_owned();
                found.push((
                    at,
                    if body[at] == b'!' {
                        "embeds"
                    } else {
                        "links-to"
                    },
                    "wiki",
                    raw,
                ));
            }
        }
        at += 1;
    }
    found.sort_by_key(|item| item.0);
    found
        .into_iter()
        .map(|(_, relation, syntax, raw)| {
            let mut value = resolved(source, &raw, syntax);
            value.insert("rel".into(), Json::String(relation.into()));
            value.insert("syntax".into(), Json::String(syntax.into()));
            value.insert("authored".into(), Json::String(raw));
            value.insert("resolver".into(), Json::String("markdown-links/2".into()));
            Json::Object(value)
        })
        .collect()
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
    survey_with_progress(
        root,
        scope,
        prior,
        sensitive,
        category_decisions,
        bounds,
        &NoProgress,
    )
}

pub fn survey_with_progress(
    root: &Path,
    scope: &Scope,
    prior: &BTreeMap<String, Prior>,
    sensitive: &BTreeMap<String, String>,
    category_decisions: &BTreeMap<String, String>,
    bounds: Bounds,
    progress: &dyn SurveyProgress,
) -> Result<Survey, String> {
    survey_inner(
        root,
        scope,
        prior,
        sensitive,
        category_decisions,
        bounds,
        progress,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn survey_with_spill(
    root: &Path,
    scope: &Scope,
    prior: &BTreeMap<String, Prior>,
    sensitive: &BTreeMap<String, String>,
    category_decisions: &BTreeMap<String, String>,
    bounds: Bounds,
    progress: &dyn SurveyProgress,
    spill: Spill<'_>,
) -> Result<Survey, String> {
    survey_inner(
        root,
        scope,
        prior,
        sensitive,
        category_decisions,
        bounds,
        progress,
        Some(spill),
    )
}

#[allow(clippy::too_many_arguments)]
fn survey_inner(
    root: &Path,
    scope: &Scope,
    prior: &BTreeMap<String, Prior>,
    sensitive: &BTreeMap<String, String>,
    category_decisions: &BTreeMap<String, String>,
    bounds: Bounds,
    progress: &dyn SurveyProgress,
    spill: Option<Spill<'_>>,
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
        sensitive_decisions: sensitive.clone(),
        category_decisions: category_decisions.clone(),
        stage_dir: spill.as_ref().map(|spill| spill.directory.to_path_buf()),
        ..Survey::default()
    };
    let mut stack = vec![(String::new(), root.clone())];
    let mut identities: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut files = Vec::new();
    let mut entries_seen = 0usize;
    let mut boundaries = Vec::new();
    let mut unselected: BTreeMap<(Option<String>, Option<String>), usize> = BTreeMap::new();
    while let Some((relative, directory)) = stack.pop() {
        progress.check()?;
        progress.folder(&relative);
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
            progress.check()?;
            entries_seen = entries_seen.saturating_add(1);
            if entries_seen > bounds.files {
                return Err(format!(
                    "a folder preview is bounded to {} discovered entries",
                    bounds.files
                ));
            }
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
                if let Some(pattern) = excluded_by(scope, &identity) {
                    boundaries.push(serde_json::json!({
                        "path": identity, "pattern": pattern,
                        "category": category_of_pattern(Some(pattern)),
                        "contents": "unknown"
                    }));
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
                let pattern = excluded_by(scope, &identity);
                *unselected
                    .entry((
                        category_of_pattern(pattern).map(str::to_owned),
                        pattern.map(str::to_owned),
                    ))
                    .or_default() += 1;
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
    let mut category_new: BTreeMap<&str, Vec<(String, u64)>> =
        BTreeMap::from([("logs", Vec::new()), ("build", Vec::new())]);
    let mut category_admitted: BTreeMap<&str, Vec<String>> =
        BTreeMap::from([("logs", Vec::new()), ("build", Vec::new())]);
    let mut reported_sensitive = BTreeSet::new();
    let mut staged = 0usize;
    for (identity, path, metadata) in files {
        let previous = prior.get(&identity).is_some_and(|prior| {
            prior.observation.get("state").and_then(Json::as_str) == Some("present")
        });
        let evidence_categories = categories(&identity);
        if !previous {
            for category in &evidence_categories {
                category_new
                    .entry(category)
                    .or_default()
                    .push((identity.clone(), metadata.len()));
            }
        }
        if let Some(rule) = sensitive_rule(&identity) {
            let choice = sensitive.get(&identity).map(String::as_str);
            reported_sensitive.insert(identity.clone());
            out.sensitive_files.push(serde_json::json!({
                "path": identity, "size": metadata.len(), "rule": rule,
                "previously_acquired": previous,
                "decision": if previous { None } else { choice }
            }));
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
        if !previous
            && evidence_categories.iter().any(|category| {
                category_decisions.get(*category).map(String::as_str) == Some("exclude")
            })
        {
            out.visible.push(identity);
            continue;
        }
        let pending: Vec<&str> = evidence_categories
            .iter()
            .copied()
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
        let digest: String = Sha256::digest(&data)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        let modified = metadata
            .modified()
            .ok()
            .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|time| time.as_nanos().min(u64::MAX as u128) as u64);
        let encoded = encoding(&data);
        let markdown = identity.to_ascii_lowercase();
        let relations = if (markdown.ends_with(".md") || markdown.ends_with(".markdown"))
            && encoded.get("text").and_then(Json::as_bool) == Some(true)
        {
            markdown_links(&identity, std::str::from_utf8(&data).unwrap_or_default())
        } else {
            Vec::new()
        };
        if !previous {
            for category in &evidence_categories {
                category_admitted
                    .entry(category)
                    .or_default()
                    .push(identity.clone());
            }
        }
        out.observations.push(
            serde_json::json!({
                "object": identity, "state": "present", "retention": "held",
                "digest": digest, "size": data.len(), "payload_type": media_type(path.to_string_lossy().as_ref()),
                "encoding": encoded, "relations": relations,
                "native": {"mtime_ns": modified, "media_type_from": "extension"}
            })
            .as_object().unwrap().clone(),
        );
        progress.read(data.len());
        let already_held = spill.as_ref().is_some_and(|spill| {
            prior.get(&identity).is_some_and(|prior| {
                prior.observation.get("digest").and_then(Json::as_str) == Some(&digest)
                    && crate::source_sweep::blob(spill.brain, &digest)
                        .is_some_and(|path| path.is_file())
            })
        });
        if !already_held && !out.bytes.contains_key(&digest) && !out.spilled.contains_key(&digest) {
            staged = staged.saturating_add(data.len());
            if staged > bounds.staged_bytes {
                return Err(format!(
                    "a folder preview is bounded to {} staged bytes",
                    bounds.staged_bytes
                ));
            }
            if let Some(spill) = &spill
                && out.memory_bytes().saturating_add(data.len()) > spill.memory_bytes
            {
                let target = spill.directory.join(&digest);
                let mut options = std::fs::OpenOptions::new();
                options.write(true).create_new(true);
                #[cfg(unix)]
                {
                    use std::os::unix::fs::OpenOptionsExt;
                    options.mode(0o600);
                }
                use std::io::Write;
                let mut file = options.open(&target).map_err(|error| error.to_string())?;
                file.write_all(&data).map_err(|error| error.to_string())?;
                file.flush().map_err(|error| error.to_string())?;
                file.sync_all().map_err(|error| error.to_string())?;
                out.spilled.insert(digest, (target, data.len()));
            } else {
                out.bytes.insert(digest, data);
            }
        }
    }
    for (identity, entry) in prior {
        if sensitive_rule(identity).is_some()
            && !reported_sensitive.contains(identity)
            && entry.observation.get("state").and_then(Json::as_str) == Some("present")
        {
            let rule = sensitive_rule(identity).expect("checked");
            out.sensitive_files.push(serde_json::json!({
                "path": identity,
                "size": entry.observation.get("size").cloned().unwrap_or(Json::Null),
                "size_from": "record", "rule": rule,
                "previously_acquired": true, "decision": null
            }));
        }
    }
    out.sensitive_files
        .sort_by(|a, b| a["path"].as_str().cmp(&b["path"].as_str()));
    for category in ["logs", "build"] {
        let new = &category_new[category];
        let previously_acquired = prior
            .iter()
            .filter(|(identity, entry)| {
                entry.observation.get("state").and_then(Json::as_str) == Some("present")
                    && categories(identity).contains(&category)
            })
            .count();
        let decision = category_decisions.get(category).map(String::as_str);
        if new.is_empty() && previously_acquired == 0 && decision.is_none() {
            continue;
        }
        out.categories.push(serde_json::json!({
            "category": category,
            "label": if category == "logs" { "Logs" } else { "Build output" },
            "decision": decision,
            "new_files": new.len(),
            "new_bytes": new.iter().map(|(_, size)| size).sum::<u64>(),
            "files": new.iter().take(50).map(|(path, _)| path).collect::<Vec<_>>(),
            "files_truncated": new.len() > 50,
            "previously_acquired": previously_acquired,
            "admitted": if decision == Some("include") {
                category_admitted.remove(category).unwrap_or_default()
            } else {
                Vec::new()
            }
        }));
    }
    if category_decisions.keys().any(|category| {
        !out.categories.iter().any(|row| {
            row["category"].as_str() == Some(category) && row["new_files"].as_u64().unwrap_or(0) > 0
        })
    }) {
        return Err(
            "a category decision names a category with nothing new to acquire in this preview; preview again"
                .into(),
        );
    }
    let mut final_scope = scope.clone();
    for (path, choice) in sensitive {
        if choice == "exclude" {
            let pattern = literal_pattern(path);
            if !final_scope.exclude.contains(&pattern) {
                final_scope.exclude.push(pattern);
            }
        }
    }
    for (category, choice) in category_decisions {
        if choice == "exclude" {
            for pattern in category_patterns(category) {
                let pattern = (*pattern).to_owned();
                if !final_scope.exclude.contains(&pattern) {
                    final_scope.exclude.push(pattern);
                }
            }
        }
    }
    out.scope = Some(final_scope);
    out.visible.sort();
    out.excluded_folders.sort();
    boundaries.sort_by(|a, b| a["path"].as_str().cmp(&b["path"].as_str()));
    let mut by_pattern = BTreeMap::<String, usize>::new();
    for boundary in &boundaries {
        if let Some(pattern) = boundary["pattern"].as_str() {
            *by_pattern.entry(pattern.into()).or_default() += 1;
        }
    }
    let mut groups = unselected
        .into_iter()
        .map(|((category, pattern), files)| {
            serde_json::json!({"category": category, "pattern": pattern, "files": files})
        })
        .collect::<Vec<_>>();
    groups.sort_by(|a, b| {
        b["files"]
            .as_u64()
            .cmp(&a["files"].as_u64())
            .then_with(|| a["pattern"].as_str().cmp(&b["pattern"].as_str()))
            .then_with(|| a["category"].as_str().cmp(&b["category"].as_str()))
    });
    out.not_selected = serde_json::json!({
        "excluded_folders": boundaries.iter().take(200).collect::<Vec<_>>(),
        "excluded_folders_total": boundaries.len(),
        "excluded_folders_truncated": boundaries.len() > 200,
        "excluded_folders_by_pattern": by_pattern.iter().take(100).map(|(pattern, folders)| {
            serde_json::json!({
                "pattern": pattern, "category": category_of_pattern(Some(pattern)),
                "folders": folders
            })
        }).collect::<Vec<_>>(),
        "excluded_folders_by_pattern_total": by_pattern.len(),
        "excluded_folders_by_pattern_truncated": by_pattern.len() > 100,
        "excluded_folder_contents": "unknown",
        "excluded_folder_note": "excluded folders are reported where the walk met them and are never entered, so the files and bytes inside them are unknown: not zero, and not complete",
        "unselected_files": groups.iter().take(100).collect::<Vec<_>>(),
        "unselected_files_total": groups.iter().filter_map(|row| row["files"].as_u64()).sum::<u64>(),
        "unselected_files_truncated": groups.len() > 100
    });
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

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
    fn markdown_relations_are_authored_and_resolved_without_reading_targets() {
        let links = markdown_links(
            "docs/readme.md",
            "[![alt](img.png)](img.png)\n\
             ![chart](../../outside.png \"title\")\n\
             [site](https://example.test/a) [section](#part)\n\
             [ref]: notes/a%20b.md\n\
             [[Note|alias]] ![[pic.png#crop]]\n\
             ```\n![ignored](secret.png)\n```",
        );
        assert_eq!(links.len(), 8);
        assert_eq!(
            links[0],
            serde_json::json!({
                "rel": "links-to", "syntax": "inline", "authored": "img.png",
                "resolver": "markdown-links/2", "resolution": "in-collection",
                "resolved": "docs/img.png"
            })
        );
        assert_eq!(links[1]["rel"], "embeds");
        assert_eq!(links[2]["resolution"], "outside-collection");
        assert_eq!(links[3]["resolution"], "external");
        assert_eq!(links[4]["resolution"], "same-document");
        assert_eq!(links[5]["resolved"], "docs/notes/a b.md");
        assert_eq!(links[6]["resolution"], "not-resolved");
        assert_eq!(links[7]["rel"], "embeds");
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
        assert_eq!(survey.sensitive_files[0]["path"], ".env");
        assert_eq!(survey.sensitive_files[0]["previously_acquired"], false);
        assert!(!survey.can_confirm());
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
        assert!(survey.can_confirm());
        assert!(!survey.examined(".env"));
        assert!(!survey.examined("logs/run.log"));
        assert_eq!(survey.categories[0]["category"], "logs");
        assert_eq!(survey.categories[0]["decision"], "exclude");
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

    #[test]
    fn the_file_bound_also_caps_visible_unselected_entries() {
        let root = std::env::temp_dir().join(format!(
            "mentis-fs-entry-bound-{}",
            crate::mars::links::random_hex(6).unwrap()
        ));
        std::fs::create_dir_all(&root).unwrap();
        for at in 0..3 {
            std::fs::write(root.join(format!("left-{at}.txt")), b"not selected").unwrap();
        }
        assert!(
            survey(
                &root,
                &Scope {
                    include: vec!["*.md".into()],
                    exclude: vec![],
                },
                &BTreeMap::new(),
                &BTreeMap::new(),
                &BTreeMap::new(),
                Bounds {
                    files: 2,
                    staged_bytes: 0,
                },
            )
            .unwrap_err()
            .contains("2 discovered entries")
        );
    }

    #[test]
    fn a_cancel_checkpoint_stops_the_walk_before_more_files_are_read() {
        struct Stop(AtomicUsize);
        impl SurveyProgress for Stop {
            fn folder(&self, _relative: &str) {}
            fn read(&self, _bytes: usize) {}
            fn check(&self) -> Result<(), String> {
                (self.0.fetch_add(1, Ordering::Relaxed) == 0)
                    .then_some(())
                    .ok_or_else(|| "cancelled by the owner before anything was recorded".into())
            }
        }
        let root = std::env::temp_dir().join(format!(
            "mentis-fs-cancel-{}",
            crate::mars::links::random_hex(6).unwrap()
        ));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("one.txt"), b"one").unwrap();
        std::fs::write(root.join("two.txt"), b"two").unwrap();
        assert!(
            survey_with_progress(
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
                    staged_bytes: 10,
                },
                &Stop(AtomicUsize::new(0)),
            )
            .unwrap_err()
            .contains("cancelled by the owner")
        );
    }
}
