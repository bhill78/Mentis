//! `GET /api/sources/rendered` (`reading.rendered`): one text observation whole, to
//! [`RENDER_BYTES`], with every embed it records resolved from the record as it stood while that
//! observation was current. Reads only the record and the held store; writes nothing.
//!
//! Built from the readers `links` answers from: `_bulk_admission` ([`read::bulk_admission`]),
//! `_collection` ([`the_collection`]), `read(ref, length=1)` ([`read::read_asked`], for every
//! refusal `read` makes and its cite), `_target_status` ([`links::status`] over
//! [`links::in_scope`] and [`links::sweeps`]), and, for an acquired target,
//! `artifacts.describe(verify=False)["state"]` ([`described_state`], over
//! [`read::admission_body`], [`read::is_purged`] and the held store) and `artifacts.sniffed`
//! (`crate::artifacts::{head_of, signature}`).

use super::*;

/// `reading.RENDER_BYTES`: the most of one note returned; past it the rest is said to be cut.
const RENDER_BYTES: usize = 2 * 1024 * 1024;

const NOTE: &str =
    "rendered from the held bytes; embeds are resolved from the record, never fetched from the \
     folder or the web";

/// `(o.get("encoding") or {}).get("text")`, truthy.
pub(super) fn is_text(observed: &Object) -> Result<bool, Forward> {
    let Some(encoding) = observed.get("encoding") else {
        return Ok(false);
    };
    match encoding.truthy() {
        None => Err(Forward::Case),
        Some(false) => Ok(false),
        Some(true) if encoding.text().starts_with('{') => {
            let encoding = Object::parse(encoding.text()).ok_or(Forward::Case)?;
            match encoding.get("text") {
                None => Ok(false),
                Some(text) => text.truthy().ok_or(Forward::Case),
            }
        }
        // A truthy non-object has no `.get`: Python's `AttributeError`.
        Some(true) => Err(Forward::Case),
    }
}

/// `artifacts.describe(corpus, ref, verify=False)["state"]` of an Admission the record holds.
fn described_state(
    scope: &mut dyn ReadScope,
    root: &Path,
    reference: &str,
) -> Result<(&'static str, String), Forward> {
    // The target is an observation `lat` holds: an Admission, so neither `unknown` nor
    // `not-an-artifact`.
    let body = read::admission_body(scope, reference)?.ok_or(Forward::Case)?;
    if !body.says("content", "held").map_err(|_| Forward::Case)? {
        return Ok(("not-held", String::new()));
    }
    let digest = read::digest_of(body.get("locator"))?.unwrap_or_default();
    if read::is_purged(scope, reference)? {
        return Ok(("purged", digest));
    }
    // `held.state(..., verify=False)`: `held.path` of no digest raises.
    if !crate::artifacts::is_digest(&digest) {
        return Err(Forward::Case);
    }
    let state = if read::held_path(root, &digest).is_file() {
        "held"
    } else {
        "held-but-missing"
    };
    Ok((state, digest))
}

/// `artifacts.sniffed(corpus, digest)["view"]`, `None` where no file is there.
fn view(root: &Path, digest: &str) -> Option<&'static str> {
    if !crate::artifacts::is_digest(digest) {
        return None;
    }
    let head = crate::artifacts::head_of(&read::held_path(root, digest))?;
    Some(match crate::artifacts::signature(&head) {
        None => "other",
        Some("application/pdf") => "pdf",
        Some(_) => "image",
    })
}

/// `reading.rendered(corpus, ref)`.
pub(super) fn rendered(record: &dyn RecordReader, root: &Path, reference: &str) -> Answered {
    let (me, declaration) = {
        let mut scope = record.read_scope(class())?;
        let me = match read::bulk_admission(&mut *scope, reference)? {
            Ok(me) => me,
            Err(why) => return refused(&why),
        };
        let collection = me
            .obs
            .get("collection")
            .and_then(|value| value.string().ok().flatten())
            .ok_or(Forward::Case)?;
        let declaration = match the_collection(&mut *scope, &collection)? {
            Ok(declaration) => declaration,
            Err(why) => return refused(&why),
        };
        (me, declaration)
    };
    // `o.get("object")`: a note with no key is Python's to say.
    let key = me.object()?.ok_or(Forward::Case)?;
    if !is_text(&me.obs)? {
        return refused(&format!("{reference} is not text; there is nothing to render"));
    }
    // `read(corpus, ref=ref, length=1)`: every refusal `read` makes, and the cite.
    let asked = read::Asked {
        reference: Some(reference.to_owned()),
        collection: None,
        path: None,
        offset: 0,
        length: 1,
        extraction: None,
    };
    let page = read::read_asked(record, root, &asked)?;
    let page = Object::parse(std::str::from_utf8(&page).map_err(|_| Forward::Case)?)
        .ok_or(Forward::Case)?;
    let cite = page
        .get("cite")
        .and_then(|value| value.string().ok().flatten())
        .ok_or(Forward::Case)?;

    let mut scope = record.read_scope(class())?;
    let source = source_of(&declaration)?;
    // The note's context: every key's observation through this one, until the note's next.
    let mut seen: BTreeMap<String, Observed> = BTreeMap::new();
    let mut passed = false;
    for entry in admissions(&mut *scope, &source)? {
        let object = entry.object()?;
        if passed && object.as_deref() == Some(key.as_str()) {
            break;
        }
        if entry.id == me.id {
            passed = true;
        }
        if let Some(object) = object {
            seen.insert(object, entry);
        }
    }
    let area = links::in_scope(&mut *scope, &declaration)?;
    let collection = declaration.text("collection")?;
    let sweeps = links::sweeps(&mut *scope, &collection)?;

    let digest = read::digest_of(me.body.get("locator"))?.ok_or(Forward::Case)?;
    let data = read::held_bytes(&read::held_path(root, &digest))?;
    let cut = data.len() > RENDER_BYTES;
    let mut end = data.len().min(RENDER_BYTES);
    while 0 < end && end < data.len() && (data[end] & 0xC0) == 0x80 {
        end -= 1;
    }

    let mut embeds = Vec::new();
    for relation in links::relations(&me.obs)? {
        if !relation.says("rel", "embeds").map_err(|_| Forward::Case)? {
            continue;
        }
        let mut row = Dict::new();
        for field in ["syntax", "authored", "resolution", "resolved"] {
            row.put(field, relation.get_or_null(field));
        }
        let mut acquired = None;
        for (field, value) in links::status(&relation, &seen, &area, &sweeps)? {
            if field == "target_ref" {
                acquired = value.string().ok().flatten();
            }
            row.put(field, value);
        }
        if row.0.says("target", links::ACQUIRED).map_err(|_| Forward::Case)? {
            let target = acquired.ok_or(Forward::Case)?;
            let (state, digest) = described_state(&mut *scope, root, &target)?;
            row.say("state", state);
            let view = if state == "held" { view(root, &digest) } else { None };
            row.put("view", view.map_or_else(Stored::null, |view| Stored::of(&view)));
        }
        embeds.push(row.0);
    }
    drop(scope);

    let text = std::str::from_utf8(&data[..end]).map_err(|_| Forward::Case)?;
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut out = Dict::new();
    out.say("ref", &me.id);
    out.say("collection", &collection);
    out.say("key", &key);
    out.put(
        "label",
        label(declaration.detail.get("connector"), &key, &Object::default())?,
    );
    out.say("digest", &digest);
    out.put("size", Stored::of(&data.len()));
    out.say("text", text);
    out.put("truncated", Stored::of(&cut));
    out.put("embeds", Stored::of(&embeds));
    let stem = cite.split('[').next().unwrap_or_default();
    out.say("cite", &format!("{stem}[0:{end}]"));
    out.say("note", NOTE);
    out.finish()
}
