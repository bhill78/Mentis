//! `GET /api/owed?participant=&limit=` (`web/__init__.py`, "WHAT THIS PARTICIPANT OWES"): from the
//! kept model (`mentis_ops::current_work`), as Python answers it from its own
//! (`read_model.owed(Scope(participant=who))`, worded by `work.owed_by`).
//!
//! Answered here only when the kept model is current: caught up with the record as it stood when
//! asked, within [`mentis_ops::current_work::WAIT`], and its last pass succeeded. Python then says
//! nothing of `standing` either. A model that is behind, failed or not yet built, a `limit` that is
//! not plain digits, and an obligation this does not word are Python's. A missing participant is
//! the route's own 200 refusal and is answered here byte for byte.

use mentis_ops::current_work::{WAIT, owed::owed_by};
use mentis_ops::{OpError, ReadClass};

use super::query::Query;
use super::r41::failed;
use super::{Ask, Context, Door, Reply, Route};

pub const ROUTE: Route = Route {
    name: "owed",
    door: Door::Api,
    answer,
};

/// `int(one("limit", 10))`, where it is plain ASCII digits with an optional `-`: everything else
/// `int` takes or refuses is Python's.
fn limit_of(raw: Option<&str>) -> Option<i64> {
    let Some(raw) = raw else {
        return Some(10);
    };
    let digits = raw.strip_prefix('-').unwrap_or(raw);
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    raw.parse().ok()
}

fn answer(context: &Context, ask: &Ask) -> Reply {
    let Some(query) = Query::parse(&ask.query) else {
        return Reply::NotOwned;
    };
    let Some(who) = query.first("participant").filter(|who| !who.is_empty()) else {
        return Reply::Answer {
            status: 200,
            content_type: "application/json",
            body: mentis_record::pyjson::dict([
                ("error", mentis_record::pyjson::Py::str("whose obligations? name a participant")),
                ("owed", mentis_record::pyjson::Py::None),
                ("total", mentis_record::pyjson::Py::None),
                ("omitted", mentis_record::pyjson::Py::None),
            ]).dumps().into_bytes(),
        };
    };
    let Some(limit) = limit_of(query.first("limit")) else {
        return Reply::NotOwned;
    };
    let record = &*context.record;
    let rows = match context.current_work.current(record, WAIT, |model| {
        model.obligations.owed(Some(who), None)
    }) {
        Ok(Ok(rows)) => rows,
        // behind, failed, not built, or holding an obligation Python words
        Ok(Err(_)) | Err(_) => return Reply::NotOwned,
    };
    let worded = record
        .read_scope(ReadClass::Foreground)
        .map_err(OpError::from)
        .and_then(|mut scope| owed_by(scope.as_mut(), who, &rows, limit));
    match worded {
        Ok(body) => Reply::Answer {
            status: 200,
            content_type: "application/json",
            body: body.dumps().into_bytes(),
        },
        Err(error) => failed(error),
    }
}

#[cfg(test)]
mod tests {
    use super::limit_of;

    #[test]
    fn a_limit_is_answered_here_only_as_plain_digits() {
        assert_eq!(limit_of(None), Some(10));
        assert_eq!(limit_of(Some("3")), Some(3));
        assert_eq!(limit_of(Some("-2")), Some(-2));
        assert_eq!(limit_of(Some("007")), Some(7));
        for python in ["", "-", "+3", " 3", "3 ", "1_0", "3.0", "x", "\u{0663}"] {
            assert_eq!(limit_of(Some(python)), None, "{python:?}");
        }
    }
}
