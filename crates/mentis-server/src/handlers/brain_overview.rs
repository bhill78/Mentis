//! `GET /api/brain/overview` (`mentis/web/brain_overview.py`): what this Brain holds and what it
//! takes to move. Read-only.

use mentis_ops::OpError;
use mentis_ops::brain_overview::{
    BrainOverview, BrainOverviewArgs, DATABASE, UNREADABLE, assemble,
};

use super::query::Query;
use super::r41::read;
use super::{Ask, Context, Door, Reply, Route};
use crate::front::answers::json_object;
use crate::pressure;

pub const ROUTE: Route = Route {
    name: "brain-overview",
    door: Door::Api,
    answer,
};

fn unavailable(why: &str) -> Reply {
    let message = format!("The Brain overview could not be read: {why}. Nothing was changed.");
    Reply::Answer {
        status: 500,
        content_type: "application/json",
        body: json_object(&[("error", &message), ("kind", "OverviewUnavailable")]).into_bytes(),
    }
}

fn answer(context: &Context, ask: &Ask) -> Reply {
    if ask.path != "/api/brain/overview" {
        return Reply::NotOwned;
    }
    let Some(query) = Query::parse(&ask.query) else {
        return Reply::NotOwned;
    };
    let measure = query.first("measure") == Some("1");
    let args = BrainOverviewArgs {
        brain_root: context.brain.clone(),
    };
    match read(context, &BrainOverview, &args, None) {
        Ok(mut ans) => match ans.rows.pop() {
            Some(snap) => {
                let body =
                    assemble(&context.brain, context.record.corpus_id(), &snap, measure).dumps();
                Reply::Answer {
                    status: 200,
                    content_type: "application/json",
                    body: body.into_bytes(),
                }
            }
            None => unavailable(UNREADABLE),
        },
        Err(error) if pressure::under_pressure(&error) => Reply::Busy,
        Err(OpError::Record(_)) => unavailable(DATABASE),
        Err(OpError::NotOwned { .. }) => Reply::NotOwned,
        Err(_) => unavailable(UNREADABLE),
    }
}
