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
use mentis_ops::overlay::ActiveExecution;
use mentis_ops::pyjson::{Py, loads};
use mentis_ops::working::{Working, WorkingArgs, WorkingCount};

use super::query::Query;
use super::r41::run;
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

/// What the full form is answered from, where this front may answer it; `None` is Python's.
fn held(context: &Context) -> Option<(WorkingArgs, Arc<Vec<ActiveExecution>>)> {
    let runs = context.snapshots.runs()?;
    let (draining, held) = runs.drain()?;
    if !draining.is_null() {
        return None;
    }
    let draining = loads(draining.text()).filter(|said| matches!(said, Py::None))?;
    let (active, observed) = runs.observed();
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |since| since.as_secs_f64());
    let args = WorkingArgs {
        runs: context.runs.clone(),
        observed,
        now,
        zone: Arc::new(HostZone),
        draining,
        dispatches_held: held,
    };
    Some((args, active))
}

fn working(context: &Context, ask: &Ask) -> Reply {
    let Some(q) = Query::parse(&ask.query) else {
        return Reply::NotOwned;
    };
    if q.first("count") == Some("1") {
        return run(context, &WorkingCount, context.runs.clone(), None, false);
    }
    match held(context) {
        Some((args, _)) => run(context, &Working, args, None, false),
        None => Reply::NotOwned,
    }
}

/// `GET /api/activity`, by the same rule as the full `/api/working`, whose rows it carries.
fn activity(context: &Context, ask: &Ask) -> Reply {
    if Query::parse(&ask.query).is_none() {
        return Reply::NotOwned;
    }
    match held(context) {
        Some((working, active)) => run(
            context,
            &Activity,
            ActivityArgs { working, active },
            None,
            false,
        ),
        None => Reply::NotOwned,
    }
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

    fn asking(runs: Option<Arc<Runs>>, query: &str) -> Reply {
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

    fn with_context(runs: Option<Arc<Runs>>, ask: impl FnOnce(&Context) -> Reply) -> Reply {
        let root = std::env::temp_dir();
        let record: Arc<dyn RecordReader> = Arc::new(Empty);
        let snapshots = match runs {
            Some(runs) => Snapshots::held(runs, record.clone()),
            None => Snapshots::new("127.0.0.1:9".parse().unwrap(), "s".into()),
        };
        let context = Context {
            dist: root.join("no-dist"),
            record,
            snapshots: Arc::new(snapshots),
            window: Arc::new(Window::new(&root, &root.join("no-dist"))),
            runs: Arc::new(mentis_ops::working_views::Registry::new(1)),
            needs_you: Arc::new(mentis_ops::working_views::Registry::new(1)),
        };
        ask(&context)
    }

    fn activity_of(runs: Option<Arc<Runs>>) -> Reply {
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
    fn the_full_form_is_answered_only_by_a_front_holding_mars_that_has_heard_it_is_not_draining() {
        assert_eq!(asking(None, ""), Reply::NotOwned, "no --mars");
        let runs = Arc::new(Runs::new());
        assert_eq!(
            asking(Some(runs.clone()), ""),
            Reply::NotOwned,
            "no dispatcher has said"
        );
        runs.dispatch(
            1,
            r#"{"draining": {"phase": "draining", "since": 1.5}, "dispatches_held": 0}"#,
        )
        .unwrap();
        assert_eq!(asking(Some(runs.clone()), ""), Reply::NotOwned, "draining");
        runs.dispatch(1, r#"{"draining": null, "dispatches_held": 2}"#)
            .unwrap();
        let Reply::Answer { status, body, .. } = asking(Some(runs.clone()), "") else {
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
            matches!(asking(Some(runs), "count=1"), Reply::Answer { .. }),
            "the count is answered as before"
        );
    }

    #[test]
    fn activity_is_answered_by_the_same_rule() {
        let runs = Arc::new(Runs::new());
        assert_eq!(activity_of(None), Reply::NotOwned, "no --mars");
        assert_eq!(
            activity_of(Some(runs.clone())),
            Reply::NotOwned,
            "no dispatcher has said"
        );
        runs.dispatch(
            1,
            r#"{"draining": {"phase": "draining"}, "dispatches_held": 0}"#,
        )
        .unwrap();
        assert_eq!(activity_of(Some(runs.clone())), Reply::NotOwned, "draining");
        runs.dispatch(1, r#"{"draining": null, "dispatches_held": 0}"#)
            .unwrap();
        let Reply::Answer { body, .. } = activity_of(Some(runs)) else {
            panic!("answered here");
        };
        assert!(
            String::from_utf8(body)
                .unwrap()
                .starts_with(r#"{"activity": [], "note": "live executions"#)
        );
    }
}
