//! "This record was made later about that expectation, outcome claim or Turn":
//! `completion.check_regarding` and `link_regarding`. Neutral: nothing is reopened, blamed or
//! rewritten. The `regards` Relation is defined in the Brain on its first use, as Python's
//! `_ensure_relation` defines it. Every read is a point read by id.

use mentis_record::pyjson::{self, Py};
use mentis_record::write::EntryRecord;

use crate::artifacts::{R, Rec, fwd, py_str, repr};
use crate::leases::is_py_space;
use crate::turns::{EXPECTATION, World, definition, link_at};

const REGARDS: &str = "regards";
const REGARDS_INVERSE: &str = "regarded-by";
const REGARDS_MEANING: &str = "This record was made later about that expectation, outcome claim \
     or Turn. Neutral: it reopens nothing, blames nobody and rewrites nothing; the original claim \
     and its evidence stand as recorded.";
const MAX_REGARDING: usize = 20;
const OUTCOME_CLAIMED: &str = "outcome-claimed";

/// `check_regarding(cv, ids)`: the ids, de-duplicated, each an expectation, an outcome claim or
/// a Turn in this record; or the words refusing the first that is not.
pub(crate) fn check_regarding(
    rec: &mut Rec<'_, '_>,
    ids: Option<&Py>,
) -> R<Result<Vec<String>, String>> {
    let named: Vec<String> = match ids {
        None | Some(Py::None) => Vec::new(),
        Some(Py::Str(s)) => vec![s.clone()],
        Some(Py::List(items)) => items.iter().map(py_str).collect::<R<_>>()?,
        Some(_) => return fwd("a `regarding` Python iterates its own way"),
    };
    let mut out: Vec<String> = Vec::new();
    for id in named {
        let id = id.trim_matches(is_py_space);
        if !id.is_empty() && !out.iter().any(|seen| seen == id) {
            out.push(id.to_owned());
        }
    }
    if out.len() > MAX_REGARDING {
        return Ok(Err(format!(
            "`regarding` names at most {MAX_REGARDING} records"
        )));
    }
    for id in &out {
        if id.starts_with("opr-")
            && let Some(act) = rec.act(Some(id))?
        {
            if !act.is(EXPECTATION) && !act.is(OUTCOME_CLAIMED) {
                return Ok(Err(format!(
                    "{} is a {} act; `regarding` names an expectation, an outcome claim or a Turn",
                    repr(id)?,
                    repr(&act.act)?
                )));
            }
            continue;
        }
        if rec.entry(id)?.is_none() {
            return Ok(Err(format!(
                "{} is not an expectation, an outcome claim or a Turn in this record",
                repr(id)?
            )));
        }
    }
    Ok(Ok(out))
}

/// `link_regarding`, of ids already checked: a `regards` link from `record` to each, attributed
/// to `actor`. Answers the link ids.
pub(crate) fn link_regarding(
    rec: &mut Rec<'_, '_>,
    world: &mut World<'_>,
    record: &str,
    ids: &[String],
    actor: &str,
    written_by: &Option<String>,
) -> R<Vec<String>> {
    let (now, new_id) = (world.now, &mut *world.new_id);
    link_regarding_at(rec, now, new_id, record, ids, actor, written_by)
}

/// [`link_regarding`] for a writer with a clock and fresh ids but no worker call's world (the
/// agent post's `owe`).
pub(crate) fn link_regarding_at(
    rec: &mut Rec<'_, '_>,
    now: f64,
    new_id: &mut dyn FnMut(&str) -> String,
    record: &str,
    ids: &[String],
    actor: &str,
    written_by: &Option<String>,
) -> R<Vec<String>> {
    if ids.is_empty() || record.is_empty() {
        return Ok(Vec::new());
    }
    if definition(rec, REGARDS)?.is_none() {
        let id = new_id("def");
        rec.tx.append_entry(&EntryRecord {
            id,
            family: "definition".into(),
            def_name: Some(REGARDS.into()),
            def_version: Some(1),
            body: pyjson::dict([
                ("meaning", Py::str(REGARDS_MEANING)),
                ("relation", Py::str(REGARDS)),
                ("inverse", Py::str(REGARDS_INVERSE)),
                ("directed", Py::Bool(true)),
                ("substrate_role", Py::None),
            ]),
            attributed_to: "human".into(),
            written_by: None,
            recorded_at: now,
            origin: None,
            link_from: None,
            link_to: None,
            link_relation: None,
            link_relation_version: None,
        })?;
    }
    ids.iter()
        .map(|to| {
            link_at(
                rec,
                now,
                &mut *new_id,
                record,
                to,
                REGARDS,
                "recorded later, regarding this",
                actor,
                written_by,
            )
        })
        .collect()
}
