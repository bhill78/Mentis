//! 3D Brain reads: `GET /api/space` and `GET /api/space/said` (`mentis/operational/space.py`).

use mentis_ops::python::{self, PythonInt};
use mentis_ops::space::{CAP_AT_MOST, Space, SpaceArgs, SpaceSaid, SpaceSaidArgs};

use super::query::Query;
use super::r41::{failed, read};
use super::{Ask, Context, Door, Reply, Route};
use crate::front::answers::{json_object, python_repr};

const DEFAULT_CAP: usize = 6000;

pub const SPACE: Route = Route {
    name: "space",
    door: Door::Api,
    answer: space,
};

pub const SAID: Route = Route {
    name: "space-said",
    door: Door::Api,
    answer: said,
};

fn space(context: &Context, ask: &Ask) -> Reply {
    if ask.path != "/api/space" {
        return Reply::NotOwned;
    }
    let Some(query) = Query::parse(&ask.query) else {
        return Reply::NotOwned;
    };
    let material = query.first("material") == Some("1");
    let cap = match query.first("cap") {
        None => DEFAULT_CAP,
        Some(raw) => match python::int(raw) {
            PythonInt::Value(n) => n.clamp(0, CAP_AT_MOST as i128) as usize,
            PythonInt::NotInt => {
                let error = format!(
                    "invalid literal for int() with base 10: {}",
                    python_repr(raw)
                );
                return Reply::Answer {
                    status: 500,
                    content_type: "application/json",
                    body: json_object(&[("error", &error), ("kind", "ValueError")]).into_bytes(),
                };
            }
            PythonInt::Unsure => return Reply::NotOwned,
        },
    };
    let args = SpaceArgs { material, cap };
    match read(context, &Space, &args, None) {
        Ok(mut ans) => match ans.rows.pop() {
            Some(row) => Reply::Answer {
                status: 200,
                content_type: "application/json",
                body: row.0.dumps().into_bytes(),
            },
            None => Reply::NotOwned,
        },
        Err(error) => failed(error),
    }
}

fn said(context: &Context, ask: &Ask) -> Reply {
    if ask.path != "/api/space/said" {
        return Reply::NotOwned;
    }
    let Some(query) = Query::parse(&ask.query) else {
        return Reply::NotOwned;
    };
    let args = SpaceSaidArgs {
        entry: query.first("entry").map(str::to_owned),
    };
    match read(context, &SpaceSaid, &args, None) {
        Ok(mut ans) => match ans.rows.pop() {
            Some(row) => Reply::Answer {
                status: 200,
                content_type: "application/json",
                body: row.0.dumps().into_bytes(),
            },
            None => Reply::NotOwned,
        },
        Err(error) => failed(error),
    }
}
