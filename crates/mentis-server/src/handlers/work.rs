//! `GET /api/work` (`web/__init__.py`, "THE WORK OVERVIEW") for the owner, from the kept current
//! work: `work_overview.overview(..., kept=view)` then `result_destinations.overview`
//! ([`crate::work_api`]).
//!
//! A model that is behind or failed is answered as it stands, saying so in `standing`, as Python
//! does -- except one brought up to before a permanent deletion, which still holds the erased
//! work: that one, like a model not built yet, is waited for, and past the lane's patience the
//! asker is told busy. A read a deletion's commit refuses is made again once it has committed
//! (Python answers it 500).
//!
//! Python's: another viewer (it projects for them afresh), an item Python words, a query value
//! this doesn't read exactly as Python does (Python refuses some of them with 400), a page citing
//! a record.

use std::time::Instant;

use mentis_ops::current_work::tail::cursor_text;
use mentis_ops::current_work::{Model, NotCurrent, WAIT};
use mentis_ops::{OpError, ReadClass};
use mentis_record::pyjson::{self, Py};
use mentis_record::{Flow, Param, Position};

use super::query::{Query, from_read_error};
use super::{Ask, Context, Door, Reply, Route};
use crate::artifacts::Rec;
use crate::conversation_erasure::CommitMark;
use crate::work_api::{Asked, overview, owner_binding, parse_since};

/// A permanent deletion written after an `operational.seq`.
const DELETED_SINCE: &str = "SELECT 1 FROM operational INDEXED BY idx_operational_act \
    WHERE act = 'conversation-deleted' AND seq > ?1 LIMIT 1";
/// This handler's own statements, for the plan check.
pub const STATEMENTS: [&str; 1] = [DELETED_SINCE];

/// One attempt at a work read.
enum Read {
    Answered(String),
    /// Where Python answers it.
    NotOwned,
    /// No model that may be answered from yet.
    NotYet,
    /// A model still warming past the patience declined it: it may not have evaluated what it
    /// declined yet (availability, not a request shape).
    Warming,
}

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
    around_commits(context, |patience| {
        read_work(&*context.record, &context.current_work, &context.brain, &ask.query, patience)
    })
}

/// `read`, made again where a permanent deletion's commit was in its way: until that has
/// committed the ledger gate refuses every scope. A gate with no commit behind it is the refusal
/// it is for every read.
fn around_commits(context: &Context, read: impl Fn(Instant) -> Read) -> Reply {
    let patience = Instant::now() + crate::pressure::patience();
    loop {
        let commits = CommitMark::take(&context.brain);
        let got = read(patience);
        if let Read::Answered(body) = got {
            return Reply::Answer {
                status: 200,
                content_type: "application/json",
                body: body.into_bytes(),
            };
        }
        if commits.overlapped() {
            let left = patience.saturating_duration_since(Instant::now());
            if left.is_zero() || !commits.over(left) {
                return Reply::Busy;
            }
            continue;
        }
        if let Err(error) = context.record.read_scope(ReadClass::Foreground) {
            return from_read_error(OpError::from(error));
        }
        return match got {
            Read::NotYet => Reply::Busy,
            // Warming is native pressure, not a compatibility or availability case. Forwarding
            // it makes Python repeat the same cold projection and can hold the request for tens
            // of seconds after the client has gone.
            Read::Warming => Reply::Busy,
            _ => Reply::NotOwned,
        };
    }
}

/// `GET /api/work?<query>`'s body, or `None` where there is none here.
pub fn work_json(
    record: &dyn mentis_record::RecordReader,
    current_work: &mentis_ops::current_work::CurrentWork,
    brain_root: &std::path::Path,
    query: &str,
) -> Option<String> {
    match read_work(record, current_work, brain_root, query, Instant::now()) {
        Read::Answered(body) => Some(body),
        Read::NotOwned | Read::NotYet | Read::Warming => None,
    }
}

/// The same read with a real request's bounded patience (a cold-start regression/measurement).
#[doc(hidden)]
pub fn work_json_wait(
    record: &dyn mentis_record::RecordReader,
    current_work: &mentis_ops::current_work::CurrentWork,
    brain_root: &std::path::Path,
    query: &str,
    wait: std::time::Duration,
) -> Option<String> {
    match read_work(record, current_work, brain_root, query, Instant::now() + wait) {
        Read::Answered(body) => Some(body),
        Read::NotOwned | Read::NotYet | Read::Warming => None,
    }
}

/// The overview of one moment of the model, with what its page's binding reads.
type Overviewed = (Py, std::sync::Arc<mentis_ops::current_work::relations::Relations>);

fn read_work(
    record: &dyn mentis_record::RecordReader,
    current_work: &mentis_ops::current_work::CurrentWork,
    brain_root: &std::path::Path,
    query: &str,
    patience: Instant,
) -> Read {
    match parsed(record, query) {
        Some((query, owner, since, limit)) => {
            let runtime_why_not = current_work.projector().and_then(|p| p.runtime_why_not());
            let asked = Asked {
                viewer: owner.as_deref(),
                conversation: query.first("conversation").filter(|c| !c.is_empty()),
                completed_since: since.0,
                active_since: since.1,
                limit,
                runtime_why_not,
                observes: current_work.observes(),
            };
            from_model(record, current_work, brain_root, &asked, patience)
        }
        None => Read::NotOwned,
    }
}

type Parsed = (Query, Option<String>, (Option<f64>, Option<f64>), Option<i64>);

/// The query as asked by the owner, or `None` where Python reads it.
fn parsed(record: &dyn mentis_record::RecordReader, query: &str) -> Option<Parsed> {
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
    Some((query, viewer, (completed_since, active_since), limit))
}

/// The page from the model brought up to the record, or from the model as it stands.
fn from_model(
    record: &dyn mentis_record::RecordReader,
    current_work: &mentis_ops::current_work::CurrentWork,
    brain_root: &std::path::Path,
    asked: &Asked,
    patience: Instant,
) -> Read {
    let read = |model: &Model| overview(model, asked).map(|a| (a, model.relations.clone()));
    current_work.prioritize_conversation(asked.conversation);
    let mut saw_warming = current_work.is_warming();
    loop {
        saw_warming |= current_work.is_warming();
        let why = match current_work.current(record, WAIT, read) {
            Ok(Ok(got)) => return bound(record, brain_root, got, None),
            Ok(Err(_)) if current_work.is_warming() && Instant::now() < patience => {
                // `current` woke the keeper; wait for its completed bounded pass. Keep the request
                // out of the update lock and avoid repeatedly reading the record while it warms.
                current_work.wait_for_pass(
                    WAIT.min(patience.saturating_duration_since(Instant::now())),
                );
                continue;
            }
            // Still warming past the lane's patience: what it declines may be what it has not
            // evaluated yet, a transient state, never an unsupported shape (coordinator 12-05
            // 00:25). Report native pressure rather than asking Python to repeat the same cold
            // projection; the front returns a retryable "nothing was done" answer.
            Ok(Err(_)) if current_work.is_warming() => return Read::Warming,
            // The last bounded pass may finish between `current` and this classification. A
            // request that encountered the incomplete model is still pressure, even where the
            // now-complete model reveals a genuine compatibility case for a later request.
            Ok(Err(_)) if saw_warming => return Read::Warming,
            Ok(Err(_)) => return Read::NotOwned,
            Err(why) => why,
        };
        let held = current_work.with(|model| {
            model.map(|m| (m.cursor, read(m), m.trunks.clone(), m.trunks.ids()))
        });
        if let Some((cursor, got, trunks, ids)) = held {
            let failed = match why {
                NotCurrent::Failed(failed) => Some(failed),
                NotCurrent::Behind { .. } | NotCurrent::NotReady | NotCurrent::Unchecked(_) => {
                    None
                }
            };
            match standing(record, cursor, trunks, &ids, asked.conversation, failed) {
                Ok(Some(standing)) => {
                    return match got {
                        Ok(got) => bound(record, brain_root, got, standing),
                        Err(_) => Read::NotOwned,
                    };
                }
                // it predates a permanent deletion: only the rebuilt model answers
                Ok(None) => {}
                Err(_) => return Read::NotOwned,
            }
        }
        // nothing to wait for where the record itself can't be read
        if record.read_scope(ReadClass::Foreground).is_err() {
            return Read::NotOwned;
        }
        if Instant::now() >= patience {
            return Read::NotYet;
        }
    }
}

/// `CurrentWork.standing` of a model at `cursor`: `Some(None)` where it is current, `None` where
/// a permanent deletion was written after it, so that what it holds may not be said.
fn standing(
    record: &dyn mentis_record::RecordReader,
    cursor: Position,
    trunks: mentis_ops::current_work::trunks::Trunks,
    held: &[String],
    conversation: Option<&str>,
    failed: Option<String>,
) -> Result<Option<Option<Py>>, OpError> {
    let mut scope = record.read_scope(ReadClass::Foreground)?;
    let mut deleted = false;
    scope.query(DELETED_SINCE, &[Param::Integer(cursor.operational as i64)], &mut |_| {
        deleted = true;
        Ok(Flow::Stop)
    })?;
    if deleted {
        return Ok(None);
    }
    let now = scope.position();
    let behind = now.entry > cursor.entry
        || now.operational > cursor.operational
        || now.delivery > cursor.delivery;
    if !behind && failed.is_none() {
        return Ok(Some(None));
    }
    let mut out = pyjson::dict([
        ("as_of", Py::Str(cursor_text(cursor))),
        ("record_at", Py::Str(cursor_text(now))),
        ("behind", Py::Bool(behind)),
        ("failed", Py::opt_str(failed.as_deref())),
    ]);
    if let Some(since) =
        crate::brief_op::new_requests(
            scope.as_mut(),
            cursor,
            trunks,
            held,
            conversation,
            crate::brief_op::Listed::Operations,
        )?
    {
        let rows = since
            .iter()
            .map(|act| {
                pyjson::dict([
                    ("expectation", Py::str(&act.id)),
                    ("turn", Py::opt_str(act.turn.as_deref())),
                    ("conversation", Py::opt_str(act.conversation.as_deref())),
                ])
            })
            .collect();
        out.set("recorded_since", Py::List(rows));
    }
    Ok(Some(Some(out)))
}

/// `result_destinations.overview` of the page, and `standing` where it is said.
fn bound(
    record: &dyn mentis_record::RecordReader,
    brain_root: &std::path::Path,
    (answer, relations): Overviewed,
    standing: Option<Py>,
) -> Read {
    let found = |id: &str| relations.found(id);
    let out = (|| {
        let brain = crate::front::brain::key(brain_root, record).ok()?;
        // the files the page cites, described as they are now (Python reads them after its
        // overview)
        let mut scope = record.read_scope(ReadClass::Foreground).ok()?;
        let mut rec = Rec::reading(scope.as_mut(), brain_root);
        owner_binding(&mut rec, &answer, brain.as_deref(), &found).ok()
    })();
    match out {
        Some(mut out) => {
            if let Some(standing) = standing {
                out.set("standing", standing);
            }
            Read::Answered(out.dumps())
        }
        None => Read::NotOwned,
    }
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
    around_commits(context, |_| {
        match detail_json(&*context.record, &context.current_work, &context.brain, raw, &ask.query)
        {
            Some(body) => Read::Answered(body),
            None => Read::NotOwned,
        }
    })
}

/// How long a drawer waits for the kept model to catch up before it reads the record itself.
pub const DETAIL_WAIT: std::time::Duration = std::time::Duration::from_millis(300);

/// `id` as a trunk of the record now, with the record's pick-ups and carried completions: what a
/// fresh build of the kept model would hold of it, each read whole in a scope of its own, waited
/// out under pressure within the request's patience. `None`: the record could not be read.
fn live_trunk(
    record: &dyn mentis_record::RecordReader,
    id: &str,
) -> Option<(
    Option<std::sync::Arc<mentis_ops::acts::Act>>,
    std::sync::Arc<mentis_ops::current_work::relations::Relations>,
)> {
    use mentis_ops::current_work::relations::Relations;
    use mentis_ops::current_work::trunks::Trunks;
    let trunk = crate::pressure::patiently(crate::pressure::patience(), || {
        let mut scope = record.read_scope(ReadClass::Foreground)?;
        Ok(Trunks::build(scope.as_mut())?.get(id).cloned())
    })
    .ok()?;
    let relations = crate::pressure::patiently(crate::pressure::patience(), || {
        let mut scope = record.read_scope(ReadClass::Foreground)?;
        Relations::build(scope.as_mut())
    })
    .ok()?;
    Some((trunk, std::sync::Arc::new(relations)))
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
    let kept = current_work.current(record, DETAIL_WAIT, |model| {
        (
            model.trunks.get(id).cloned(),
            model.relations.clone(),
            model.items.get(id).is_some_and(|p| p.moves),
        )
    });
    let (trunk, relations) = match kept {
        Ok((trunk, relations, moves)) => {
            // a run no end names, in a model that observes no runs, is worded by what Python
            // observes
            if moves && !current_work.observes() {
                return None;
            }
            (trunk?, relations)
        }
        // THE MODEL BEHIND THE RECORD (perf-reads, 2026-12-07): one item's drawer is read from the
        // record as it stands now -- whether it is a trunk, and the pick-ups and carried
        // completions, as a fresh build of the model would hold them -- as Python's
        // `work_overview.detail` reads it, rather than waiting the model's whole catch-up and
        // then handing it to Python (TEST: 139 such drawers forwarded at 3.3 s each while agents
        // ran). Only where the model observes runs: what moves with no write is worded by it.
        Err(_) if current_work.observes() => {
            let (trunk, relations) = live_trunk(record, id)?;
            (trunk?, relations)
        }
        Err(_) => return None,
    };
    let projector = current_work.projector()?;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64());
    let mut item = {
        let mut scope = record.read_scope(ReadClass::Foreground).ok()?;
        projector.detail(scope.as_mut(), &trunk, now, &relations).ok()?
    };
    // what the work took over its whole lineage (`work_overview.detail`'s `lineage`)
    let lineage = {
        let mut scope = record.read_scope(ReadClass::Foreground).ok()?;
        mentis_ops::lineage::lineage(scope.as_mut(), id)
            .ok()?
            .unwrap_or(mentis_record::pyjson::Py::None)
    };
    item.set("lineage", lineage);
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
