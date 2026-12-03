//! `GET /api/evidence/models` handler.
//!
//! Bounded (LEARNING-FROM-WORK G6): about one `expectation` it answers that request's attempts;
//! otherwise one page of the newest dispatch acts (`limit`, `cursor`, `since`, `until`), narrowed
//! by `runtime`, `model`, `persona`, `workflow`, `discipline`, `requires`. Python's route reads the
//! same words with `mentis.evidence.asked` and refuses alike.

use mentis_ops::evidence::{asked, ModelEvidence, ModelEvidenceArgs};
use mentis_record::pyjson::{dict, Py};

use super::query::{from_read_error, Query};
use super::r41::read;
use super::{Ask, Context, Door, Reply, Route};

pub const ROUTE: Route = Route {
    name: "model-evidence",
    door: Door::Api,
    answer: model_evidence,
};

/// `_BadRequest` at `/api`: 400, `{"error", "kind": "_BadRequest"}`.
fn refused(words: &str) -> Reply {
    Reply::Answer {
        status: 400,
        content_type: "application/json",
        body: dict([("error", Py::str(words)), ("kind", Py::str("_BadRequest"))])
            .dumps()
            .into_bytes(),
    }
}

fn model_evidence(context: &Context, ask: &Ask) -> Reply {
    if ask.path != "/api/evidence/models" {
        return Reply::NotOwned;
    }
    let Some(query) = Query::parse(&ask.query) else {
        return Reply::NotOwned;
    };
    let paging = match asked(
        query.first("limit"),
        query.first("cursor"),
        query.first("since"),
        query.first("until"),
        query.first("requires"),
    ) {
        Ok(paging) => paging,
        Err(words) => return refused(&words),
    };
    let owned = |name: &str| query.first(name).map(str::to_string);
    let args = ModelEvidenceArgs {
        runtime: owned("runtime"),
        model: owned("model"),
        expectation: owned("expectation"),
        persona: owned("persona"),
        workflow: owned("workflow"),
        discipline: owned("discipline"),
        paging,
    };
    match read(context, &ModelEvidence, &args, None) {
        Ok(mut read) => {
            let row = read.rows.pop().expect("model evidence answers one row");
            Reply::Answer {
                status: 200,
                content_type: "application/json",
                body: row.0.dumps().into_bytes(),
            }
        }
        Err(error) => from_read_error(error),
    }
}
