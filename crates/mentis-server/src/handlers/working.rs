//! `GET /api/working` (`mentis.operational.runs.working`).
//!
//! `?count=1` is the closed activity surface's whole read, and it is durable: the record's open
//! runs, counted from the working view ([`mentis_ops::working::WorkingCount`]).
//!
//! The full form ([`mentis_ops::working::Working`]) is answered here only by a front that holds
//! MARS (`--mars`), from the working view, what the front holds of each run and the host's zone,
//! and only while the dispatcher has said it is not draining: `draining` and `dispatches_held` are
//! the dispatcher's until the drain is the front's own (M4), so a drain, or a dispatcher that has
//! not said, is Python's to word. What the op forwards itself is said there.
//!
//! `GET /api/activity` ([`mentis_ops::activity::Activity`]) carries those rows, and is answered by
//! the same rule.

use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use mentis_ops::activity::{Activity, ActivityArgs};
use mentis_ops::pyjson::{Py, loads};
use mentis_ops::python::{self, PythonInt};
use mentis_ops::working::{
    FluidRuns, FluidRunsArgs, HomeActivity, HomeActivityArgs, RecordedEnd, Working, WorkingArgs,
    WorkingCount,
};

use super::query::Query;
use super::r41::{read, reply_live, run};
use super::{Ask, Context, Door, Reply, Route};
use crate::zone::HostZone;

pub const ROUTE: Route = Route {
    name: "working",
    door: Door::Api,
    answer: working,
};

pub const ACTIVITY: Route = Route {
    name: "activity",
    door: Door::Api,
    answer: activity,
};

pub const RUN_FEED: Route = Route {
    name: "run-feed",
    door: Door::Api,
    answer: run_feed,
};

pub const FLUID_RUNS: Route = Route {
    name: "fluid-runs",
    door: Door::FluidGet,
    answer: fluid_runs,
};

pub const HOME_ACTIVITY: Route = Route {
    name: "home-activity",
    door: Door::FluidGet,
    answer: home_activity,
};

/// What the full form is answered from, where this front may answer it; `None` is Python's.
pub(crate) fn held(context: &Context) -> Option<WorkingArgs> {
    let runs = context.snapshots.runs();
    let native = runs.native_drain_state();
    let (draining, held) = native.clone().or_else(|| runs.drain())?;
    if native.is_none() && !draining.is_null() {
        return None;
    }
    let draining = loads(draining.text())?;
    let (active, observed) = runs.observed();
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |since| since.as_secs_f64());
    let args = WorkingArgs {
        runs: context.runs.clone(),
        observed,
        active,
        now,
        zone: Arc::new(HostZone),
        draining,
        dispatches_held: held,
    };
    Some(args)
}

/// Why [`held`] gave nothing: no dispatcher has said yet (availability: the live half isn't here),
/// or a drain is in progress, which Python words (compatibility, until M4 makes the drain the
/// front's).
pub(super) fn unheld(context: &Context) -> Reply {
    if context.snapshots.runs().drain().is_none() {
        Reply::Unavailable
    } else {
        Reply::NotOwned
    }
}

fn working(context: &Context, ask: &Ask) -> Reply {
    let Some(q) = Query::parse(&ask.query) else {
        return Reply::NotOwned;
    };
    if q.first("count") == Some("1") {
        return run(context, &WorkingCount, context.runs.clone(), None, false);
    }
    match held(context) {
        Some(args) => run(context, &Working, args, None, false),
        None => unheld(context),
    }
}

/// `GET /api/activity`, by the same rule as the full `/api/working`, whose rows it carries.
fn activity(context: &Context, ask: &Ask) -> Reply {
    if Query::parse(&ask.query).is_none() {
        return Reply::NotOwned;
    }
    match held(context) {
        Some(working) => run(context, &Activity, ActivityArgs { working }, None, false),
        None => unheld(context),
    }
}

/// Percent-decode a single path segment (`urllib.parse.unquote`), without `+` -> space.
fn unquote_segment(raw: &str) -> Option<String> {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        if bytes[at] == b'%'
            && at + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (
                char::from(bytes[at + 1]).to_digit(16),
                char::from(bytes[at + 2]).to_digit(16),
            )
        {
            out.push((hi * 16 + lo) as u8);
            at += 3;
        } else {
            out.push(bytes[at]);
            at += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// `GET /api/runs/<run>/feed?after=<seq>`: what this process holds of the run's live feed since
/// `after`, plus its durable `recorded` end (`mentis.operational.runs.recorded_end`) whenever the
/// record holds one, whether the run is still in memory or evicted.
fn run_feed(context: &Context, ask: &Ask) -> Reply {
    let Some(raw_run) = ask
        .path
        .strip_prefix("/api/runs/")
        .and_then(|rest| rest.strip_suffix("/feed"))
    else {
        return Reply::NotOwned;
    };
    if raw_run.is_empty() || raw_run.contains('/') {
        return Reply::NotOwned;
    }
    let Some(run) = unquote_segment(raw_run) else {
        return Reply::NotOwned;
    };
    let Some(q) = Query::parse(&ask.query) else {
        return Reply::NotOwned;
    };
    // a front that holds no run state cannot say a run is not held: the rule of `/api/working`
    if held(context).is_none() {
        return unheld(context);
    }
    let after = match q.first("after") {
        None => 0i128,
        Some(raw) => match python::int(raw) {
            PythonInt::Value(n) => n.max(0),
            PythonInt::NotInt => 0,
            PythonInt::Unsure => return Reply::NotOwned,
        },
    };
    let recorded = match super::r41::read(context, &RecordedEnd, &run, None) {
        Ok(mut read) => read.rows.pop().map(|row| row.0),
        Err(error) => return super::r41::failed(error),
    };
    let out = match context.snapshots.runs().feed(&run, after) {
        Some(mut held) => {
            if let Some(rec) = recorded {
                held.set("recorded", rec);
            }
            held
        }
        None => {
            let mut fields = vec![
                ("run".into(), Py::str(&run)),
                ("held_here".into(), Py::Bool(false)),
                ("events".into(), Py::List(Vec::new())),
                ("next".into(), Py::int(after)),
            ];
            if let Some(rec) = recorded {
                fields.push(("recorded".into(), rec));
            }
            fields.push((
                "note".into(),
                Py::str(
                    "this server does not hold that run: a run's live feed is kept only by the \
                     process running it",
                ),
            ));
            Py::Dict(fields)
        }
    };
    Reply::Answer {
        status: 200,
        content_type: "application/json",
        body: out.dumps().into_bytes(),
    }
}

/// `GET /fluid/api/runs?ids=`: each requested run as it now reads, in the order asked.
fn fluid_runs(context: &Context, ask: &Ask) -> Reply {
    if ask.path != "/fluid/api/runs" {
        return Reply::NotOwned;
    }
    let Some(q) = Query::parse(&ask.query) else {
        return Reply::NotOwned;
    };
    let ids = match super::window::ids_named(q.first("ids"), "ids") {
        Ok(v) => v,
        Err(reply) => return reply,
    };
    // before anything has said what is running, an empty observation is not "nothing runs":
    // the rule of `/api/working`
    let Some(working) = held(context) else {
        return unheld(context);
    };
    let args = FluidRunsArgs {
        ids,
        observed: working.observed,
        now: working.now,
        zone: working.zone,
    };
    let done = read(context, &FluidRuns, &args, None);
    if let Err(error) = &done {
        eprintln!("fluid-runs native projection declined: {error:?}");
    }
    reply_live(done, false, None)
}

/// `GET /fluid/api/home/activity`: the collection Quiet's Activity > Recent reads.
fn home_activity(context: &Context, ask: &Ask) -> Reply {
    if ask.path != "/fluid/api/home/activity" {
        return Reply::NotOwned;
    }
    let Some(q) = Query::parse(&ask.query) else {
        return Reply::NotOwned;
    };
    let limit = match super::query::limit(q.first("limit"), 30, 200) {
        Ok(limit) => limit,
        Err(reply) => return reply,
    };
    run(
        context,
        &HomeActivity,
        HomeActivityArgs {
            runs: context.runs.clone(),
        },
        Some(limit),
        true,
    )
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use mentis_record::{
        Flow, Param, Position, ReadClass, ReadScope, RecordError, RecordReader, Row,
    };

    use super::*;
    use crate::front::snapshot::Snapshots;
    use crate::mars::runs::Runs;
    use mentis_ops::window::Window;

    /// A record with nothing in it, at position 0: the working view reads nothing of it.
    struct Empty;

    struct Nothing(u32);

    impl ReadScope for Nothing {
        fn position(&self) -> Position {
            Position {
                entry: 0,
                operational: 0,
                delivery: 0,
            }
        }

        fn query(
            &mut self,
            _sql: &'static str,
            _params: &[Param<'_>],
            _each: &mut dyn FnMut(&dyn Row) -> Result<Flow, RecordError>,
        ) -> Result<(), RecordError> {
            self.0 += 1;
            Ok(())
        }

        fn statements(&self) -> u32 {
            self.0
        }
    }

    impl RecordReader for Empty {
        fn read_scope(&self, _class: ReadClass) -> Result<Box<dyn ReadScope>, RecordError> {
            Ok(Box::new(Nothing(0)))
        }

        fn corpus_id(&self) -> &str {
            ""
        }
    }

    fn asking(runs: Arc<Runs>, query: &str) -> Reply {
        with_context(runs, |context| {
            working(
                context,
                &Ask {
                    gone: Arc::default(),
                    method: "GET".into(),
                    path: "/api/working".into(),
                    query: query.into(),
                    headers: Vec::new(),
                },
            )
        })
    }

    fn with_context(runs: Arc<Runs>, ask: impl FnOnce(&Context) -> Reply) -> Reply {
        let root = std::env::temp_dir();
        let record: Arc<dyn RecordReader> = Arc::new(Empty);
        let snapshots = Snapshots::held(runs, record.clone());
        let context = Context {
            dist: root.join("no-dist"),
            brain: root.join("brain"),
            record,
            brain_key: Ok(None),
            snapshots: Arc::new(snapshots),
            window: Arc::new(Window::new(&root, &root.join("no-dist"))),
            runs: Arc::new(mentis_ops::working_views::Registry::new(1)),
            needs_you: Arc::new(mentis_ops::working_views::Registry::new(1)),
        current_work: mentis_ops::current_work::CurrentWork::new(),
        };
        ask(&context)
    }

    fn activity_of(runs: Arc<Runs>) -> Reply {
        with_context(runs, |context| {
            activity(
                context,
                &Ask {
                    gone: Arc::default(),
                    method: "GET".into(),
                    path: "/api/activity".into(),
                    query: String::new(),
                    headers: Vec::new(),
                },
            )
        })
    }

    #[test]
    fn the_full_form_is_answered_only_once_the_dispatcher_has_said_it_is_not_draining() {
        let runs = Arc::new(Runs::new());
        assert_eq!(
            asking(runs.clone(), ""),
            Reply::Unavailable,
            "no dispatcher has said"
        );
        runs.dispatch(
            1,
            r#"{"draining": {"phase": "draining", "since": 1.5}, "dispatches_held": 0}"#,
        )
        .unwrap();
        assert_eq!(asking(runs.clone(), ""), Reply::NotOwned, "draining");
        runs.dispatch(1, r#"{"draining": null, "dispatches_held": 2}"#)
            .unwrap();
        let Reply::Answer { status, body, .. } = asking(runs.clone(), "") else {
            panic!("not draining, nothing open: answered here");
        };
        assert_eq!(status, 200);
        let body = String::from_utf8(body).unwrap();
        assert!(
            body.starts_with(r#"{"open": [], "ended": [], "why_not": null, "observed_at": "#)
                && body.ends_with(r#", "draining": null, "dispatches_held": 2}"#),
            "{body}"
        );
        assert!(
            matches!(asking(runs, "count=1"), Reply::Answer { .. }),
            "the count is answered as before"
        );
    }

    #[test]
    fn activity_is_answered_by_the_same_rule() {
        let runs = Arc::new(Runs::new());
        assert_eq!(
            activity_of(runs.clone()),
            Reply::Unavailable,
            "no dispatcher has said"
        );
        runs.dispatch(
            1,
            r#"{"draining": {"phase": "draining"}, "dispatches_held": 0}"#,
        )
        .unwrap();
        assert_eq!(activity_of(runs.clone()), Reply::NotOwned, "draining");
        runs.dispatch(1, r#"{"draining": null, "dispatches_held": 0}"#)
            .unwrap();
        let Reply::Answer { body, .. } = activity_of(runs) else {
            panic!("answered here");
        };
        assert!(
            String::from_utf8(body)
                .unwrap()
                .starts_with(r#"{"activity": [], "note": "live executions"#)
        );
    }
}
