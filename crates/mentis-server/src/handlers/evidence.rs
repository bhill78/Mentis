//! `GET /api/evidence/models` handler.

use mentis_ops::evidence::{ModelEvidence, ModelEvidenceArgs};

use super::query::{from_read_error, Query};
use super::r41::read;
use super::{Ask, Context, Door, Reply, Route};

pub const ROUTE: Route = Route {
    name: "model-evidence",
    door: Door::Api,
    answer: model_evidence,
};

fn model_evidence(context: &Context, ask: &Ask) -> Reply {
    if ask.path != "/api/evidence/models" {
        return Reply::NotOwned;
    }
    let Some(query) = Query::parse(&ask.query) else {
        return Reply::NotOwned;
    };
    let args = ModelEvidenceArgs {
        runtime: query.first("runtime").map(|s| s.to_string()),
        model: query.first("model").map(|s| s.to_string()),
        expectation: query.first("expectation").map(|s| s.to_string()),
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
