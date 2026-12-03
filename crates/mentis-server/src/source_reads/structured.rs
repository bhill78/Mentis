//! `GET /api/sources/record` (`reading.record`): a SQLite observation's typed fields and the schema
//! captured with it, from the same historical capture. Reads only the record and the held store.
//!
//! Built from `_bulk_admission` ([`read::bulk_admission`]), `_read_admission` (one page by
//! reference, [`read::read_asked`]), `_collection` ([`the_collection`]) and `_captured_latest`
//! ([`links::captured_latest`]). The payload is `json.loads` of the page's text, said again as
//! Python's `json.dumps` does by [`Dict::finish`].

use super::*;

const NOTE: &str = "lossless typed fields; omitted NULLs are described by the captured schema";
const BOUNDED: &str = "record exceeds the field-view page; use the exact byte reader";

/// `reading.record(corpus, ref)`.
pub(super) fn record_view(record: &dyn RecordReader, root: &Path, reference: &str) -> Answered {
    let me = {
        let mut scope = record.read_scope(class())?;
        match read::bulk_admission(&mut *scope, reference)? {
            Ok(me) => me,
            Err(why) => return refused(&why),
        }
    };
    if !me.obs.says("connector", "sqlite").map_err(|_| Forward::Case)? {
        return refused("structured record view is for SQLite observations");
    }
    // `_read_admission(corpus, e)`: the first page, with every refusal `read` makes.
    let asked = read::Asked {
        reference: Some(reference.to_owned()),
        collection: None,
        path: None,
        offset: 0,
        length: 0,
        extraction: None,
    };
    let page = read::read_asked(record, root, &asked)?;
    let page = Object::parse(std::str::from_utf8(&page).map_err(|_| Forward::Case)?)
        .ok_or(Forward::Case)?;
    if !page.get("next_offset").ok_or(Forward::Case)?.is_null() {
        let mut out = Dict::new();
        out.say("ref", reference);
        out.put("bounded", Stored::of(&true));
        out.say("note", BOUNDED);
        return out.finish();
    }
    // `json.loads(page["text"])`: bytes that aren't text have no `text`, and what isn't JSON
    // raises; both are Python's.
    let text = page
        .get("text")
        .and_then(|value| value.string().ok().flatten())
        .ok_or(Forward::Case)?;
    let payload = Stored::parse(&text).ok_or(Forward::Case)?;

    let mut scope = record.read_scope(class())?;
    let collection = me
        .obs
        .get("collection")
        .and_then(|value| value.string().ok().flatten())
        .ok_or(Forward::Case)?;
    let declaration = match the_collection(&mut *scope, &collection)? {
        Ok(declaration) => declaration,
        Err(why) => return refused(&why),
    };
    let Some(lat) = links::captured_latest(&mut *scope, &declaration, me.obs.get("batch"))? else {
        return refused("capture batch is not reconstructable from this collection's record");
    };
    drop(scope);
    // `o["object"].split("/", 1)[0] + "/@schema"`.
    let object = me.object()?.ok_or(Forward::Case)?;
    let table = object.split('/').next().unwrap_or_default();
    let schema_key = format!("{table}/@schema");
    let schema = lat.get(&schema_key);

    let mut out = Dict::new();
    out.say("ref", reference);
    out.put("cite", page.get("cite").ok_or(Forward::Case)?.clone());
    out.put("payload", payload);
    out.put(
        "schema_ref",
        schema.map_or_else(Stored::null, |entry| Stored::of(&entry.id)),
    );
    out.say("schema_key", &schema_key);
    out.put("batch", me.obs.get_or_null("batch"));
    out.say("note", NOTE);
    out.finish()
}
