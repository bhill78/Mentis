//! `read_source`: `reading.read` -- one bounded page of an acquired object's exact retained bytes,
//! or one window of an extraction of them (Sources C, C3). The record is read first and its scope
//! dropped before any held file or capability host is touched.

use super::links::{git_internal, may_have_same_content, same_content};
use super::*;
use crate::source_extraction::{self, Extracted};

const HELD_LINK: &str = "SELECT 1 FROM entry WHERE link_to = ?1 AND link_relation = ?2 LIMIT 1";
const ENTRY: &str = "SELECT family, body FROM entry WHERE id = ?1";

/// The statements this module adds to [`super::STATEMENTS`].
pub(super) const STATEMENTS: [&str; 2] = [HELD_LINK, ENTRY];

/// `held.PURGED`.
const PURGED: &str = "purged";
/// `reading.PAGE_BYTES`.
const PAGE_BYTES: i128 = 64 * 1024;
/// `reading.WINDOW_CHARS`.
const WINDOW_CHARS: i128 = 64 * 1024;
/// `git.COMMITS`.
const COMMITS: &str = ".git/commits/";
/// `git.BLOB_TYPE`.
const BLOB_TYPE: &str = "application/x-git-blob";

/// A text a refusal names, as `repr` says it; `None` and an absent key say `None`.
fn shown(value: Option<&Stored>, quoted: bool) -> Result<String, Forward> {
    match value {
        None => Ok("None".to_owned()),
        Some(value) if value.is_null() => Ok("None".to_owned()),
        Some(value) => match value.string() {
            Ok(Some(text)) if quoted => Ok(repr(&text)),
            Ok(Some(text)) => Ok(text),
            _ => Err(Forward::Case),
        },
    }
}

/// `_bulk_admission`: the Bulk Source acquisition a reference names, or why it names none.
pub(super) fn bulk_admission(
    scope: &mut dyn ReadScope,
    reference: &str,
) -> Result<Result<Observed, String>, Forward> {
    let mut found: Option<(Option<String>, Option<String>)> = None;
    scope.query(ENTRY, &[Param::Text(reference)], &mut |row| {
        found = Some((text_column(row, 0)?, text_column(row, 1)?));
        Ok(Flow::Stop)
    })?;
    let named = repr(reference);
    let body = match found {
        Some((Some(family), body)) if family == "admission" => body.ok_or(Forward::Case)?,
        _ => return Ok(Err(format!("{named} is not an Admission in this corpus"))),
    };
    let body = Object::or_empty(&body).map_err(|_| Forward::Case)?;
    let entry = Observed::of(reference.to_owned(), body)?;
    // `str(e["body"].get("source") or "")`.
    let source = match entry.body.get("source") {
        None => String::new(),
        Some(value) => match value.truthy() {
            Some(false) => String::new(),
            Some(true) => value.string().ok().flatten().ok_or(Forward::Case)?,
            None => return Err(Forward::Case),
        },
    };
    let part = |key: &str| -> Result<Option<String>, Forward> {
        match entry.obs.get(key) {
            None => Ok(None),
            Some(value) => match value.truthy() {
                Some(false) => Ok(None),
                Some(true) => value.string().ok().flatten().map(Some).ok_or(Forward::Case),
                None => Err(Forward::Case),
            },
        }
    };
    let bulk = match (part("connector")?, part("collection")?) {
        (Some(connector), Some(collection)) => source == format!("{connector}:{collection}"),
        _ => false,
    };
    Ok(if bulk {
        Ok(entry)
    } else {
        Err(format!(
            "{named} is not a Bulk Source acquisition; other held artifacts are read with \
             read_artifact, under its own reach"
        ))
    })
}

/// `held.digest_of`.
pub(super) fn digest_of(locator: Option<&Stored>) -> Result<Option<String>, Forward> {
    let Some(locator) = locator else {
        return Ok(None);
    };
    let text = match locator.string() {
        Ok(Some(text)) => text,
        Ok(None) => return Ok(None),
        Err(_) => return Err(Forward::Case),
    };
    Ok(text
        .strip_prefix("sha256:")
        .filter(|digest| is_digest(digest))
        .map(str::to_owned))
}

fn is_digest(text: &str) -> bool {
    text.len() == 64
        && text
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// An Admission's body, where the reference names one.
pub(super) fn admission_body(
    scope: &mut dyn ReadScope,
    reference: &str,
) -> Result<Option<Object>, Forward> {
    let mut found = None;
    scope.query(ENTRY, &[Param::Text(reference)], &mut |row| {
        found = Some((text_column(row, 0)?, text_column(row, 1)?));
        Ok(Flow::Stop)
    })?;
    match found {
        Some((Some(family), Some(body))) if family == "admission" => {
            Object::or_empty(&body).map(Some).map_err(|_| Forward::Case)
        }
        _ => Ok(None),
    }
}

/// Whether the record ends possession of an Admission's bytes.
pub(super) fn is_purged(scope: &mut dyn ReadScope, reference: &str) -> Result<bool, Forward> {
    let mut purged = false;
    scope.query(
        HELD_LINK,
        &[Param::Text(reference), Param::Text(PURGED)],
        &mut |_| {
            purged = true;
            Ok(Flow::Stop)
        },
    )?;
    Ok(purged)
}

/// A held file's bytes, by [`held_path`]. One that is there and can't be read is Python's to raise
/// on.
pub(super) fn held_bytes(path: &Path) -> Result<Vec<u8>, Forward> {
    std::fs::read(path).map_err(|_| Forward::Case)
}

/// `engine.head`: the first bytes of a held file, or none where there is no file.
pub(super) fn held_head(root: &Path, digest: &str, most: u64) -> Result<Vec<u8>, Forward> {
    use std::io::Read as _;
    let mut head = Vec::new();
    match std::fs::File::open(held_path(root, digest)) {
        Ok(file) => {
            file.take(most)
                .read_to_end(&mut head)
                .map_err(|_| Forward::Case)?;
            Ok(head)
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(head),
        Err(_) => Err(Forward::Case),
    }
}

pub(super) fn held_path(root: &Path, digest: &str) -> PathBuf {
    root.join("artifacts")
        .join("sha256")
        .join(&digest[..2])
        .join(digest)
}

/// What stands behind a digest.
pub(super) enum Held {
    Present(Vec<u8>),
    Missing,
    Corrupt,
}

impl Held {
    pub(super) fn word(&self) -> &'static str {
        match self {
            Held::Present(_) => "present",
            Held::Missing => "missing",
            Held::Corrupt => "corrupt",
        }
    }
}

/// `held.state(root, digest, verify=True)`. A file that is there and can't be read is Python's to
/// raise on.
pub(super) fn held_state(root: &Path, digest: &str) -> Result<Held, Forward> {
    let path = held_path(root, digest);
    if !path.is_file() {
        return Ok(Held::Missing);
    }
    let data = held_bytes(&path)?;
    let found: String = Sha256::digest(&data)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    Ok(if found == digest {
        Held::Present(data)
    } else {
        Held::Corrupt
    })
}

/// `git.blob_type_of`: the type the bytes' own signature says, else text or octets.
fn blob_type_of(data: &[u8]) -> &'static str {
    crate::artifacts::signature(&data[..data.len().min(16)]).unwrap_or_else(|| {
        if !data.contains(&0) && std::str::from_utf8(data).is_ok() {
            "text/plain"
        } else {
            "application/octet-stream"
        }
    })
}

/// What `read_source` was asked.
pub(super) struct Asked {
    pub(super) reference: Option<String>,
    pub(super) collection: Option<String>,
    pub(super) path: Option<String>,
    pub(super) offset: i128,
    pub(super) length: i128,
    pub(super) extraction: Option<String>,
}

/// What the record says of the Admission to serve, read in one scope.
struct Found {
    entry: Observed,
    /// The latest Admission of each object, where the answer needs it.
    lat: Option<BTreeMap<String, Observed>>,
    digest: Option<String>,
}

/// `_read_admission`'s checks that read the record, and the collection's replay where the answer
/// will say what else holds the same bytes.
fn found(
    scope: &mut dyn ReadScope,
    entry: Observed,
    mut lat: Option<BTreeMap<String, Observed>>,
    extraction: bool,
) -> Result<Result<Found, String>, Forward> {
    let held = entry
        .body
        .says("content", "held")
        .map_err(|_| Forward::Case)?;
    if !entry.is_present() || !held {
        return Ok(Err(format!(
            "{} records {} as {}; there are no bytes for it. Its history may hold earlier \
             acquisitions.",
            entry.id,
            shown(entry.obs.get("object"), true)?,
            shown(entry.obs.get("state"), false)?
        )));
    }
    if is_purged(scope, &entry.id)? {
        return Ok(Err(format!(
            "{} was purged; its bytes are no longer held",
            entry.id
        )));
    }
    let digest = digest_of(entry.body.get("locator"))?;
    let repository = entry
        .obs
        .says("connector", "git")
        .map_err(|_| Forward::Case)?;
    if !extraction && lat.is_none() && repository && may_have_same_content(&entry.obs)?.is_some() {
        let source = entry
            .body
            .get("source")
            .and_then(|value| value.string().ok().flatten())
            .ok_or(Forward::Case)?;
        lat = Some(latest(scope, &source)?);
    }
    Ok(Ok(Found { entry, lat, digest }))
}

/// The exact retained bytes, paged.
fn page(root: &Path, found: &Found, offset: i128, length: i128) -> Answered {
    let entry = &found.entry;
    // `held.state` of no digest raises.
    let digest = found.digest.as_deref().ok_or(Forward::Case)?;
    let data = match held_state(root, digest)? {
        Held::Present(data) => data,
        other => {
            return refused(&format!(
                    "the bytes of {} are {}; nothing is served that is not what the record \
                     committed to",
                    entry.id,
                    other.word()
                ),
            );
        }
    };
    let size = data.len();
    let length = if length == 0 { PAGE_BYTES } else { length }.clamp(1, PAGE_BYTES) as usize;
    if offset > size as i128 {
        return refused(&format!("offset {offset} is past the end ({size} bytes)"),
        );
    }
    let mut offset = offset as usize;
    // `(o.get("encoding") or {}).get("text")`.
    let encoding = match entry.obs.get("encoding") {
        None => None,
        Some(encoding) => match encoding.truthy() {
            Some(false) => None,
            Some(true) if encoding.text().starts_with('{') => {
                Some(Object::parse(encoding.text()).ok_or(Forward::Case)?)
            }
            _ => return Err(Forward::Case),
        },
    };
    let text = match encoding.as_ref().and_then(|encoding| encoding.get("text")) {
        None => false,
        Some(text) => text.truthy().ok_or(Forward::Case)?,
    };
    let inside = |at: usize| data[at] & 0xC0 == 0x80;
    if text {
        // A PAGE STARTS AND ENDS ON A CHARACTER.
        while 0 < offset && offset < size && inside(offset) {
            offset -= 1;
        }
    }
    let mut end = size.min(offset + length);
    if text {
        while offset < end && end < size && inside(end) {
            end -= 1;
        }
        if end == offset && end < size {
            end += 1;
            while end < size && inside(end) {
                end += 1;
            }
        }
    }
    let mut out = Dict::new();
    out.say("ref", &entry.id);
    out.put("collection", entry.get("collection"));
    out.put("path", entry.get("object"));
    out.say("digest", digest);
    out.put("size", Stored::of(&(size as u64)));
    out.put("offset", Stored::of(&(offset as u64)));
    // Python's slice is empty where the end is before the start.
    let slice = &data[offset..end.max(offset)];
    if text {
        out.say(
            "text",
            std::str::from_utf8(slice).map_err(|_| Forward::Case)?,
        );
        let bom = encoding
            .as_ref()
            .and_then(|encoding| encoding.get("bom"))
            .and_then(|bom| bom.string().ok().flatten());
        out.say(
            "encoding",
            if bom.as_deref() == Some("utf-8") {
                "utf-8 (with BOM)"
            } else {
                "utf-8"
            },
        );
    } else {
        out.say("bytes_b64", &crate::capability_host::base64(slice));
        out.say("encoding", "bytes");
    }
    out.put("end", Stored::of(&(end as u64)));
    out.put(
        "next_offset",
        if end < size {
            Stored::of(&(end as u64))
        } else {
            Stored::null()
        },
    );
    out.say(
        "cite",
        &format!("{}@{}[{offset}:{end}]", entry.id, &digest[..12]),
    );
    out.say(
        "note",
        "exact retained bytes as acquired, verified against the digest; a past observation, not \
         the live file",
    );
    // `is_git_internal_key(o.get("object"))`: `str(key or "")`.
    let key = match entry.obs.get("object") {
        None => String::new(),
        Some(value) => match value.truthy() {
            Some(false) => String::new(),
            Some(true) => value.string().ok().flatten().ok_or(Forward::Case)?,
            None => return Err(Forward::Case),
        },
    };
    if git_internal(&key) {
        let nature = if key.starts_with(COMMITS) {
            "author's claim"
        } else {
            "change evidence"
        };
        out.say("nature", nature);
        out.say("claim_or_evidence", nature);
    }
    if entry
        .obs
        .says("connector", "git")
        .map_err(|_| Forward::Case)?
    {
        let recorded = entry.obs.get("payload_type");
        let own = blob_type_of(&data);
        let same = recorded
            .and_then(|value| value.string().ok().flatten())
            .is_some_and(|recorded| recorded == own);
        if key.starts_with(links::BLOBS) && !same {
            let came = if recorded
                .and_then(|value| value.string().ok().flatten())
                .as_deref()
                == Some(BLOB_TYPE)
            {
                "a fixed Git-blob type an earlier candidate sweep gave every retained blob"
            } else if text {
                "the filename that selected this blob in an earlier candidate sweep \
                 (application/octet-stream where that name had no known type)"
            } else {
                "an earlier candidate sweep, which typed every blob whose bytes are not text \
                 application/octet-stream without reading their signature"
            };
            out.say(
                "payload_type_note",
                &format!(
                    "payload type {} is from {came}; it is kept as recorded, not re-admitted. The \
                     bytes' own type is {}. Whether they are text is the recorded encoding",
                    shown(recorded, true)?,
                    repr(own)
                ),
            );
        }
        if may_have_same_content(&entry.obs)?.is_some() {
            let lat = found.lat.as_ref().ok_or(Forward::Case)?;
            let rows = same_content(lat, &entry.obs)?
                .map(|same| same.iter().map(links::Same::row).collect::<Vec<_>>());
            out.put("same_content", Stored::of(&rows));
        }
    }
    out.finish()
}

// -- an extraction --------------------------------------------------------------------------------

/// `extract.is_id`: `name@version+hash12`.
pub(super) fn is_extractor_id(text: &str) -> bool {
    let Some((name, rest)) = text.split_once('@') else {
        return false;
    };
    let Some((version, suffix)) = rest.split_once('+') else {
        return false;
    };
    let lower = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit();
    name.bytes().next().is_some_and(lower)
        && name.bytes().all(|b| lower(b) || b == b'.' || b == b'-')
        && version
            .bytes()
            .next()
            .is_some_and(|b| b.is_ascii_alphanumeric())
        && version
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
        && suffix.len() == 12
        && suffix
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// The extractor name production configures for a payload type (`config.CURRENT`), and the byte
/// signature its adapter takes.
pub(super) const PDF_TYPE: &str = "application/pdf";
pub(super) const PDF_SIGNATURE: &[u8] = b"%PDF-";
/// The only registered locator scheme.
pub(super) const PDF_SCHEME: &str = "pdf-page/1";

/// One verified stored representation.
pub(super) struct Representation {
    pub(super) extractor_id: String,
    pub(super) representation_digest: String,
    pub(super) map_digest: Stored,
    pub(super) locator_scheme: String,
    pub(super) status: String,
    pub(super) text: String,
    pub(super) spans: Vec<Span>,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Location {
    page: u64,
    char_start: u64,
    char_end: u64,
    #[serde(default)]
    end_page: Option<u64>,
}

#[derive(serde::Deserialize)]
pub(super) struct Span {
    start: u64,
    end: u64,
    loc: Value,
}

/// What the store holds under one identity.
pub(super) enum Kept {
    Absent,
    /// Something that doesn't verify: never served, and Python says how.
    Corrupt,
    Held(Representation),
}

/// `store.load`: the verified key, read whole.
pub(super) fn stored(root: &Path, digest: &str, id: &str) -> Result<Kept, Forward> {
    let dir = root
        .join("derived")
        .join("extractions")
        .join(digest)
        .join(id);
    if !dir.join("manifest").exists() {
        return Ok(Kept::Absent);
    }
    let mut names = Vec::new();
    for entry in std::fs::read_dir(&dir).map_err(|_| Forward::Case)? {
        names.push(entry.map_err(|_| Forward::Case)?.file_name());
    }
    names.sort();
    if names != ["manifest", "map", "text"] {
        return Ok(Kept::Corrupt);
    }
    // One of the three names just listed, under a validated digest and identity.
    let read = |name: &str| std::fs::read(dir.join(name)).map_err(|_| Forward::Case);
    let (manifest, text, map) = (read("manifest")?, read("text")?, read("map")?);
    let manifest = std::str::from_utf8(&manifest)
        .ok()
        .and_then(Object::parse)
        .ok_or(Forward::Case)?;
    let word = |key: &str| {
        manifest
            .get(key)
            .and_then(|value| value.string().ok().flatten())
    };
    let hash = |bytes: &[u8]| -> String {
        Sha256::digest(bytes)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    };
    if word("source_digest").as_deref() != Some(digest)
        || word("extractor_id").as_deref() != Some(id)
        || word("representation_digest") != Some(hash(&text))
        || word("map_digest") != Some(hash(&map))
    {
        return Ok(Kept::Corrupt);
    }
    Ok(Kept::Held(Representation {
        extractor_id: id.to_owned(),
        representation_digest: hash(&text),
        map_digest: manifest.get("map_digest").cloned().ok_or(Forward::Case)?,
        locator_scheme: word("locator_scheme").ok_or(Forward::Case)?,
        status: word("status").ok_or(Forward::Case)?,
        text: String::from_utf8(text).map_err(|_| Forward::Case)?,
        spans: serde_json::from_slice(&map).map_err(|_| Forward::Case)?,
    }))
}

/// `engine.locate` over `pdf-page/1`: the location, its token and its display.
pub(super) struct Where {
    pub(super) loc: Object,
    pub(super) token: String,
    pub(super) display: String,
}

/// Code points `[start, end)` of a representation, back to places in the source.
pub(super) fn locate(got: &Representation, start: u64, end: u64) -> Result<Where, Forward> {
    if got.locator_scheme != PDF_SCHEME {
        return Err(Forward::Case);
    }
    let spans = &got.spans;
    let last = spans.last().ok_or(Forward::Case)?;
    if !(start < end && end <= last.end) {
        return Err(Forward::Case);
    }
    let at = |pos: u64| spans.partition_point(|span| span.end <= pos);
    let (i, j) = (at(start), at(end - 1));
    let narrow = |span: &Span, lo: u64, hi: u64| -> Result<Location, Forward> {
        let loc: Location = serde_json::from_value(span.loc.clone()).map_err(|_| Forward::Case)?;
        Ok(Location {
            page: loc.page,
            char_start: loc.char_start.checked_add(lo).ok_or(Forward::Case)?,
            char_end: loc.char_start.checked_add(hi).ok_or(Forward::Case)?,
            end_page: None,
        })
    };
    let (a, b) = (
        spans.get(i).ok_or(Forward::Case)?,
        spans.get(j).ok_or(Forward::Case)?,
    );
    let within = |pos: u64, span: &Span| pos.checked_sub(span.start).ok_or(Forward::Case);
    let first = narrow(a, within(start, a)?, within(end.min(a.end), a)?)?;
    let found = if i == j {
        first
    } else {
        let last = narrow(b, within(start.max(b.start), b)?, within(end, b)?)?;
        let end_page = last.end_page.unwrap_or(last.page);
        Location {
            page: first.page,
            char_start: first.char_start,
            char_end: last.char_end,
            end_page: (end_page != first.page).then_some(end_page),
        }
    };
    let mut loc = Dict::new();
    loc.put("page", Stored::of(&found.page));
    loc.put("char_start", Stored::of(&found.char_start));
    if let Some(end_page) = found.end_page {
        loc.put("end_page", Stored::of(&end_page));
    }
    loc.put("char_end", Stored::of(&found.char_end));
    let (page, from, to) = (found.page, found.char_start, found.char_end);
    Ok(match found.end_page {
        Some(end_page) => Where {
            loc: loc.0,
            token: format!("p{page}:{from}-p{end_page}:{to}"),
            display: format!("pages {page}\u{2013}{end_page}"),
        },
        None => Where {
            loc: loc.0,
            token: format!("p{page}:{from}-{to}"),
            display: format!("page {page}"),
        },
    })
}

/// `cite.extracted`, which never writes what its parser refuses.
pub(super) fn cite(
    reference: &str,
    digest: &str,
    got: &Representation,
    start: u64,
    end: u64,
    token: &str,
) -> Result<String, Forward> {
    let hex = reference.strip_prefix("adm-").ok_or(Forward::Case)?;
    if hex.len() < 8
        || !hex
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        || end <= start
    {
        return Err(Forward::Case);
    }
    Ok(format!(
        "{reference}@{}~{}/{}[{start}:{end}]{{{}:{token}}}",
        &digest[..12],
        got.extractor_id,
        &got.representation_digest[..12],
        got.locator_scheme
    ))
}

/// `_read_extraction`: one window of one exact extraction of a source the caller may read. A key
/// that isn't stored is made by the optional capability host, and only under its own identity.
fn extraction(root: &Path, found: &Found, id: &str, offset: i128, length: i128) -> Answered {
    let entry = &found.entry;
    let say = |why: String| refused(&why);
    if !is_extractor_id(id) {
        return say(format!(
            "`extraction` is an extractor id, name@version+hash12, not {}",
            repr(id)
        ));
    }
    // `engine.verified` of no digest reads as missing.
    let held = match found.digest.as_deref() {
        None => Held::Missing,
        Some(digest) => held_state(root, digest)?,
    };
    let (data, digest) = match (held, found.digest.as_deref()) {
        (Held::Present(data), Some(digest)) => (data, digest),
        (other, _) => {
            return say(format!(
                "the bytes of {} are {}; nothing is made or served from bytes that are not what \
                 the record committed to",
                entry.id,
                other.word()
            ));
        }
    };
    let unstored = || {
        say(format!(
            "{id} of {} is not reproducible here: {id} is not stored for this source and is not \
             registered here",
            entry.id
        ))
    };
    let got = match stored(root, digest, id)? {
        Kept::Held(got) => got,
        Kept::Corrupt => return Err(Forward::Case),
        Kept::Absent => {
            if !id.starts_with("pdf-text@") {
                return unstored();
            }
            // Whether the identity asked for takes these bytes turns on whether it is registered,
            // which only the host knows.
            let pdf = entry
                .obs
                .says("payload_type", PDF_TYPE)
                .map_err(|_| Forward::Case)?;
            if !pdf || !data.starts_with(PDF_SIGNATURE) {
                return Err(Forward::Case);
            }
            match source_extraction::extract_pdf(root, digest, &data) {
                Ok(Extracted::Unavailable(why)) => {
                    return say(format!(
                        "{id} of {} is not reproducible here: {why}",
                        entry.id
                    ));
                }
                Ok(Extracted::Stored { extractor_id, .. }) if extractor_id != id => {
                    return unstored();
                }
                Ok(Extracted::Stored { .. }) => match stored(root, digest, id)? {
                    Kept::Held(got) => got,
                    _ => return Err(Forward::Case),
                },
                Err(_) => return Err(Forward::Case),
            }
        }
    };
    if got.status.split(':').next().map(python::strip) != Some("ok") {
        return say(format!(
            "{id} of {} is {}; there is no text to read",
            entry.id, got.status
        ));
    }
    let size = got.text.chars().count();
    let length = if length == 0 { WINDOW_CHARS } else { length }.clamp(1, WINDOW_CHARS) as usize;
    if offset >= size as i128 {
        return say(format!(
            "offset {offset} is past the end ({size} code points)"
        ));
    }
    let offset = offset as usize;
    let end = size.min(offset + length);
    let at = locate(&got, offset as u64, end as u64)?;
    let window: String = got.text.chars().skip(offset).take(end - offset).collect();
    let mut described = Dict::new();
    described.say("extractor_id", &got.extractor_id);
    described.say("representation_digest", &got.representation_digest);
    described.put("map_digest", got.map_digest.clone());
    described.say("locator_scheme", &got.locator_scheme);
    described.say("status", &got.status);
    let mut out = Dict::new();
    out.say("ref", &entry.id);
    out.put("collection", entry.get("collection"));
    out.put("path", entry.get("object"));
    out.say("digest", digest);
    out.say("source_digest", digest);
    out.put("extraction", Stored::of(&described.0));
    out.say("unit", "codepoint");
    out.put("size", Stored::of(&(size as u64)));
    out.put("offset", Stored::of(&(offset as u64)));
    out.put("end", Stored::of(&(end as u64)));
    out.put(
        "next_offset",
        if end < size {
            Stored::of(&(end as u64))
        } else {
            Stored::null()
        },
    );
    out.say("text", &window);
    out.say("encoding", "extracted text (UTF-8, NFC, LF)");
    out.say("scheme", &got.locator_scheme);
    out.put("loc", Stored::of(&at.loc));
    out.say("display", &at.display);
    out.say(
        "cite",
        &cite(
            &entry.id,
            digest,
            &got,
            offset as u64,
            end as u64,
            &at.token,
        )?,
    );
    out.say(
        "note",
        "an extraction of the exact retained bytes, by exactly this extractor identity; offsets \
         are code points in it. `loc` is where in the source this window came from",
    );
    out.finish()
}

/// The record's side of `reading.read`: which Admission is served.
fn the_admission(
    record: &dyn RecordReader,
    asked: &Asked,
) -> Result<Result<Found, String>, Forward> {
    let mut scope = record.read_scope(class())?;
    let (entry, lat) = match &asked.reference {
        Some(reference) => match bulk_admission(&mut *scope, reference)? {
            Ok(entry) => (entry, None),
            Err(why) => return Ok(Err(why)),
        },
        None => {
            let (Some(collection), Some(path)) = (&asked.collection, &asked.path) else {
                return Ok(Err(
                    "give an Admission ref, or a collection and a path".to_owned()
                ));
            };
            let declaration = match the_collection(&mut *scope, collection)? {
                Ok(declaration) => declaration,
                Err(why) => return Ok(Err(why)),
            };
            let path = key_of(&declaration, path);
            let source = source_of(&declaration)?;
            let mut lat = latest(&mut *scope, &source)?;
            let Some(entry) = lat.remove(&path) else {
                return Ok(Err(format!(
                    "{} has never been acquired in {}",
                    repr(&path),
                    declaration.text("collection")?
                )));
            };
            // The replay is read once: the entry goes back among the latest.
            let again = Observed::of(entry.id.clone(), entry.body.clone())?;
            lat.insert(path, again);
            (entry, Some(lat))
        }
    };
    found(&mut *scope, entry, lat, asked.extraction.is_some())
}

/// `_result`'s `read_source` branch.
pub(super) fn read_source(
    args: &Map<String, Value>,
    record: &dyn RecordReader,
    root: &Path,
) -> Answered {
    const OP: &str = "read_source";
    let parsed = (|| {
        Ok(Asked {
            reference: text_arg(OP, args, "ref", false, None)?,
            collection: text_arg(OP, args, "collection", false, None)?,
            path: text_arg(OP, args, "path", false, None)?,
            offset: count_arg(OP, args, "offset")?,
            length: count_arg(OP, args, "length")?,
            extraction: text_arg(OP, args, "extraction", false, None)?,
        })
    })();
    let asked = match parsed {
        Ok(asked) => asked,
        Err(Stop::Say(why)) => return refused(&why),
        Err(Stop::Forward) => return Err(Forward::Case),
    };
    read_asked(record, root, &asked)
}

/// `reading.read`, its arguments as given (`offset` already at least 0, as `max(0, ...)` makes it
/// before anything reads it).
pub(super) fn read_asked(record: &dyn RecordReader, root: &Path, asked: &Asked) -> Answered {
    let found = match the_admission(record, asked)? {
        Ok(found) => found,
        Err(why) => return refused(&why),
    };
    match &asked.extraction {
        Some(id) => extraction(root, &found, id, asked.offset, asked.length),
        None => page(root, &found, asked.offset, asked.length),
    }
}
