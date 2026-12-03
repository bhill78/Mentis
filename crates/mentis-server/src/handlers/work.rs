//! `GET /api/work` (`web/__init__.py`, "THE WORK OVERVIEW") for the owner, from the kept current
//! work: `work_overview.overview(..., kept=view)` then `result_destinations.overview`
//! ([`crate::work_api`]).
//!
//! Python's: another viewer (it projects for them afresh), a model that is behind, failed or not
//! built (Python then adds `standing`), an item Python words, a query value this doesn't read
//! exactly as Python does (Python refuses some of them with 400), a page citing a record.

use mentis_ops::current_work::WAIT;
use mentis_ops::ReadClass;

use super::query::Query;
use super::{Ask, Context, Door, Reply, Route};
use crate::artifacts::Rec;
use crate::work_api::{Asked, overview, owner_binding, parse_since};

pub const ROUTE: Route = Route {
    name: "work",
    door: Door::Api,
    answer,
};

/// `None` for absent or empty; `Some(Err)` for what this doesn't read as Python does.
fn since_of(raw: Option<&str>) -> Option<Result<f64, ()>> {
    raw.filter(|r| !r.is_empty()).map(parse_since)
}

/// `int(limit)` where it is plain digits; a negative one Python refuses (400).
fn limit_of(raw: Option<&str>) -> Result<Option<i64>, ()> {
    let Some(raw) = raw.filter(|r| !r.is_empty()) else {
        return Ok(None);
    };
    if !raw.bytes().all(|b| b.is_ascii_digit()) {
        return Err(());
    }
    raw.parse().map(Some).map_err(|_| ())
}

fn answer(context: &Context, ask: &Ask) -> Reply {
    if ask.path != "/api/work" {
        return Reply::NotOwned;
    }
    match work_json(&*context.record, &context.current_work, &context.brain, &ask.query) {
        Some(body) => Reply::Answer {
            status: 200,
            content_type: "application/json",
            body: body.into_bytes(),
        },
        None => Reply::NotOwned,
    }
}

/// `GET /api/work?<query>`'s body, or `None` where Python answers it.
pub fn work_json(
    record: &dyn mentis_record::RecordReader,
    current_work: &mentis_ops::current_work::CurrentWork,
    brain_root: &std::path::Path,
    query: &str,
) -> Option<String> {
    let query = Query::parse(query)?;
    let owner = {
        let mut scope = record.read_scope(ReadClass::Foreground).ok()?;
        mentis_ops::window::classify::owner_of(scope.as_mut()).ok()?
    };
    let viewer = query
        .first("viewer")
        .filter(|v| !v.is_empty())
        .map(str::to_owned)
        .or(owner.clone());
    if viewer != owner {
        return None;
    }
    let completed_since = match since_of(query.first("completed_since")) {
        None => None,
        Some(at) => Some(at.ok()?),
    };
    let active_since = match since_of(query.first("active_since")) {
        None => None,
        Some(at) => Some(at.ok()?),
    };
    let limit = limit_of(query.first("limit")).ok()?;
    let runtime_why_not = current_work.projector().and_then(|p| p.runtime_why_not());
    let asked = Asked {
        viewer: viewer.as_deref(),
        conversation: query.first("conversation").filter(|c| !c.is_empty()),
        completed_since,
        active_since,
        limit,
        runtime_why_not,
        observes: current_work.observes(),
    };
    let (answer, relations) = current_work
        .current(record, WAIT, |model| {
            overview(model, &asked).map(|a| (a, model.relations.clone()))
        })
        .ok()?
        .ok()?;
    let found = |id: &str| relations.found(id);
    let brain = crate::front::brain::key(brain_root, record).ok()?;
    // the files the page cites, described as they are now (Python reads them after its overview)
    let mut scope = record.read_scope(ReadClass::Foreground).ok()?;
    let mut rec = Rec::reading(scope.as_mut(), brain_root);
    owner_binding(&mut rec, &answer, brain.as_deref(), &found)
        .ok()
        .map(|out| out.dumps())
}

/// `GET /api/work/<id>`: the owner's drawer.
pub const DETAIL: Route = Route {
    name: "work-detail",
    door: Door::Api,
    answer: answer_detail,
};

/// `GET /fluid/api/work?ids=`: each requested expectation as it now reads.
pub const FLUID_WORK: Route = Route {
    name: "fluid-work",
    door: Door::FluidGet,
    answer: fluid_work,
};

fn answer_detail(context: &Context, ask: &Ask) -> Reply {
    let Some(raw) = ask.path.strip_prefix("/api/work/") else {
        return Reply::NotOwned;
    };
    // an id is one plain segment; Python unquotes anything else
    if raw.is_empty() || raw.contains(['/', '%']) {
        return Reply::NotOwned;
    }
    match detail_json(&*context.record, &context.current_work, &context.brain, raw, &ask.query) {
        Some(body) => Reply::Answer {
            status: 200,
            content_type: "application/json",
            body: body.into_bytes(),
        },
        None => Reply::NotOwned,
    }
}

/// `GET /api/work/<id>?<query>`'s body, or `None` where Python answers it (another viewer, a
/// result cursor, work that is not a trunk, a model that is not current, a shape not worded here).
pub fn detail_json(
    record: &dyn mentis_record::RecordReader,
    current_work: &mentis_ops::current_work::CurrentWork,
    brain_root: &std::path::Path,
    id: &str,
    query: &str,
) -> Option<String> {
    let query = Query::parse(query)?;
    if ["results_before", "result_group", "items_after"]
        .iter()
        .any(|k| query.first(k).is_some())
    {
        return None;
    }
    let owner = {
        let mut scope = record.read_scope(ReadClass::Foreground).ok()?;
        mentis_ops::window::classify::owner_of(scope.as_mut()).ok()?
    };
    let viewer = query
        .first("viewer")
        .filter(|v| !v.is_empty())
        .map(str::to_owned)
        .or(owner.clone());
    if viewer != owner {
        return None;
    }
    let (trunk, relations, moves) = current_work
        .current(record, WAIT, |model| {
            (
                model.trunks.get(id).cloned(),
                model.relations.clone(),
                model.items.get(id).is_some_and(|p| p.moves),
            )
        })
        .ok()?;
    let trunk = trunk?;
    // a run no end names, in a model that observes no runs, is worded by what Python observes
    if moves && !current_work.observes() {
        return None;
    }
    let projector = current_work.projector()?;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64());
    let item = {
        let mut scope = record.read_scope(ReadClass::Foreground).ok()?;
        projector.detail(scope.as_mut(), &trunk, now, &relations).ok()?
    };
    let brain = crate::front::brain::key(brain_root, record).ok()?;
    let mut scope = record.read_scope(ReadClass::Foreground).ok()?;
    let mut rec = Rec::reading(scope.as_mut(), brain_root);
    let found = |id: &str| relations.found(id);
    crate::work_api::detail_binding(&mut rec, &item, brain.as_deref(), &found)
        .ok()
        .map(|out| out.dumps())
}

fn fluid_work(context: &Context, ask: &Ask) -> Reply {
    if ask.path != "/fluid/api/work" {
        return Reply::NotOwned;
    }
    let Some(q) = Query::parse(&ask.query) else {
        return Reply::NotOwned;
    };
    let ids = match super::window::ids_named(q.first("ids"), "ids") {
        Ok(v) => v,
        Err(reply) => return reply,
    };
    // each item is worded by what is observed running, so only a front that holds that answers
    if super::working::held(context).is_none() {
        return super::working::unheld(context);
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64());
    let mut scope = match context.record.read_scope(ReadClass::Foreground) {
        Ok(scope) => scope,
        Err(mentis_record::RecordError::ScopeExpired) => return Reply::Busy,
        Err(_) => return Reply::Unavailable,
    };
    match crate::work_api::fluid_work_by_ids(
        scope.as_mut(),
        context.snapshots.runs(),
        &context.brain,
        &ids,
        now,
    ) {
        Ok(body) => Reply::Answer {
            status: 200,
            content_type: "application/json",
            body: body.dumps().into_bytes(),
        },
        Err(crate::artifacts::Stop::Forward(why)) => {
            eprintln!("fluid-work native projection declined: {why}");
            Reply::NotOwned
        }
        Err(crate::artifacts::Stop::Write(_)) => Reply::Unavailable,
    }
}

#[cfg(test)]
mod tests {
    use super::limit_of;

    #[test]
    fn a_limit_is_answered_here_only_as_plain_digits() {
        assert_eq!(limit_of(None), Ok(None));
        assert_eq!(limit_of(Some("")), Ok(None));
        assert_eq!(limit_of(Some("3")), Ok(Some(3)));
        for python in ["-1", "+3", " 3", "1_0", "3.0", "x"] {
            assert_eq!(limit_of(Some(python)), Err(()), "{python:?}");
        }
    }
}
