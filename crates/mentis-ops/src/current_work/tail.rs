//! `Store.since` (`spine/store.py:1833`, `acts_in_full=True`): what was written after a cursor, as
//! the rows that say where. Each entry's id, kind and link ends; each act in full; each delivery's
//! Conversation and execution. Bodies are not read.
//!
//! One scope, so the three answer about one moment, and each statement seeks past its table's
//! position by the primary key: nothing before the cursor is walked.

use mentis_record::{Flow, Param, Position, ReadScope};

use crate::OpError;
use crate::acts::{Act, text};

/// Rows of any one table after the cursor beyond which the gap is not placed: the model is rebuilt
/// (`current_work.CAP`).
pub const CAP: u64 = 2000;

const ENTRIES: &str = "SELECT id, def_name, link_from, link_to, link_relation FROM entry \
     WHERE seq > ?1 ORDER BY seq";
const ACTS: &str = concat!(
    "SELECT seq, ",
    crate::act_columns!(),
    " FROM operational WHERE seq > ?1 ORDER BY seq"
);
const DELIVERED: &str = "SELECT conversation, execution FROM delivery WHERE seq > ?1 ORDER BY seq";

/// One entry written after the cursor: `(id, kind, link_from, link_to, link_relation)`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EntryHead {
    pub id: String,
    pub kind: Option<String>,
    pub from: Option<String>,
    pub to: Option<String>,
    pub relation: Option<String>,
}

/// What was written after a cursor, up to the scope's position.
#[derive(Clone, Debug, Default)]
pub struct Tail {
    pub entries: Vec<EntryHead>,
    /// Each with its `operational.seq`, in write order.
    pub acts: Vec<(i64, Act)>,
    /// `(conversation, execution)` per delivery.
    pub delivered: Vec<(Option<String>, Option<String>)>,
}

/// `cursor_text`.
pub fn cursor_text(at: Position) -> String {
    at.to_string()
}

/// `parse_cursor`: a cursor this module gave, or `None`.
pub fn parse_cursor(text: &str) -> Option<Position> {
    let mut parts = text.split('.');
    let mut field = || -> Option<u64> { parts.next()?.parse().ok() };
    let at = Position {
        entry: field()?,
        operational: field()?,
        delivery: field()?,
    };
    parts.next().is_none().then_some(at)
}

/// Every table at or past `at`'s position in it.
pub fn at_or_past(now: Position, at: Position) -> bool {
    now.entry >= at.entry && now.operational >= at.operational && now.delivery >= at.delivery
}

/// `Store.since(at, cap, acts_in_full=True)`, at `scope`'s position. `None` where more than `cap`
/// rows of a table came after `at`, or the record is not at or past it.
pub fn since(scope: &mut dyn ReadScope, at: Position, cap: u64) -> Result<Option<Tail>, OpError> {
    let now = scope.position();
    if !at_or_past(now, at) {
        return Ok(None);
    }
    if now.entry - at.entry > cap
        || now.operational - at.operational > cap
        || now.delivery - at.delivery > cap
    {
        return Ok(None);
    }
    let mut tail = Tail::default();
    if now.entry > at.entry {
        scope.query(ENTRIES, &[Param::Integer(at.entry as i64)], &mut |row| {
            tail.entries.push(EntryHead {
                id: text(row, 0)?.unwrap_or_default(),
                kind: text(row, 1)?,
                from: text(row, 2)?,
                to: text(row, 3)?,
                relation: text(row, 4)?,
            });
            Ok(Flow::Continue)
        })?;
    }
    if now.operational > at.operational {
        scope.query(ACTS, &[Param::Integer(at.operational as i64)], &mut |row| {
            let seq = row.value(0)?.integer().unwrap_or_default();
            tail.acts.push((seq, Act::read(row, 1)?));
            Ok(Flow::Continue)
        })?;
    }
    if now.delivery > at.delivery {
        scope.query(DELIVERED, &[Param::Integer(at.delivery as i64)], &mut |row| {
            tail.delivered.push((text(row, 0)?, text(row, 1)?));
            Ok(Flow::Continue)
        })?;
    }
    // A row past the scope's own position cannot be visible to it: the snapshot is fixed.
    Ok(Some(tail))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cursor_reads_back_as_it_was_written_and_nothing_else_does() {
        let at = Position {
            entry: 3,
            operational: 40,
            delivery: 0,
        };
        assert_eq!(cursor_text(at), "3.40.0");
        assert_eq!(parse_cursor("3.40.0"), Some(at));
        for bad in ["", "3.40", "3.40.0.1", "a.b.c", "-1.0.0", "3..0"] {
            assert_eq!(parse_cursor(bad), None, "{bad}");
        }
    }
}
