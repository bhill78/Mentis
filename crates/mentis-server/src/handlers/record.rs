//! The owner's durable record reads: thin HTTP adapters over `mentis-ops`.

use mentis_ops::kinds::Definitions;
use mentis_ops::governance::record::{Provenance, ProvenanceArgs};

use super::query::Query;
use super::r41::run;
use super::{Ask, Context, Door, Reply, Route};

pub const KINDS: Route = Route {
    name: "kinds",
    door: Door::Api,
    answer: kinds,
};
pub const PROVENANCE: Route = Route {
    name: "record-provenance",
    door: Door::Api,
    answer: provenance,
};

fn kinds(context: &Context, ask: &Ask) -> Reply {
    if ask.path != "/api/kinds" {
        return Reply::NotOwned;
    }
    run(context, &Definitions, (), None, false)
}

fn provenance(context: &Context, ask: &Ask) -> Reply {
    if ask.path != "/api/provenance" {
        return Reply::NotOwned;
    }
    let Some(query) = Query::parse(&ask.query) else {
        return Reply::NotOwned;
    };
    run(
        context,
        &Provenance,
        ProvenanceArgs { entry: query.first("entry").map(str::to_owned) },
        None,
        false,
    )
}
