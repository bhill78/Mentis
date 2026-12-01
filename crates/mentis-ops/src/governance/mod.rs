//! The owner's governance reads (`M5-REMAINING.md` section 6): what `mentis/web/__init__.py`'s
//! `/api/governance/*` and `/api/ladder/*` routes answer. Each read answers Python's `dict` whole,
//! and a shape it cannot say exactly is `NotOwned`.

pub mod authoring;
pub mod delivered;
mod facts;
pub mod history;
pub mod ladder;
pub(crate) mod records;

/// `ladder.adoption_status(corpus, eid)`: where this entry is on the ladder, read now.
pub fn adoption_status_of(
    scope: &mut dyn mentis_record::ReadScope,
    id: &str,
) -> Result<&'static str, crate::OpError> {
    let mut rec = records::Records::new(scope);
    facts::adoption_status(&mut rec, id)
}
pub mod suitability;
mod summaries;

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
