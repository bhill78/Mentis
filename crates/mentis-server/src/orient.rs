//! `orient` for a named Conversation at the agent door (M3): `Surface.orient`, which answers with
//! `orientation.foundation` under the grant's read scope. The foundation is
//! `mentis_ops::brief::durable_foundation`, the one `brief` composes from.
//!
//! **Equal bytes or forward.** Without a Conversation `orient` lists every Conversation with its
//! Turn count, the Kinds and the standing governance, and says what the caller may do: Python's
//! still. A foundation shape the composer does not read forwards whole.
//!
//! `cache` always says the answer was computed for this call: nothing is kept here.

use mentis_ops::pyjson::{Py, dict};
use mentis_ops::{OpError, ReadClass};
use mentis_record::{Flow, Param, RecordReader};
use serde_json::{Map, Value};

use crate::leases::is_py_space;
use crate::worker_reads::Read;

/// The op this answers, where it names a Conversation.
pub const MOVED: [&str; 1] = ["orient"];

const IS_CONVERSATION: &str = "SELECT family, def_name FROM entry WHERE id = ?1";

fn forward(why: &str) -> OpError {
    OpError::NotOwned { why: why.into() }
}

fn refused(why: &str) -> Py {
    dict([
        ("refused", Py::Bool(true)),
        ("asked", Py::str("orient")),
        ("why_not", Py::str(why)),
    ])
}

fn answered(
    args: &Map<String, Value>,
    record: &dyn RecordReader,
    grant_conversation: Option<&str>,
) -> Result<Py, OpError> {
    const NEEDS: &str =
        "orient needs `conversation`, a Conversation's ent-... id (`orient` lists them)";
    // `if conversation:` -- anything false is the whole-Brain orientation.
    let named = match args.get("conversation") {
        Some(Value::String(named)) if !named.is_empty() => named,
        None | Some(Value::Null | Value::Bool(false) | Value::String(_)) => {
            return Err(forward("the whole-Brain orientation has not moved"));
        }
        Some(Value::Bool(true)) => return Ok(refused(NEEDS)),
        Some(_) => return Err(forward("a conversation Python's truth would decide")),
    };
    let conversation = named.trim_matches(is_py_space);
    if conversation.is_empty() {
        return Ok(refused(NEEDS));
    }
    let mut is_conversation = false;
    record.read_scope(ReadClass::Agent)?.query(
        IS_CONVERSATION,
        &[Param::Text(conversation)],
        &mut |row| {
            is_conversation = row.value(0)?.text() == Some("entry")
                && row.value(1)?.text() == Some("conversation");
            Ok(Flow::Stop)
        },
    )?;
    if !is_conversation {
        let shown = mentis_ops::python::repr(named)
            .ok_or_else(|| forward("a Conversation id Python would represent differently"))?;
        return Ok(refused(&format!(
            "{shown} is not a Conversation in this record"
        )));
    }
    let scope = grant_conversation
        .filter(|held| !held.is_empty())
        .map_or_else(|| "brain".to_owned(), |held| format!("conversation:{held}"));
    let mut foundation =
        mentis_ops::brief::durable_foundation(record, ReadClass::Agent, conversation, &scope)?;
    foundation.set(
        "cache",
        dict([("hit", Py::Bool(false)), ("coalesced", Py::Bool(false))]),
    );
    Ok(foundation)
}

/// `orient` as the agent door asks it, for the Conversation the grant names. Blocking.
pub fn read(
    args: &Map<String, Value>,
    record: &dyn RecordReader,
    grant_conversation: Option<&str>,
) -> Read {
    let got = crate::pressure::patiently(crate::pressure::patience(), || {
        answered(args, record, grant_conversation)
    });
    match got {
        Ok(value) => Read::Body(value.dumps().into_bytes()),
        Err(error) if crate::pressure::under_pressure(&error) => Read::Busy,
        Err(OpError::Record(_)) => Read::Unavailable,
        Err(_) => Read::NotOwned,
    }
}
