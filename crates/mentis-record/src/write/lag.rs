//! `erasure.lagging`: the `ref_index` rows a read adds where a writer that does not keep the index
//! left it behind -- computed through a read scope and never written, with the very extraction an
//! append indexes with ([`super::refs`]).

use crate::pyjson::Py;
use crate::{Flow, Param, ReadScope, RecordError, Row, Value};

use super::refs::{act_refs, decode, delivery_refs, entry_refs};

/// One row as `erasure.lagging` gives it: (src, src_conversation, target, kind). An entry's home
/// is never looked up there (`home_of` is `lambda s: None`).
pub type LagRow = (String, Option<String>, String, String);

const MARKS: &str = "SELECT entry_seq, op_seq, delivery_seq FROM ref_index_mark WHERE one = 1";
const ENTRIES: &str = "SELECT seq, id, family, body, link_from, link_to, link_relation FROM entry WHERE seq > ? ORDER BY seq";
const ACTS: &str = "SELECT seq, id, act, conversation, about, detail, because FROM operational WHERE seq > ? ORDER BY seq";
const DELIVERIES: &str =
    "SELECT seq, id, conversation, material FROM delivery WHERE seq > ? ORDER BY seq";

/// `lagging`'s statements, for the door's query-plan guard.
pub const LAG_STATEMENTS: [&str; 4] = [MARKS, ENTRIES, ACTS, DELIVERIES];

fn text(row: &dyn Row, i: usize) -> Result<Option<String>, RecordError> {
    Ok(row.value(i)?.text().map(str::to_owned))
}

fn seq(row: &dyn Row, i: usize) -> Result<i64, RecordError> {
    Ok(match row.value(i)? {
        Value::Integer(n) => n,
        _ => 0,
    })
}

/// `erasure._decode`: `json.loads`, or `None` where it raises. `Err` only where this can't tell
/// what Python would read.
fn decoded(raw: Option<&str>) -> Result<Option<Py>, String> {
    decode(raw).map_err(|e| e.to_string())
}

/// `erasure.lagging(query)`: the ref rows of every record row after the index's mark. `Err` says
/// why it can't be read as Python reads it.
pub fn lagging(scope: &mut dyn ReadScope) -> Result<Vec<LagRow>, String> {
    let mut marks = (0_i64, 0_i64, 0_i64);
    scope
        .query(MARKS, &[], &mut |r| {
            marks = (seq(r, 0)?, seq(r, 1)?, seq(r, 2)?);
            Ok(Flow::Stop)
        })
        .map_err(|e| e.to_string())?;
    let mut entries = Vec::new();
    scope
        .query(ENTRIES, &[Param::Integer(marks.0)], &mut |r| {
            entries.push((
                text(r, 1)?.unwrap_or_default(),
                text(r, 2)?.unwrap_or_default(),
                text(r, 3)?,
                text(r, 4)?,
                text(r, 5)?,
                text(r, 6)?,
            ));
            Ok(Flow::Continue)
        })
        .map_err(|e| e.to_string())?;
    let mut rows = Vec::new();
    for (eid, family, body, lf, lt, rel) in entries {
        if family == "definition" {
            continue;
        }
        let body = decoded(body.as_deref())?;
        let found = entry_refs(&eid, body.as_ref(), lf.as_deref(), lt.as_deref(), rel.as_deref())
            .map_err(|e| e.to_string())?;
        rows.extend(found.into_iter().map(|(src, t, kind)| (src, None, t, kind)));
    }
    let mut acts = Vec::new();
    scope
        .query(ACTS, &[Param::Integer(marks.1)], &mut |r| {
            acts.push((
                text(r, 1)?.unwrap_or_default(),
                text(r, 2)?.unwrap_or_default(),
                text(r, 3)?,
                text(r, 4)?,
                text(r, 5)?,
                text(r, 6)?,
            ));
            Ok(Flow::Continue)
        })
        .map_err(|e| e.to_string())?;
    for (aid, act, conv, about, detail, because) in acts {
        // `_decode(about) or []`
        let about = decoded(about.as_deref())?
            .filter(Py::truthy)
            .unwrap_or(Py::List(Vec::new()));
        let detail = decoded(detail.as_deref())?;
        let found = act_refs(&aid, &act, &about, detail.as_ref(), because.as_deref())
            .map_err(|e| e.to_string())?;
        rows.extend(found.into_iter().map(|(src, t, kind)| (src, conv.clone(), t, kind)));
    }
    let mut deliveries = Vec::new();
    scope
        .query(DELIVERIES, &[Param::Integer(marks.2)], &mut |r| {
            deliveries.push((text(r, 1)?.unwrap_or_default(), text(r, 2)?, text(r, 3)?));
            Ok(Flow::Continue)
        })
        .map_err(|e| e.to_string())?;
    for (did, conv, material) in deliveries {
        let material = decoded(material.as_deref())?;
        let found = delivery_refs(&did, material.as_ref()).map_err(|e| e.to_string())?;
        rows.extend(found.into_iter().map(|(src, t, kind)| (src, conv.clone(), t, kind)));
    }
    Ok(rows)
}
