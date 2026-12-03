//! The owner's durable record reads: thin HTTP adapters over `mentis-ops`.

use mentis_ops::governance::record::{
    EntryActivities, EntryArgs, EntryDetail, Neighborhood, NeighborhoodArgs, Operational,
    OperationalArgs, Provenance, ProvenanceArgs, Who, WhoArgs,
};
use mentis_ops::kinds::Definitions;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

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
pub const ENTRY: Route = Route {
    name: "record-entry",
    door: Door::Api,
    answer: entry,
};
/// What the two segment rules above don't match under `/api/entries/`: still Python's detail
/// read, which answers `missing`.
pub const ENTRY_REST: Route = Route {
    name: "record-entry-rest",
    door: Door::Api,
    answer: entry,
};
pub const ENTRY_ACTIVITIES: Route = Route {
    name: "record-entry-activities",
    door: Door::Api,
    answer: entry_activities,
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

/// A front that holds no MARS knows no runtime (Python's `st.agents is None`).
fn who(context: &Context, ask: &Ask) -> Reply {
    who_knowing(context, ask, Vec::new())
}

/// `GET /api/who/<id>` with the runtimes this Mentis knows how to run. MARS's catalogue is read
/// where it can be waited for, so a front that holds MARS reads it at its connection, behind this
/// route's door, and hands the names here (`front/execution.rs`).
pub fn who_knowing(context: &Context, ask: &Ask, runtimes_known: Vec<String>) -> Reply {
    let Some(participant) = ask
        .path
        .strip_prefix("/api/who/")
        .filter(|id| !id.contains('/'))
    else {
        return Reply::NotOwned;
    };
    let held = super::working::held(context);
    let working_unavailable = held.is_none();
    let working = held.unwrap_or_else(|| {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0.0, |since| since.as_secs_f64());
        mentis_ops::working::WorkingArgs {
            runs: context.runs.clone(),
            observed: Arc::new(mentis_ops::overlay::RunObservations::default()),
            active: Arc::new(Vec::new()),
            now,
            zone: Arc::new(crate::zone::HostZone),
            draining: mentis_ops::pyjson::Py::None,
            dispatches_held: 0,
        }
    });
    run(
        context,
        &Who,
        WhoArgs {
            participant: participant.to_owned(),
            window: context.window.clone(),
            working,
            working_unavailable,
            runtimes_known,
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

/// `GET /api/entries/<anything>`, as Python reads it: whatever follows the prefix is the id
/// asked about (an empty one, or one with `/`, is simply held by nothing), unless the path ends
/// `/activities`.
fn entry(context: &Context, ask: &Ask) -> Reply {
    let Some(id) = ask.path.strip_prefix("/api/entries/") else {
        return Reply::NotOwned;
    };
    if ask.path.ends_with("/activities") {
        return entry_activities(context, ask);
    }
    run(
        context,
        &EntryDetail,
        EntryArgs {
            entry: id.to_owned(),
        },
        None,
        false,
    )
}

fn entry_activities(context: &Context, ask: &Ask) -> Reply {
    const PREFIX: &str = "/api/entries/";
    const SUFFIX: &str = "/activities";
    if !(ask.path.starts_with(PREFIX) && ask.path.ends_with(SUFFIX)) {
        return Reply::NotOwned;
    }
    // Python's `path[len(prefix):-len(suffix)]`: empty where the two overlap.
    let id = ask
        .path
        .get(PREFIX.len()..ask.path.len() - SUFFIX.len())
        .unwrap_or("");
    run(
        context,
        &EntryActivities,
        EntryArgs {
            entry: id.to_owned(),
        },
        None,
        false,
    )
}
