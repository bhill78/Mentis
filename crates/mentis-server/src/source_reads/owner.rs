//! The owner's Sources reads, `GET /api/sources/...` (`web/sources.py`'s `_routes`): the same
//! readers the agent door answers from, asked with the owner route's arguments and said in its
//! voice. Python's facade (`registry.Sources`) hands these straight to `mentis.sources.reading`
//! and `mentis.sources.search`, so what differs from the agent door is only:
//!
//! - **The arguments.** A query value is text as sent, never stripped (`one(k)`), and `parse_qs`
//!   has already left out a blank one. A number is `_number`: absent is its default, anything
//!   `int` refuses is `` `key` must be a whole number, not 'raw' ``, and a negative is not refused
//!   here (`reading`/`search` take `max(0, ...)` of it before anything reads it).
//! - **The refusal.** `{"error": str(exc), "kind": "Refused", "refused": true}`, as `routes`
//!   answers every `Refused` (every read path here raises `Refused` itself, never a subclass).
//! - **The class.** The owner's page reads as [`ReadClass::Foreground`].
//!
//! A case these readers can't say exactly as Python would still forwards (`Read::NotOwned`).

use super::*;

/// One of the owner's record-backed Sources reads, with its query.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OwnerRead<'a> {
    /// `/<c>/objects`
    Objects(&'a str),
    /// `/<c>/history`
    History(&'a str),
    /// `/<c>/links`
    Links(&'a str),
    /// `/<c>/page`
    CollectionPage(&'a str),
    /// `/page`
    Page,
    /// `/search`
    Search,
    /// `/provenance`
    Provenance,
    /// `/compare`
    Compare,
    /// `/rendered`
    Rendered,
    /// `/record`
    Record,
    /// `/folders`
    Folders,
    /// `/cite`
    Cite,
}

/// Why an argument stopped the request.
enum Bad {
    Refused(String),
    Python,
}

/// `_number(one, key, default)`. `Ok(None)` is the default.
fn number(one: &dyn Fn(&str) -> Option<String>, key: &str) -> Result<Option<i128>, Bad> {
    let Some(raw) = one(key) else {
        return Ok(None);
    };
    if raw.is_empty() {
        return Ok(None);
    }
    match python::int(&raw) {
        python::PythonInt::Value(value) => {
            // Past `i128` Python's `int` is still exact; this door's isn't.
            if raw.bytes().filter(u8::is_ascii_digit).count() > 38 {
                return Err(Bad::Python);
            }
            Ok(Some(value))
        }
        python::PythonInt::NotInt => Err(Bad::Refused(format!(
            "`{key}` must be a whole number, not {}",
            repr(&raw)
        ))),
        python::PythonInt::Unsure => Err(Bad::Python),
    }
}

/// `{"error": why, "kind": "Refused", "refused": True}`.
fn owner_refusal(why: &str) -> Answered {
    let mut out = Dict::new();
    out.say("error", why);
    out.say("kind", "Refused");
    out.put("refused", Stored::of(&true));
    out.finish()
}

/// One owner read. `one(key)` is `query.get(key)[0]`, as `parse_qs` left it. Blocking.
pub fn owner(
    read: OwnerRead<'_>,
    one: &dyn Fn(&str) -> Option<String>,
    record: &dyn RecordReader,
    window: &Window,
) -> Read {
    let answered = crate::pressure::patiently_while(
        crate::pressure::patience(),
        || reading_as(ReadClass::Foreground, || asked(read, one, record, window.root())),
        |answered| matches!(answered, Err(Forward::Pressure)),
    );
    spoken_to_owner(answered)
}

/// An owner read's outcome as the route says it: a refusal in `_refusal`'s shape.
pub(super) fn spoken_to_owner(answered: Answered) -> Read {
    match answered {
        Ok(body) => Read::Body(body),
        Err(Forward::Refused(why)) => match owner_refusal(&why) {
            Ok(body) => Read::Body(body),
            Err(_) => Read::NotOwned,
        },
        Err(Forward::Case) => Read::NotOwned,
        Err(Forward::Unreadable) => Read::Unavailable,
        Err(Forward::Pressure) => Read::Busy,
    }
}

fn asked(
    read: OwnerRead<'_>,
    one: &dyn Fn(&str) -> Option<String>,
    record: &dyn RecordReader,
    root: &Path,
) -> Answered {
    let numbers = |keys: &[&str]| -> Result<Vec<Option<i128>>, Forward> {
        let mut out = Vec::with_capacity(keys.len());
        for key in keys {
            match number(one, key) {
                Ok(value) => out.push(value),
                Err(Bad::Refused(why)) => return Err(Forward::Refused(why)),
                Err(Bad::Python) => return Err(Forward::Case),
            }
        }
        Ok(out)
    };
    match read {
        OwnerRead::Objects(collection) => {
            let q = one("q");
            let state = one("state").unwrap_or_else(|| "present".to_owned());
            let got = numbers(&["offset", "limit"])?;
            // `_number(one, "limit", reading.LIST) or reading.LIST`, then `reading.objects`'
            // own `max(1, min(..., LIST))` and `max(0, offset)`.
            let offset = got[0].unwrap_or(0).max(0);
            let limit = match got[1] {
                None | Some(0) => LIST,
                Some(limit) => limit.clamp(1, LIST),
            };
            let prefix = one("prefix");
            let mut scope = record.read_scope(class())?;
            match the_collection(&mut *scope, collection)? {
                Err(why) => refused(&why),
                Ok(declaration) => objects(
                    &mut *scope,
                    &declaration,
                    q.as_deref(),
                    Some(state.as_str()),
                    offset,
                    limit,
                    prefix.as_deref(),
                ),
            }
        }
        OwnerRead::History(collection) => {
            history_of(record, collection, &one("key").unwrap_or_default())
        }
        OwnerRead::Links(collection) => links::links_of(
            record,
            collection,
            &one("key").unwrap_or_default(),
            one("ref").as_deref(),
        ),
        OwnerRead::CollectionPage(collection) => {
            let reference = one("ref");
            let path = if reference.is_some() { None } else { one("key") };
            let offset = numbers(&["offset"])?[0].unwrap_or(0).max(0);
            let asked = read::Asked {
                collection: if reference.is_some() {
                    None
                } else {
                    Some(collection.to_owned())
                },
                reference,
                path,
                offset,
                length: 0,
                extraction: None,
            };
            read::read_asked(record, root, &asked)
        }
        OwnerRead::Page => {
            let reference = one("ref");
            let offset = numbers(&["offset"])?[0].unwrap_or(0).max(0);
            let asked = read::Asked {
                reference,
                collection: None,
                path: None,
                offset,
                length: 0,
                extraction: one("extraction"),
            };
            read::read_asked(record, root, &asked)
        }
        OwnerRead::Search => {
            let q = one("q");
            let collection = one("collection");
            let got = numbers(&["offset", "limit"])?;
            let continuation = one("continuation");
            // `search._phrase`, before anything else `search` does.
            let q = match q {
                Some(q) if !python::strip(&q).is_empty() => q,
                _ => {
                    return refused(
                        "search needs a phrase: an empty or whitespace-only query is refused",
                    );
                }
            };
            let asked = search::Asked {
                q,
                collection,
                offset: got[0].unwrap_or(0).max(0),
                // `limit or None`, then `max(1, min(int(limit or LIMIT), LIMIT_MAX))`: 0 is
                // the default, as `search` reads it.
                limit: got[1].unwrap_or(0),
                continuation,
            };
            search::search(&asked, record, root, search::BUDGET)
        }
        OwnerRead::Provenance => match one("ref") {
            // `_bulk_admission(corpus, None)`.
            None => refused("None is not an Admission in this corpus"),
            Some(reference) => match provenance::said(record, root, &reference)? {
                Ok(fields) => Dict(fields).finish(),
                Err(why) => refused(&why),
            },
        },
        OwnerRead::Compare => {
            compare::compare(record, root, one("a").as_deref(), one("b").as_deref())
        }
        OwnerRead::Rendered => rendered::rendered(record, root, &one("ref").unwrap_or_default()),
        OwnerRead::Record => {
            structured::record_view(record, root, &one("ref").unwrap_or_default())
        }
        OwnerRead::Folders => folders::folders(root, one("path").as_deref()),
        OwnerRead::Cite => {
            let quote = one("quote").filter(|quote| !quote.is_empty());
            cite::verify(record, root, &one("cite").unwrap_or_default(), quote.as_deref())
        }
    }
}
