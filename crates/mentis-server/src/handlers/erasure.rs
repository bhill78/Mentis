//! Permanent deletion's reads (`fluid.route`): whether it is offered
//! (`GET /fluid/api/conversation-deletion`), what it would do (`GET .../deletion-impact`, Trash
//! only) and what is left once done (`GET .../tombstone`). Each maps a request onto
//! `mentis_ops::erasure`, which reads as `conversation/erasure.py` does.

use mentis_ops::OpError;
use mentis_ops::erasure;
use mentis_ops::pyjson::{Py, dict};
use mentis_record::ReadClass;

use super::query::from_read_error;
use super::{Ask, Context, Door, Reply, Route};
use crate::pressure;

pub const CAPABILITY: Route = Route {
    name: "conversation-deletion",
    door: Door::FluidGet,
    answer: capability,
};
pub const IMPACT: Route = Route {
    name: "deletion-impact",
    door: Door::FluidGet,
    answer: impact,
};
pub const TOMBSTONE: Route = Route {
    name: "tombstone",
    door: Door::FluidGet,
    answer: tombstone,
};

const JSON: &str = "application/json";

fn sent(status: u16, value: &Py) -> Reply {
    Reply::Answer {
        status,
        content_type: JSON,
        body: value.dumps().into_bytes(),
    }
}

/// The Conversation a `/fluid/api/conversations/<id>/<what>` path names, as sent.
fn named<'a>(path: &'a str, what: &str) -> Option<&'a str> {
    let rest = path.strip_prefix("/fluid/api/conversations/")?;
    let (cid, tail) = rest.split_once('/')?;
    (tail == what && !cid.is_empty()).then_some(cid)
}

fn capability(_context: &Context, _ask: &Ask) -> Reply {
    sent(200, &erasure::permanent_deletion())
}

/// One read of the record, patiently: a busy record is waited out, then answered busy.
fn read<T>(
    context: &Context,
    mut each: impl FnMut(&mut dyn mentis_record::ReadScope) -> Result<T, OpError>,
) -> Result<T, OpError> {
    pressure::patiently(pressure::patience(), || {
        let mut scope = context
            .record
            .read_scope(ReadClass::Foreground)
            .map_err(OpError::from)?;
        each(scope.as_mut())
    })
}

fn impact(context: &Context, ask: &Ask) -> Reply {
    let Some(cid) = named(&ask.path, "deletion-impact") else {
        return Reply::NotOwned;
    };
    match read(context, |scope| erasure::impact(scope, &context.brain, cid)) {
        Ok(Ok(body)) => sent(200, &body),
        Ok(Err(refused)) => {
            let (status, body) = erasure::refused_answer(refused);
            sent(status, &body)
        }
        Err(error) => from_read_error(error),
    }
}

fn tombstone(context: &Context, ask: &Ask) -> Reply {
    let Some(cid) = named(&ask.path, "tombstone") else {
        return Reply::NotOwned;
    };
    match read(context, |scope| erasure::tombstone(scope, cid)) {
        Ok(Some(body)) => sent(200, &body),
        Ok(None) => sent(
            404,
            &dict([
                ("error", Py::str("no such Fluid surface")),
                ("path", Py::str(&ask.path)),
            ]),
        ),
        Err(error) => from_read_error(error),
    }
}
