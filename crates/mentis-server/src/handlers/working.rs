//! `GET /api/working` (`mentis.operational.runs.working`).
//!
//! `?count=1` is the closed activity surface's whole read, and it is durable: the record's open
//! runs, counted from the working view ([`mentis_ops::working::WorkingCount`]). The full form's rows
//! carry what the record says of each run's request (`asked_with`, `_delegated`,
//! `delegated_from`), which has not moved yet, so it is Python's: this answers nothing of it.

use mentis_ops::working::WorkingCount;

use super::query::Query;
use super::r41::run;
use super::{Ask, Context, Door, Reply, Route};

pub const ROUTE: Route = Route {
    name: "working",
    door: Door::Api,
    answer: working,
};

fn working(context: &Context, ask: &Ask) -> Reply {
    let Some(q) = Query::parse(&ask.query) else {
        return Reply::NotOwned;
    };
    if q.first("count") != Some("1") {
        return Reply::NotOwned;
    }
    run(context, &WorkingCount, context.runs.clone(), None, false)
}
