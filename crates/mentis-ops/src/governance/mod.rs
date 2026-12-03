//! The owner's governance reads (`M5-REMAINING.md` section 6): what `mentis/web/__init__.py`'s
//! `/api/governance/*` and `/api/ladder/*` routes answer. Each read answers Python's `dict` whole,
//! and a shape it cannot say exactly is `NotOwned`.

pub mod authoring;
pub mod delivered;
pub(crate) mod facts;
pub mod history;
pub mod ladder;
pub mod record;
pub(crate) mod records;

/// `ladder.adoption_status(corpus, eid)`: where this entry is on the ladder, read now.
pub fn adoption_status_of(
    scope: &mut dyn mentis_record::ReadScope,
    id: &str,
) -> Result<&'static str, crate::OpError> {
    let mut rec = records::Records::new(scope);
    facts::adoption_status(&mut rec, id)
}

/// `governance.disputes_of`'s rows, for a writer returning the same post-write view.
pub fn disputes_of(
    scope: &mut dyn mentis_record::ReadScope,
    id: &str,
) -> Result<Vec<crate::pyjson::Py>, crate::OpError> {
    let mut rec = records::Records::new(scope);
    facts::dispute_rows(&mut rec, id)
}

/// First `max` target references of `ladder.basis_of(corpus, eid)`, reusing `facts::grounds`.
pub fn basis_refs_of(
    scope: &mut dyn mentis_record::ReadScope,
    id: &str,
    max: usize,
) -> Result<Vec<String>, crate::OpError> {
    let mut rec = records::Records::new(scope);
    let links = facts::grounds(&mut rec, id)?;
    Ok(links
        .into_iter()
        .take(max)
        .map(|link| link.target().to_owned())
        .collect())
}
pub mod suitability;
mod summaries;

/// `web.ladder._said` of a stored body: the words a record's summary is bound to.
pub fn summary_words(body: &crate::pyjson::Py) -> String {
    ladder::said_of_body(body)
}

/// `web.ladder._summary` of a stored entry as the Brain's files now keep it, but for `by_alias`.
pub fn summary_shown(
    root: &std::path::Path,
    id: &str,
    body: &crate::pyjson::Py,
) -> Result<crate::pyjson::Py, crate::OpError> {
    let name = body
        .get("name")
        .and_then(crate::pyjson::Py::as_str)
        .filter(|name| !crate::python::strip(name).is_empty());
    let kept = summaries::Summaries::read(root)?;
    summaries::shown(&kept, id, &summary_words(body), name)
}

use mentis_record::Position;

use crate::ReadAnswer;
use crate::pyjson::Py;
use crate::window::collections::PyRow;

/// Every statement these reads run, for the plan guard.
pub fn statements() -> Vec<&'static str> {
    let mut all = Vec::new();
    all.extend_from_slice(authoring::STATEMENTS);
    all.extend_from_slice(records::STATEMENTS);
    all.extend_from_slice(delivered::STATEMENTS);
    all.extend_from_slice(suitability::STATEMENTS);
    all.extend_from_slice(history::STATEMENTS);
    all.extend_from_slice(ladder::STATEMENTS);
    all.extend_from_slice(record::STATEMENTS);
    all
}

/// One answer, whole.
pub(crate) fn answer(as_of: Position, value: Py) -> ReadAnswer<PyRow> {
    ReadAnswer {
        rows: vec![PyRow(value)],
        as_of,
        more: None,
        not_searched: Vec::new(),
    }
}
