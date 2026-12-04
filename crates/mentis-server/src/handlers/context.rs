//! `GET /api/context` (`mentis/web/__init__.py`, `path == "/api/context"`):
//! what a Participant would receive, recomposed on every ask through [`mentis_ops::compose`].

use mentis_ops::compose::{ContextPreview, ContextPreviewArgs, ContextPreviewRow};
use mentis_ops::pyjson::{Py, dict};
use mentis_ops::python::{self, PythonInt};

use super::query::Query;
use super::r41::{failed, read};
use super::{Ask, Context, Door, Reply, Route};
use crate::front::answers::json_object;

pub const ROUTE: Route = Route {
    name: "context",
    door: Door::Api,
    answer,
};

fn answer(context: &Context, ask: &Ask) -> Reply {
    if ask.path != "/api/context" {
        return Reply::NotOwned;
    }
    let Some(query) = Query::parse(&ask.query) else {
        return Reply::NotOwned;
    };
    let recent = match query.first("recent") {
        None => None,
        Some(raw) => match python::int(raw) {
            PythonInt::Value(n) => match i64::try_from(n) {
                Ok(v) => Some(v),
                Err(_) => return Reply::NotOwned,
            },
            PythonInt::NotInt => {
                let body = dict([
                    ("error", Py::str("recent is a number of contributions")),
                    ("recent", Py::str(raw)),
                ])
                .dumps();
                return Reply::Answer {
                    status: 200,
                    content_type: "application/json",
                    body: body.into_bytes(),
                };
            }
            PythonInt::Unsure => return Reply::NotOwned,
        },
    };
    let work = query
        .first("work")
        .map(python::strip)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let live = context.snapshots.for_read();
    let args = ContextPreviewArgs {
        conversation: query.first("conversation").map(str::to_owned),
        participant: query.first("participant").map(str::to_owned),
        persona: query.first("persona").map(str::to_owned),
        topic: query.first("topic").map(str::to_owned),
        behavioural: query
            .all("behavioural")
            .into_iter()
            .map(str::to_owned)
            .collect(),
        material: query
            .all("material")
            .into_iter()
            .map(str::to_owned)
            .collect(),
        request: query.first("request").unwrap_or("").to_owned(),
        work,
        recent,
        corpus_id: context.record.corpus_id().to_owned(),
        brain_root: context.brain.clone(),
        overlay: live.overlay.clone(),
    };
    match read(context, &ContextPreview, &args, None) {
        Ok(mut ans) => match ans.rows.pop() {
            Some(ContextPreviewRow::Answered(py)) => Reply::Answer {
                status: 200,
                content_type: "application/json",
                body: py.dumps().into_bytes(),
            },
            Some(ContextPreviewRow::ValueError(why)) => Reply::Answer {
                status: 500,
                content_type: "application/json",
                body: json_object(&[("error", &why), ("kind", "ValueError")]).into_bytes(),
            },
            Some(ContextPreviewRow::IndexError) => Reply::Answer {
                status: 500,
                content_type: "application/json",
                body: json_object(&[("error", "list index out of range"), ("kind", "IndexError")])
                    .into_bytes(),
            },
            None => Reply::NotOwned,
        },
        Err(error) => failed(error),
    }
}
