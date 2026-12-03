//! The owner's timer-mark HTTP route, on the fills family's one timer writer.

use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};

use mentis_ops::timers::Zone;
use mentis_ops::window::Window;
use mentis_record::pyjson::{self, Py, dict};
use mentis_record::write::{Txn, WriteError, Writer};
use serde_json::Value as Json;

use crate::artifacts::{InTxn, R, Rec, Stop};
use crate::fluid_commands;
use crate::leases::Answer;
use crate::turns::{World, owner};

#[derive(Clone, Debug, PartialEq)]
pub enum Decision {
    Answered(Answer),
    Forward(&'static str),
}

fn py(value: Option<&Json>) -> Py {
    value
        .and_then(|value| pyjson::loads(&value.to_string()))
        .unwrap_or(Py::None)
}

fn bad(error: impl Into<String>) -> Decision {
    Decision::Answered(Answer {
        status: 400,
        body: dict([
            ("error", Py::str(error.into())),
            ("kind", Py::str("_BadRequest")),
        ]),
    })
}

fn whole(body: &Json, key: &str, default: i64) -> Result<i64, Decision> {
    let Some(value) = body.get(key).filter(|value| !value.is_null()) else {
        return Ok(default);
    };
    if value.as_str().is_some_and(|value| value.is_empty()) {
        return Ok(default);
    }
    if let Some(value) = value.as_bool() {
        return Ok(i64::from(value));
    }
    if let Some(value) = value.as_i64() {
        return Ok(value);
    }
    if let Some(value) = value.as_f64().map(|value| value as i64) {
        return Ok(value);
    }
    if let Some(value) = value
        .as_str()
        .and_then(|value| value.trim().parse::<i64>().ok())
    {
        return Ok(value);
    }
    Err(bad(format!(
        "{key} is a whole number, not {}",
        py(Some(value)).dumps()
    )))
}

fn ids(body: &Json) -> Result<Vec<String>, Decision> {
    match body.get("replaces") {
        None | Some(Json::Null) => Ok(Vec::new()),
        Some(Json::String(value)) if value.is_empty() => Ok(Vec::new()),
        Some(Json::String(value)) => Ok(vec![value.clone()]),
        Some(Json::Array(values)) if values.iter().all(Json::is_string) => Ok(values
            .iter()
            .map(|value| value.as_str().unwrap().to_owned())
            .collect()),
        _ => Err(bad("replaces is a mark id or a list of them")),
    }
}

fn given(body: &Json, key: &str) -> Py {
    match body.get(key) {
        None | Some(Json::Null) => Py::None,
        Some(Json::String(value)) if value.is_empty() => Py::None,
        value => py(value),
    }
}

fn decide(
    rec: &mut Rec<'_, '_>,
    world: &mut World<'_>,
    post: &str,
    block: &str,
    body: &Json,
) -> R<(Decision, bool)> {
    if !body.is_object() {
        return Ok((bad("the body is a JSON object"), false));
    }
    let part = match whole(body, "part", 0) {
        Ok(part) => Py::int(part),
        Err(decision) => return Ok((decision, false)),
    };
    let utc_offset = match whole(body, "utc_offset", 0) {
        Ok(offset) => Py::int(offset),
        Err(decision) => return Ok((decision, false)),
    };
    let replaces = match ids(body) {
        Ok(replaces) => replaces,
        Err(decision) => return Ok((decision, false)),
    };
    let action = py(body.get("action"));
    let mut args = pyjson::loads(&body.to_string()).unwrap_or_else(|| dict([]));
    args.set("replaces", Py::List(replaces.iter().map(Py::str).collect()));
    let zone = Zone {
        tz: given(body, "tz"),
        midnight: given(body, "midnight"),
        utc_offset,
    };
    let Some(by) = owner(rec)? else {
        return Ok((
            Decision::Answered(Answer {
                status: 400,
                body: dict([
                    (
                        "error",
                        Py::str(
                            "this record names no owner, so whose timer this is cannot be told",
                        ),
                    ),
                    ("kind", Py::str("_BadRequest")),
                ]),
            }),
            false,
        ));
    };
    let rooted = {
        let mut scope = InTxn {
            tx: &mut rec.tx,
            n: 0,
        };
        match mentis_ops::fill::post_root(&mut scope, post) {
            Ok(root) => root,
            Err(_) => return Err(Stop::Forward("a timer post root Python has to read")),
        }
    };
    let request = dict([
        ("route", Py::str("timer-mark")),
        ("post", Py::str(&rooted)),
        ("part", part.clone()),
        ("block", Py::str(block)),
        ("action", action.clone()),
        ("at", py(body.get("at"))),
        ("run", py(body.get("run"))),
        ("replaces", Py::List(replaces.iter().map(Py::str).collect())),
        ("reason", py(body.get("reason"))),
        ("direction", Py::None),
        ("execution", Py::None),
    ]);
    if let Some(prior) = fluid_commands::prior_outcome(rec, &by, body.get("op"), &request)? {
        let mut result = match prior {
            Ok(result) => result,
            Err(mut refusal) => {
                refusal.set("refused", Py::Bool(true));
                return Ok((
                    Decision::Answered(Answer {
                        status: 200,
                        body: refusal,
                    }),
                    false,
                ));
            }
        };
        let state = crate::fills::owner_timer_state(
            rec,
            world,
            post,
            block,
            &by,
            &part,
            &zone,
            &world.window.bundle_text(),
        )?;
        result.set("you", Py::str(&by));
        result.set("state", state);
        return Ok((
            Decision::Answered(Answer {
                status: 200,
                body: result,
            }),
            false,
        ));
    }
    let path = world.window.bundle_text();
    let answer = crate::fills::owner_mark(rec, &args, world, post, block, &part, &action, &path)?;
    if answer.status != 200 {
        let mut answer = answer;
        answer.status = 200;
        return Ok((Decision::Answered(answer), false));
    }
    let base = answer.body;
    if let Some(op) = body
        .get("op")
        .and_then(Json::as_str)
        .filter(|op| !op.trim().is_empty())
    {
        crate::anchors::record_keyed_outcome_at(
            rec,
            world.now,
            world.new_id,
            &by,
            op,
            &request,
            &base,
            None,
        )?;
    }
    let state = crate::fills::owner_timer_state(rec, world, post, block, &by, &part, &zone, &path)?;
    let mut result = base;
    result.set("you", Py::str(&by));
    result.set("state", state);
    Ok((
        Decision::Answered(Answer {
            status: 200,
            body: result,
        }),
        true,
    ))
}

#[allow(clippy::too_many_arguments, reason = "the writer job's inputs")]
pub fn run(
    writer: &Writer,
    post: String,
    block: String,
    body: Json,
    root: PathBuf,
    now: f64,
    mut new_id: Box<dyn FnMut(&str) -> String + Send>,
    window: Arc<Window>,
    bundle: Arc<mentis_extract::Bundle>,
) -> Result<Decision, WriteError> {
    let rolled_back: Arc<Mutex<Option<Decision>>> = Arc::default();
    let said = rolled_back.clone();
    let ran = writer.run(move |tx: &mut Txn<'_>| {
        let mut rec = Rec::new(tx, &root);
        let token = || None;
        let mut world = World {
            now,
            new_id: &mut *new_id,
            window: &window,
            bundle: &bundle,
            report_at: None,
            token: &token,
            offers: None,
            exact: None,
        };
        match decide(&mut rec, &mut world, &post, &block, &body) {
            Ok((done, true)) => Ok(done),
            Ok((done, false)) => {
                *said.lock().unwrap_or_else(PoisonError::into_inner) = Some(done);
                Err(WriteError::Refused {
                    detail: "timer mark: nothing to write".into(),
                })
            }
            Err(Stop::Forward(why)) => {
                let done = Decision::Forward(why);
                *said.lock().unwrap_or_else(PoisonError::into_inner) = Some(done);
                Err(WriteError::Refused {
                    detail: "timer mark: not owned".into(),
                })
            }
            Err(Stop::Write(error)) => Err(error),
        }
    });
    match rolled_back
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .take()
    {
        Some(decision) => Ok(decision),
        None => ran,
    }
}
