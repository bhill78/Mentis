//! `source_links`: `reading.links`, with what each target is from the record only (G2), the
//! capture-time projection a `ref` asks for, and the derived same-content relations of a
//! repository.

use super::read::bulk_admission;
use super::*;
use crate::source_filesystem::{Scope, selected};

/// Every collection's sweeps are acts of one name; one collection's are asked for.
pub(super) const SWEEPS: &str = "SELECT id, detail FROM operational INDEXED BY idx_operational_act \
    WHERE act = 'source-swept' AND json_extract(detail, '$.collection') = ?1 ORDER BY seq";

pub(super) const ACQUIRED: &str = "acquired";
const OUTSIDE_SCOPE: &str = "not acquired \u{b7} outside scope";
const WITHHELD: &str = "not acquired \u{b7} withheld";
const ABSENT: &str = "recorded absent";
const OUTSIDE_COLLECTION: &str = "outside collection";
const NOT_OBSERVED: &str = "not acquired \u{b7} not observed";
pub(super) const NOT_RESOLVED: &str = "not resolved";
const SAME_DOCUMENT: &str = "same document";

/// `git.BLOBS`.
pub(super) const BLOBS: &str = ".git/blobs/";

const SAME_CONTENT_BASIS: &str = "derived when read, against the observation read: a HEAD file's \
    recorded blob id is the blob's id and both hold this observation's digest; the other side is \
    taken from the latest recorded observations; not recorded as a relation, and true of the \
    record now, not of the live repository";

/// `git.is_git_internal_key`.
pub(super) fn git_internal(key: &str) -> bool {
    key.starts_with(".git/")
}

// -- stored values, as Python reads them ----------------------------------------------------------

/// A JSON object, or the forward Python's `.get` on anything else deserves.
fn object_of(value: &Stored) -> Result<Object, Forward> {
    if !value.text().starts_with('{') {
        return Err(Forward::Case);
    }
    Object::parse(value.text()).ok_or(Forward::Case)
}

/// `value or []`, iterated: a list's items; nothing for a falsy value; anything else is Python's.
fn list_items(value: Option<&Stored>) -> Result<Vec<Stored>, Forward> {
    match value {
        None => Ok(Vec::new()),
        Some(value) => match value.truthy() {
            Some(false) => Ok(Vec::new()),
            Some(true) => value.items().ok_or(Forward::Case),
            None => Err(Forward::Case),
        },
    }
}

/// An observation's recorded relations, each a dict.
pub(super) fn relations(observed: &Object) -> Result<Vec<Object>, Forward> {
    list_items(observed.get("relations"))?
        .iter()
        .map(object_of)
        .collect()
}

/// A value used as a text-or-nothing key: `Ok(None)` for absent and null, `Err` for anything that
/// is neither (Python would compare or hash it in ways this door doesn't imitate).
fn text_or_none(value: Option<&Stored>) -> Result<Option<String>, Forward> {
    match value {
        None => Ok(None),
        Some(value) if value.is_null() => Ok(None),
        Some(value) => match value.string() {
            Ok(Some(text)) => Ok(Some(text)),
            _ => Err(Forward::Case),
        },
    }
}

/// `a == b` of two stored values, where both are text or nothing, or one is text.
pub(super) fn same_value(a: Option<&Stored>, b: Option<&Stored>) -> Result<bool, Forward> {
    let text = |value: Option<&Stored>| -> Option<Option<String>> {
        match value {
            None => Some(None),
            Some(value) if value.is_null() => Some(None),
            Some(value) => value.string().ok().flatten().map(Some),
        }
    };
    match (text(a), text(b)) {
        (Some(a), Some(b)) => Ok(a == b),
        _ => Err(Forward::Case),
    }
}

/// `(observed.get("native") or {}).get("blob")`.
fn native_blob(observed: &Object) -> Result<Option<Stored>, Forward> {
    match observed.get("native") {
        None => Ok(None),
        Some(native) => match native.truthy() {
            Some(false) => Ok(None),
            Some(true) => Ok(object_of(native)?.get("blob").cloned()),
            None => Err(Forward::Case),
        },
    }
}

/// `(observed.get("native") or {}).get("blob") == blob`.
fn blob_is(observed: &Object, blob: &str) -> Result<bool, Forward> {
    Ok(match native_blob(observed)? {
        None => false,
        Some(held) => match held.string() {
            Ok(Some(held)) => held == blob,
            Ok(None) => false,
            Err(_) => return Err(Forward::Case),
        },
    })
}

// -- same content ---------------------------------------------------------------------------------

/// `_may_have_same_content`: the key of an observation that can have an answer at all.
pub(super) fn may_have_same_content(observed: &Object) -> Result<Option<String>, Forward> {
    if !observed
        .says("state", "present")
        .map_err(|_| Forward::Case)?
    {
        return Ok(None);
    }
    // `str(o.get("object") or "")`.
    let key = match observed.get("object") {
        None => return Ok(None),
        Some(object) => match object.truthy() {
            Some(false) => return Ok(None),
            Some(true) => match object.string() {
                Ok(Some(key)) => key,
                _ => return Err(Forward::Case),
            },
            None => return Err(Forward::Case),
        },
    };
    if key.starts_with(BLOBS) {
        return Ok(Some(key));
    }
    if git_internal(&key) {
        return Ok(None);
    }
    Ok(match native_blob(observed)? {
        Some(blob) => match blob.truthy() {
            Some(true) => Some(key),
            Some(false) => None,
            None => return Err(Forward::Case),
        },
        None => None,
    })
}

/// One `same-content` answer: the other observation and the blob they share.
pub(super) struct Same {
    path: String,
    reference: String,
    blob: String,
    digest: Stored,
}

impl Same {
    /// The row `_same_content` builds.
    pub(super) fn row(&self) -> Object {
        let mut out = Dict::new();
        out.say("rel", "same-content");
        out.say("path", &self.path);
        out.say("ref", &self.reference);
        out.say("blob", &self.blob);
        out.put("digest", self.digest.clone());
        out.put("derived", Stored::of(&true));
        out.say("basis", SAME_CONTENT_BASIS);
        out.0
    }
}

/// `_same_content(lat, o)`: `None` where the observation can have no answer.
pub(super) fn same_content(
    lat: &BTreeMap<String, Observed>,
    observed: &Object,
) -> Result<Option<Vec<Same>>, Forward> {
    let Some(key) = may_have_same_content(observed)? else {
        return Ok(None);
    };
    let digest = observed.get_or_null("digest");
    let (blob, hits): (String, Vec<(String, Option<&Observed>)>) =
        if let Some(blob) = key.strip_prefix(BLOBS) {
            (
                blob.to_owned(),
                lat.iter()
                    .filter(|(path, _)| !git_internal(path))
                    .map(|(path, entry)| (path.clone(), Some(entry)))
                    .collect(),
            )
        } else {
            let blob = match native_blob(observed)?.map(|blob| blob.string()) {
                Some(Ok(Some(blob))) => blob,
                _ => return Err(Forward::Case),
            };
            let path = format!("{BLOBS}{blob}");
            let entry = lat.get(&path);
            (blob, vec![(path, entry)])
        };
    let mut out = Vec::new();
    for (path, entry) in hits {
        let Some(entry) = entry else {
            continue;
        };
        if entry.is_present()
            && same_value(entry.obs.get("digest"), Some(&digest))?
            && (path.starts_with(BLOBS) || blob_is(&entry.obs, &blob)?)
        {
            out.push(Same {
                path,
                reference: entry.id.clone(),
                blob: blob.clone(),
                digest: digest.clone(),
            });
        }
    }
    Ok(Some(out))
}

/// `_recorded_same_content`: a relation an earlier sweep recorded, and whether it still holds.
fn recorded_same_content(
    lat: &BTreeMap<String, Observed>,
    blob_key: &str,
    relation: &Object,
) -> Result<[(&'static str, Stored); 3], Forward> {
    // `lat.get(r.get("resolved") or "")`.
    let resolved = match relation.get("resolved") {
        None => String::new(),
        Some(value) => match value.truthy() {
            Some(false) => String::new(),
            Some(true) => text_or_none(Some(value))?.ok_or(Forward::Case)?,
            None => return Err(Forward::Case),
        },
    };
    let empty = Object::default();
    let observed = lat.get(&resolved).map_or(&empty, |entry| &entry.obs);
    let blob = lat.get(blob_key);
    // `blob_key[len(BLOBS):]` counts code points, whatever they spell.
    let tail: String = blob_key.chars().skip(BLOBS.len()).collect();
    let holds = observed
        .says("state", "present")
        .map_err(|_| Forward::Case)?
        && blob_is(observed, &tail)?
        && match blob {
            None => false,
            Some(blob) => same_value(observed.get("digest"), blob.obs.get("digest"))?,
        };
    Ok([
        ("recorded_as_of_its_sweep", Stored::of(&true)),
        ("holds_now", Stored::of(&holds)),
        (
            "note",
            Stored::of(
                &"recorded by an earlier sweep from that sweep's HEAD; the derived same-content \
                  answer is the current one",
            ),
        ),
    ])
}

// -- what a target is -----------------------------------------------------------------------------

/// `mod.selected(eff, key)` of the declaration's connector.
pub(super) enum InScope {
    /// A connector the registry refuses (unknown, or not available): everything.
    All,
    /// A folder's patterns over the key.
    Paths(Scope),
    /// A repository: its internal keys by the commit window, else the folder's patterns.
    Git(Scope, Option<Stored>),
    /// A database: the patterns over the key's table.
    Tables(Scope),
}

impl InScope {
    fn holds(&self, key: &str) -> Result<bool, Forward> {
        Ok(match self {
            InScope::All => true,
            InScope::Paths(scope) => selected(scope, key),
            InScope::Git(scope, commits) => {
                if git_internal(key) {
                    // `int(options.get("commits") or 0) > 0`.
                    match commits {
                        None => false,
                        Some(commits) => match commits.truthy() {
                            Some(false) => false,
                            _ => commits.text().parse::<i64>().map_err(|_| Forward::Case)? > 0,
                        },
                    }
                } else {
                    selected(scope, key)
                }
            }
            InScope::Tables(scope) => selected(scope, key.split('/').next().unwrap_or("")),
        })
    }
}

/// The patterns of the scope in force, as text. A pattern that isn't text raises in Python; one
/// holding `[` is a character class, which this door leaves to `fnmatch` itself.
fn patterns(list: &Stored) -> Result<Vec<String>, Forward> {
    list.items()
        .ok_or(Forward::Case)?
        .iter()
        .map(|one| match one.string() {
            Ok(Some(text)) if !text.contains('[') => Ok(text),
            _ => Err(Forward::Case),
        })
        .collect()
}

pub(super) fn in_scope(
    scope: &mut dyn ReadScope,
    declaration: &Declaration,
) -> Result<InScope, Forward> {
    // `effective_scope` is read whatever the connector: what it raises, it raises.
    let (include, exclude, options, _) = scope_shown(scope, declaration)?;
    let connector = declaration.text("connector")?;
    let held = || -> Result<Scope, Forward> {
        Ok(Scope {
            include: patterns(&include)?,
            exclude: patterns(&exclude)?,
        })
    };
    Ok(match connector.as_str() {
        "filesystem" | "rss-atom" | "web-search" | "web" => InScope::Paths(held()?),
        "git" => {
            let commits = match &options {
                None => None,
                Some(options) => object_of(options)?.get("commits").cloned(),
            };
            InScope::Git(held()?, commits)
        }
        "sqlite" => InScope::Tables(held()?),
        _ => InScope::All,
    })
}

/// What one sweep recorded of the keys it examined and did not acquire.
pub(super) struct Sweep {
    within: Option<String>,
    why: BTreeMap<String, Stored>,
}

/// `_withheld_reasons`: the collection's sweeps, newest first.
pub(super) fn sweeps(scope: &mut dyn ReadScope, collection: &str) -> Result<Vec<Sweep>, Forward> {
    let mut details = Vec::new();
    let mut case = false;
    scope.query(SWEEPS, &[Param::Text(collection)], &mut |row| {
        match text_column(row, 1)?.and_then(|text| Object::parse(&text)) {
            Some(detail) => details.push(detail),
            None => case = true,
        }
        Ok(Flow::Continue)
    })?;
    if case {
        return Err(Forward::Case);
    }
    let mut out = Vec::new();
    for detail in details.iter().rev() {
        let within = match detail.get("scope") {
            None => None,
            Some(held) => match held.truthy() {
                Some(false) => None,
                Some(true) => match object_of(held)?.get("within") {
                    None => None,
                    Some(within) => match within.truthy() {
                        Some(false) => None,
                        // A truthy non-string meets `within + "/"`.
                        Some(true) => Some(text_or_none(Some(within))?.ok_or(Forward::Case)?),
                        None => return Err(Forward::Case),
                    },
                },
                None => return Err(Forward::Case),
            },
        };
        let reason_of = |row: &Stored| -> Result<(String, Stored), Forward> {
            let row = object_of(row)?;
            let path =
                text_or_none(Some(row.get("path").ok_or(Forward::Case)?))?.ok_or(Forward::Case)?;
            let reason = row.get("reason").ok_or(Forward::Case)?.clone();
            Ok((path, reason))
        };
        let mut why = BTreeMap::new();
        for row in list_items(detail.get("not_acquired"))? {
            let (path, reason) = reason_of(&row)?;
            why.insert(path, reason);
        }
        // `{... for r in refused if r.get("path") not in why}`: a later refused row of one path
        // replaces an earlier one, but none replaces what `not_acquired` said.
        let mut refused = BTreeMap::new();
        for row in list_items(detail.get("refused"))? {
            let held = object_of(&row)?;
            let known = text_or_none(held.get("path"))?.is_some_and(|path| why.contains_key(&path));
            if !known {
                let (path, reason) = reason_of(&row)?;
                refused.insert(path, reason);
            }
        }
        why.extend(refused);
        out.push(Sweep { within, why });
    }
    Ok(out)
}

/// The reason the latest sweep that examined a key recorded for not acquiring it.
fn withheld<'a>(sweeps: &'a [Sweep], key: &str) -> Option<&'a Stored> {
    for sweep in sweeps {
        if let Some(reason) = sweep.why.get(key) {
            return Some(reason);
        }
        match &sweep.within {
            None => return None,
            Some(within) if key == within || key.starts_with(&format!("{within}/")) => {
                return None;
            }
            Some(_) => {}
        }
    }
    None
}

/// `_target_status`'s `status(r)`: what a recorded relation's target is.
pub(super) fn status(
    relation: &Object,
    lat: &BTreeMap<String, Observed>,
    area: &InScope,
    sweeps: &[Sweep],
) -> Result<Vec<(&'static str, Stored)>, Forward> {
    let resolution = relation
        .get("resolution")
        .and_then(|value| value.string().ok().flatten());
    let resolved = relation.get("resolved");
    let named = match resolved {
        None => false,
        Some(value) => value.truthy().ok_or(Forward::Case)?,
    };
    let word = |target: &str| ("target", Stored::of(&target));
    let flag = |held: bool| ("in_scope", Stored::of(&held));
    if resolution.as_deref() == Some("in-collection") && named {
        let key = text_or_none(resolved)?.ok_or(Forward::Case)?;
        if let Some(entry) = lat.get(&key) {
            let target = if entry.is_present() { ACQUIRED } else { ABSENT };
            return Ok(vec![
                word(target),
                ("target_ref", Stored::of(&entry.id)),
                flag(area.holds(&key)?),
            ]);
        }
        if !area.holds(&key)? {
            return Ok(vec![word(OUTSIDE_SCOPE), flag(false)]);
        }
        if let Some(why) = withheld(sweeps, &key)
            && why.truthy().ok_or(Forward::Case)?
        {
            return Ok(vec![word(WITHHELD), ("reason", why.clone()), flag(true)]);
        }
        return Ok(vec![word(NOT_OBSERVED), flag(true)]);
    }
    Ok(vec![word(match resolution.as_deref() {
        Some("outside-collection" | "absolute" | "external") => OUTSIDE_COLLECTION,
        Some("same-document") => SAME_DOCUMENT,
        _ => NOT_RESOLVED,
    })])
}

// -- links ----------------------------------------------------------------------------------------

/// `observation(e)["object"]` of every Admission through the last one of a capture.
pub(super) fn captured_latest(
    scope: &mut dyn ReadScope,
    declaration: &Declaration,
    batch: Option<&Stored>,
) -> Result<Option<BTreeMap<String, Observed>>, Forward> {
    let source = source_of(declaration)?;
    let entries = admissions(scope, &source)?;
    let mut end = None;
    for (index, entry) in entries.iter().enumerate() {
        if same_value(entry.obs.get("batch"), batch)? {
            end = Some(index);
        }
    }
    let Some(end) = end else {
        return Ok(None);
    };
    let mut out = BTreeMap::new();
    for entry in entries.into_iter().take(end + 1) {
        let key = entry.object()?.ok_or(Forward::Case)?;
        out.insert(key, entry);
    }
    Ok(Some(out))
}

/// One `linked_from` row's first fields.
fn from_row(
    declaration: &Declaration,
    key: &str,
    entry: &Observed,
    relation: &Object,
) -> Result<Dict, Forward> {
    let mut row = Dict::new();
    row.say("from", key);
    row.put(
        "label",
        label(declaration.detail.get("connector"), key, &entry.obs)?,
    );
    row.say("ref", &entry.id);
    row.put("rel", relation.get("rel").ok_or(Forward::Case)?.clone());
    Ok(row)
}

/// The capture-time projection: targets as recorded by the end of one capture batch.
fn at_capture(
    scope: &mut dyn ReadScope,
    declaration: &Declaration,
    given: &str,
    path: &str,
    reference: &str,
) -> Answered {
    let me = match bulk_admission(scope, reference)? {
        Ok(me) => me,
        Err(why) => return refused(&why),
    };
    let named = |key: &str, word: &str| {
        me.obs
            .get(key)
            .and_then(|value| value.string().ok().flatten())
            .as_deref()
            == Some(word)
    };
    if !named("collection", given) || !named("object", path) {
        return refused("capture-time reference must name this collection and key",
        );
    }
    let Some(lat) = captured_latest(scope, declaration, me.obs.get("batch"))? else {
        return refused("capture batch is not reconstructable from this collection's record",
        );
    };
    let mut out_links = Vec::new();
    for mut relation in relations(&me.obs)? {
        let target = text_or_none(relation.get("resolved"))?.and_then(|key| lat.get(&key));
        let state = target.and_then(|entry| {
            entry
                .obs
                .get("state")
                .and_then(|value| value.string().ok().flatten())
        });
        let word = match state.as_deref() {
            Some("present") => ACQUIRED,
            Some("absent") => ABSENT,
            _ => {
                if relation
                    .get("resolved")
                    .map_or(Some(false), Stored::truthy)
                    .ok_or(Forward::Case)?
                {
                    NOT_OBSERVED
                } else {
                    NOT_RESOLVED
                }
            }
        };
        relation.set("target", Stored::of(&word));
        relation.set(
            "target_ref",
            target.map_or_else(Stored::null, |entry| Stored::of(&entry.id)),
        );
        out_links.push(relation);
    }
    let mut inbound = Vec::new();
    for (key, entry) in &lat {
        if !entry.is_present() {
            continue;
        }
        for relation in relations(&entry.obs)? {
            if text_or_none(relation.get("resolved"))
                .ok()
                .flatten()
                .as_deref()
                != Some(path)
            {
                continue;
            }
            let mut row = from_row(declaration, key, entry, &relation)?;
            row.put(
                "authored",
                relation
                    .get("authored")
                    .cloned()
                    .unwrap_or_else(|| Stored::of(&"")),
            );
            inbound.push(row.0);
        }
    }
    let acquired = me.obs.says("state", "present").map_err(|_| Forward::Case)?;
    let mut out = Dict::new();
    out.say("collection", given);
    out.say("path", path);
    out.say("label", path);
    out.say("ref", reference);
    out.say("state", if acquired { "acquired" } else { ABSENT });
    out.put("links", Stored::of(&out_links));
    out.put("linked_from", Stored::of(&inbound));
    out.say("projection", "capture-time");
    out.put("batch", me.obs.get_or_null("batch"));
    out.say(
        "note",
        "targets as recorded by the end of this capture batch; never the live source",
    );
    out.finish()
}

/// `reading.links` of the latest record.
fn latest_links(scope: &mut dyn ReadScope, declaration: &Declaration, path: &str) -> Answered {
    let source = source_of(declaration)?;
    let lat = latest(scope, &source)?;
    let area = in_scope(scope, declaration)?;
    let collection = declaration.text("collection")?;
    let sweeps = sweeps(scope, &collection)?;
    let me = lat.get(path);
    let mut out_links = Vec::new();
    if let Some(me) = me {
        for mut relation in relations(&me.obs)? {
            // A RELATION RECORDED UNDER `markdown-links/1` carried `in_scope` as of its sweep.
            relation.remove("in_scope");
            for (key, value) in status(&relation, &lat, &area, &sweeps)? {
                relation.set(key, value);
            }
            if relation
                .says("rel", "same-content")
                .map_err(|_| Forward::Case)?
            {
                for (key, value) in recorded_same_content(&lat, path, &relation)? {
                    relation.set(key, value);
                }
            }
            out_links.push(relation);
        }
    }
    let mut inbound = Vec::new();
    for (key, entry) in &lat {
        if !entry.is_present() {
            continue;
        }
        for relation in relations(&entry.obs)? {
            if text_or_none(relation.get("resolved"))
                .ok()
                .flatten()
                .as_deref()
                != Some(path)
            {
                continue;
            }
            let mut row = from_row(declaration, key, entry, &relation)?;
            row.put(
                "authored",
                relation.get("authored").ok_or(Forward::Case)?.clone(),
            );
            // `r["rel"]` is the row's, so it is there.
            if relation
                .says("rel", "same-content")
                .map_err(|_| Forward::Case)?
            {
                for (field, value) in recorded_same_content(&lat, key, &relation)? {
                    row.put(field, value);
                }
            }
            inbound.push(row.0);
        }
    }
    // Same-content is derived from the record, in both directions.
    if declaration.text("connector")? == "git" {
        let empty = Object::default();
        let observed = me.map_or(&empty, |entry| &entry.obs);
        for same in same_content(&lat, observed)?.unwrap_or_default() {
            let mut out = Dict::new();
            out.say("rel", "same-content");
            out.say("resolved", &same.path);
            out.say("target", ACQUIRED);
            out.say("ref", &same.reference);
            out.say("blob", &same.blob);
            out.put("derived", Stored::of(&true));
            out.say("basis", SAME_CONTENT_BASIS);
            out_links.push(out.0);
            let mut back = Dict::new();
            back.say("from", &same.path);
            // `_label(d, path)` with no observation is the key itself.
            back.say("label", &same.path);
            back.say("ref", &same.reference);
            back.say("rel", "same-content");
            back.put("derived", Stored::of(&true));
            back.say("basis", SAME_CONTENT_BASIS);
            inbound.push(back.0);
        }
    }
    let state = match me {
        None => "not acquired",
        Some(me) if me.is_present() => "acquired",
        Some(_) => ABSENT,
    };
    let mut out = Dict::new();
    out.put("collection", declaration.held("collection")?.clone());
    out.say("path", path);
    out.say("label", path);
    out.put(
        "ref",
        me.map_or_else(Stored::null, |entry| Stored::of(&entry.id)),
    );
    out.say("state", state);
    out.put("links", Stored::of(&out_links));
    out.put("linked_from", Stored::of(&inbound));
    out.say(
        "note",
        "statuses are read from the record, never the live source",
    );
    out.finish()
}

/// `_result`'s `source_links` branch.
pub(super) fn source_links(args: &Map<String, Value>, record: &dyn RecordReader) -> Answered {
    let parsed = (|| {
        let collection = text_arg("source_links", args, "collection", true, None)?;
        let path = text_arg("source_links", args, "path", true, None)?;
        let reference = text_arg("source_links", args, "ref", false, None)?;
        Ok((collection, path, reference))
    })();
    let (collection, path, reference) = match parsed {
        Ok((Some(collection), Some(path), reference)) => (collection, path, reference),
        Ok(_) => return Err(Forward::Case),
        Err(Stop::Say(why)) => return refused(&why),
        Err(Stop::Forward) => return Err(Forward::Case),
    };
    links_of(record, &collection, &path, reference.as_deref())
}

/// `reading.links(corpus, collection, path, ref=reference)`, its arguments as given.
pub(super) fn links_of(
    record: &dyn RecordReader,
    collection: &str,
    path: &str,
    reference: Option<&str>,
) -> Answered {
    let mut scope = record.read_scope(class())?;
    let declaration = match the_collection(&mut *scope, collection)? {
        Err(why) => return refused(&why),
        Ok(declaration) => declaration,
    };
    let path = key_of(&declaration, path);
    match reference {
        Some(reference) => at_capture(&mut *scope, &declaration, collection, &path, reference),
        None => latest_links(&mut *scope, &declaration, &path),
    }
}
