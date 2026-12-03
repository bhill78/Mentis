//! The owner's durable record reads: thin HTTP adapters over `mentis-ops`.

use mentis_ops::governance::record::{
    Neighborhood, NeighborhoodArgs, Operational, OperationalArgs, Provenance, ProvenanceArgs, Who,
    WhoArgs,
};
use mentis_ops::kinds::Definitions;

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
pub const NEIGHBORHOOD: Route = Route {
    name: "record-neighborhood",
    door: Door::Api,
    answer: neighborhood,
};
pub const WHO: Route = Route {
    name: "record-who",
    door: Door::Api,
    answer: who,
};
pub const OPERATIONAL: Route = Route {
    name: "record-operational",
    door: Door::Api,
    answer: operational,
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
        ProvenanceArgs {
            entry: query.first("entry").map(str::to_owned),
        },
        None,
        false,
    )
}

fn neighborhood(context: &Context, ask: &Ask) -> Reply {
    if ask.path != "/api/neighborhood" {
        return Reply::NotOwned;
    }
    let Some(query) = Query::parse(&ask.query) else {
        return Reply::NotOwned;
    };
    let closure = query.first("closure") == Some("1");
    let raw = query.first(if closure { "cap" } else { "limit" });
    let bound = match raw {
        None => {
            if closure {
                60
            } else {
                40
            }
        }
        Some(value) => match value
            .strip_prefix('+')
            .unwrap_or(value)
            .trim()
            .parse::<i128>()
        {
            Ok(value) => value,
            Err(_) => return Reply::NotOwned,
        },
    };
    run(
        context,
        &Neighborhood,
        NeighborhoodArgs {
            entry: query.first("entry").map(str::to_owned),
            closure,
            bound,
        },
        None,
        false,
    )
}

fn who(context: &Context, ask: &Ask) -> Reply {
    let Some(participant) = ask
        .path
        .strip_prefix("/api/who/")
        .filter(|id| !id.contains('/'))
    else {
        return Reply::NotOwned;
    };
    run(
        context,
        &Who,
        WhoArgs {
            participant: participant.to_owned(),
            window: context.window.clone(),
            working: super::working::held(context),
        },
        None,
        false,
    )
}

fn operational(context: &Context, ask: &Ask) -> Reply {
    if ask.path != "/api/operational" {
        return Reply::NotOwned;
    }
    let Some(query) = Query::parse(&ask.query) else {
        return Reply::NotOwned;
    };
    let limit = match query.first("limit").unwrap_or("200").trim().parse::<i128>() {
        Ok(value) => value,
        Err(_) => return Reply::NotOwned,
    };
    run(
        context,
        &Operational,
        OperationalArgs {
            conversation: query.first("conversation").map(str::to_owned),
            actor: query.first("actor").map(str::to_owned),
            turn: query.first("turn").map(str::to_owned),
            act: query.first("act").map(str::to_owned),
            newest: query.first("newest") == Some("1"),
            limit,
        },
        None,
        false,
    )
}
