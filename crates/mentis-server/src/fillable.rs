//! `resolve` of a Turn: its `fillable` (`Surface._fillable` and `_fill_blocks`) — the fillable blocks
//! of the post as it now reads, each with whether what is filled in it can be saved and its fields,
//! and the response sets standing on it.
//!
//! The blocks come from the object listing of the post and the window's own fill engine, as
//! `find`'s form hits do. Whatever Python would word or raise on forwards ([`Said::Python`]).

use std::time::Instant;

use mentis_ops::fill::{self, Checker, Stop};
use mentis_ops::pyjson::{Py, dict};
use mentis_ops::window::Window;
use mentis_ops::window::objects::{Objects, ObjectsArgs, ObjectsAsk};
use mentis_ops::{OpError, ReadRequest};
use mentis_record::{READ_SCOPE_LIMIT, ReadClass, ReadScope, RecordReader};

/// Why this door does not answer.
pub enum Said {
    /// Python's to say.
    Python,
    /// The record could not be read, or the lane is too busy: the op's error.
    Op(OpError),
}

impl From<Stop> for Said {
    fn from(stop: Stop) -> Said {
        match stop {
            Stop::Op(e) => Said::Op(e),
            Stop::Refused(_) | Stop::Unowned(_) => Said::Python,
        }
    }
}

impl From<OpError> for Said {
    fn from(e: OpError) -> Said {
        Said::Op(e)
    }
}

/// `_FILL_TYPES`.
const FILL_TYPES: [&str; 4] = ["form", "checklist", "table", "pad"];
/// `FIELDS_MAX`.
const FIELDS_MAX: usize = 100;

const NOTE: &str = "resolve a response set (ent-...) for each field's value, who set it and when; \
answer a field with `answer`";
const DELETED_NOTE: &str =
    "the post was deleted: its response sets are kept as history and accept no new answers";

/// `_FILL_FENCE.search(text)`: ^[ \t]*(`{3,}|~{3,})[ \t]*(form|checklist|table|pad|panel)\b, per line.
pub fn fenced(text: &str) -> bool {
    text.split('\n').any(|line| {
        let line = line.trim_start_matches([' ', '\t']);
        let rest = match line.chars().next() {
            Some(c @ ('`' | '~')) => {
                let after = line.trim_start_matches(c);
                if line.len() - after.len() < 3 {
                    return false;
                }
                after
            }
            _ => return false,
        };
        let rest = rest.trim_start_matches([' ', '\t']);
        ["form", "checklist", "table", "pad", "panel"].iter().any(|word| {
            rest.strip_prefix(word).is_some_and(|after| {
                !after
                    .chars()
                    .next()
                    .is_some_and(|c| c.is_alphanumeric() || c == '_')
            })
        })
    })
}

fn listed(check: &Py) -> Result<Vec<Py>, Said> {
    let Some(fields) = check.get("fields").and_then(Py::as_list) else {
        return Err(Said::Python);
    };
    Ok(fields
        .iter()
        .map(|f| dict(["id", "label", "kind", "required"].map(|k| (k, f.get(k).cloned().unwrap_or(Py::None)))))
        .collect())
}

/// Pushes `fields[:FIELDS_MAX]` and `fields_not_listed`.
fn put_fields(row: &mut Vec<(String, Py)>, fields: Vec<Py>) {
    let more = fields.len().saturating_sub(FIELDS_MAX);
    row.push(("fields".into(), Py::List(fields.into_iter().take(FIELDS_MAX).collect())));
    if more > 0 {
        row.push(("fields_not_listed".into(), Py::int(more as i64)));
    }
}

/// `_fill_blocks(root, parts)`.
fn fill_blocks(
    record: &dyn RecordReader,
    window: &Window,
    root: &str,
    parts: &Py,
) -> Result<Py, Said> {
    use mentis_ops::window::Finished;
    let bundle = window.bundle()?;
    let request = ReadRequest {
        args: ObjectsArgs {
            bundle: bundle.clone(),
            ask: ObjectsAsk::Post {
                root: root.to_owned(),
                version: None,
            },
        },
        cursor: None,
        limit: None,
        deadline: Instant::now() + READ_SCOPE_LIMIT,
    };
    // What `post_objects` raises Python words as `{checked: False, why_not: "<Type>: <text>"}`.
    let planned = match mentis_ops::run(&Objects { window }, record, ReadClass::Agent, &request) {
        Ok(mut got) => got.rows.pop().map(|mentis_ops::window::Prepared(plan)| plan),
        Err(OpError::BadRequest { .. } | OpError::NotFound { .. }) => return Err(Said::Python),
        Err(e) => return Err(e.into()),
    };
    let Some(plan) = planned else {
        return Err(Said::Python);
    };
    let listing = match plan.finish(window) {
        Ok(Finished::Answer(body)) => body,
        Ok(Finished::Unresolved(_)) | Err(OpError::BadRequest { .. } | OpError::NotFound { .. }) => {
            return Err(Said::Python);
        }
        Err(e) => return Err(e.into()),
    };
    if !listing.get("extracted").is_some_and(Py::truthy) {
        let why = |k: &str| listing.get(k).cloned().filter(Py::truthy);
        let why_not = why("why_not").or_else(|| why("why")).unwrap_or(Py::None);
        return Ok(dict([("checked", Py::Bool(false)), ("why_not", why_not)]));
    }
    let Some(objects) = listing.get("objects").and_then(Py::as_list) else {
        return Err(Said::Python);
    };
    let parts = match parts {
        Py::List(items) => items.as_slice(),
        _ => &[],
    };
    let checker = Checker {
        engines: window.engines(),
        bundle: &bundle,
        path: &window.bundle_text(),
    };
    let mut rows = Vec::new();
    for o in objects {
        let kind = o.get("type").and_then(Py::as_str);
        if o.get("kind").and_then(Py::as_str) != Some("block")
            || !kind.is_some_and(|k| FILL_TYPES.contains(&k))
        {
            continue;
        }
        let kind = kind.unwrap_or_default();
        let part = o.get("part").cloned().unwrap_or(Py::None);
        let text = match &part {
            Py::Int(d) => d
                .parse::<usize>()
                .ok()
                .and_then(|i| parts.get(i))
                .filter(|p| p.is_dict())
                .and_then(|p| p.get("text").cloned()),
            _ => None,
        };
        let text = match text {
            None | Some(Py::None) => None,
            Some(Py::Str(t)) => Some(t),
            Some(_) => return Err(Said::Python),
        };
        let name = o.get("name").cloned().unwrap_or(Py::None);
        let unnamed = !name.truthy() || text.is_none();
        let read = if kind == "table" || unnamed {
            let block = o.get("block").cloned().unwrap_or(Py::Dict(Vec::new()));
            let said = |k: &str| match block.get(k) {
                None | Some(Py::None) => Ok(String::new()),
                Some(v) if !v.truthy() => Ok(String::new()),
                Some(Py::Str(t)) => Ok(t.clone()),
                Some(_) => Err(Said::Python),
            };
            let closed = !matches!(block.get("closed"), Some(Py::Bool(false)));
            Some(checker.fill_of(&said("type")?, &said("info")?, &said("body")?, closed)?)
        } else {
            None
        };
        let checked = |r: &Py| r.get("checked").is_some_and(Py::truthy);
        if kind == "table" {
            let Some(r) = &read else { return Err(Said::Python) };
            if checked(r) && r.get("fillable") == Some(&Py::Bool(false)) {
                continue; // a table nobody edits or selects in
            }
        }
        let mut row: Vec<(String, Py)> = vec![
            ("part".into(), part),
            ("block".into(), name.clone()),
            ("type".into(), Py::str(kind)),
            ("title".into(), o.get("title").cloned().unwrap_or(Py::None)),
            ("line".into(), o.get("line").cloned().unwrap_or(Py::None)),
            (
                "nested".into(),
                Py::Bool(o.get("parent").is_some_and(|p| *p != Py::None)),
            ),
        ];
        if unnamed {
            let read = read.ok_or(Said::Python)?;
            let fields = if checked(&read) { listed(&read)? } else { Vec::new() };
            let why = match o.get("duplicate") {
                Some(d) if d.truthy() => {
                    let Py::Str(d) = d else { return Err(Said::Python) };
                    format!("another block in this post also says name={d}")
                }
                _ => "it has no usable name=".to_owned(),
            };
            row.push(("saveable".into(), Py::Bool(false)));
            row.push(("why".into(), Py::List(vec![Py::Str(why)])));
            put_fields(&mut row, fields);
            if !checked(&read) {
                row.push(("why_not".into(), read.get("why_not").cloned().unwrap_or(Py::None)));
            }
            rows.push(Py::Dict(row));
            continue;
        }
        let Py::Str(block_name) = &name else {
            return Err(Said::Python);
        };
        let check = checker.answers(text.as_deref().unwrap_or_default(), block_name, Py::Dict(Vec::new()))?;
        if !checked(&check) {
            row.push(("saveable".into(), Py::None));
            row.push(("why_not".into(), check.get("why_not").cloned().unwrap_or(Py::None)));
        } else {
            row.push(("saveable".into(), check.get("saveable").cloned().ok_or(Said::Python)?));
            row.push(("why".into(), check.get("why").cloned().ok_or(Said::Python)?));
            put_fields(&mut row, listed(&check)?);
        }
        rows.push(Py::Dict(row));
    }
    Ok(dict([("checked", Py::Bool(true)), ("blocks", Py::List(rows))]))
}

/// `_fillable(ref, e)`: `None` for a post with neither blocks nor sets.
pub fn fillable(
    scope: &mut dyn ReadScope,
    record: &dyn RecordReader,
    window: &Window,
    reference: &str,
    parts: &Py,
    deleted: bool,
) -> Result<Option<Py>, Said> {
    let root = fill::post_root(scope, reference)?;
    let sets = fill::sets_on(scope, &root)?;
    let mut fence = false;
    if let Py::List(items) = parts {
        for p in items {
            if p.is_dict() && p.get("type").and_then(Py::as_str) == Some("text") {
                match p.get("text") {
                    None | Some(Py::None) => {}
                    Some(t) if !t.truthy() => {}
                    Some(Py::Str(t)) => fence |= fenced(t),
                    Some(_) => return Err(Said::Python),
                }
            }
        }
    }
    if sets.is_empty() && (deleted || !fence) {
        return Ok(None);
    }
    let mut briefs = Vec::with_capacity(sets.len());
    for s in sets {
        let answers = fill::members(scope, &s.id, "answer")?.len();
        let b = |k: &str| s.body.get(k).cloned().unwrap_or(Py::None);
        briefs.push((
            s.id.clone(),
            b("part"),
            b("block"),
            dict([
                ("set", Py::Str(s.id.clone())),
                ("part", b("part")),
                ("block", b("block")),
                ("mode", b("mode")),
                ("holder", b("holder")),
                ("answers", Py::int(answers as i64)),
            ]),
        ));
    }
    let mut out: Vec<(String, Py)> = Vec::new();
    if deleted {
        out.push(("source_deleted".into(), Py::Bool(true)));
        out.push(("blocks".into(), Py::List(Vec::new())));
        out.push(("note".into(), Py::str(DELETED_NOTE)));
    } else if fence {
        let Py::Dict(got) = fill_blocks(record, window, &root, parts)? else {
            return Err(Said::Python);
        };
        out = got;
    } else {
        out.push(("checked".into(), Py::Bool(true)));
        out.push(("blocks".into(), Py::List(Vec::new())));
    }
    let mut placed: Vec<String> = Vec::new();
    for (key, value) in &mut out {
        if key != "blocks" {
            continue;
        }
        let Py::List(rows) = value else { continue };
        for row in rows.iter_mut() {
            let Py::Dict(fields) = row else { continue };
            let get = |k: &str| fields.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone()).unwrap_or(Py::None);
            let (rpart, rblock) = (get("part"), get("block"));
            let mine: Vec<Py> = briefs
                .iter()
                .filter(|(_, p, b, _)| rblock.truthy() && fill::same_value(p, &rpart) && fill::same_value(b, &rblock))
                .map(|(id, _, _, brief)| {
                    placed.push(id.clone());
                    brief.clone()
                })
                .collect();
            fields.push(("sets".into(), Py::List(mine)));
        }
    }
    let rest: Vec<Py> = briefs
        .iter()
        .filter(|(id, ..)| !placed.contains(id))
        .map(|(.., brief)| brief.clone())
        .collect();
    if !rest.is_empty() {
        out.push(("sets_without_block".into(), Py::List(rest)));
    }
    if !out.iter().any(|(k, _)| k == "note") {
        out.push(("note".into(), Py::str(NOTE)));
    }
    Ok(Some(Py::Dict(out)))
}
