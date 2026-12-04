//! The owner's governance reads: `/api/governed`, `/api/governance/*`, `/api/ladder/*` and their
//! Fluid doors. Each maps a request onto `mentis_ops`; the op says what Python says.

use std::time::Instant;

use mentis_ops::governance::authoring::{AuthoringListing, Subjects};
use mentis_ops::governance::history::{Ask as GovernanceAsk, GovernanceArgs, GovernanceRead};
use mentis_ops::governance::ladder::{Ask as LadderAsk, LadderArgs, LadderRead, LadderResolve};
use mentis_ops::governance::suitability::Suitability;
use mentis_ops::governed::{Governed, GovernedArgs};
use mentis_ops::python::{self, PythonInt};
use mentis_ops::{Cursor, ReadClass, ReadRequest};
use mentis_record::READ_SCOPE_LIMIT;

use super::query::Query;
use super::r41::{failed, run};
use super::{Ask, Context, Door, Reply, Route};
use crate::{pressure, worker_reads};

pub const GOVERNED: Route = Route {
    name: "governed",
    door: Door::Api,
    answer: governed,
};
pub const FLUID_GOVERNED: Route = Route {
    name: "fluid-governed",
    door: Door::FluidGet,
    answer: governed,
};
pub const AUTHORING: Route = Route {
    name: "governance-authoring",
    door: Door::Api,
    answer: authoring,
};
pub const FLUID_AUTHORING: Route = Route {
    name: "fluid-governance-authoring",
    door: Door::FluidGet,
    answer: authoring,
};
pub const SUBJECTS: Route = Route {
    name: "governance-subjects",
    door: Door::Api,
    answer: subjects,
};

/// The write is the front's own (`front/governance.rs`); the ordinary handler never answers it.
pub const ENTRY_WRITE: Route = Route {
    name: "entry-write",
    door: Door::Api,
    answer: front_owned,
};
pub const ENTRY_WRITE_COMPAT: Route = Route {
    name: "entry-write-compat",
    door: Door::Api,
    answer: front_owned,
};
pub const ENTRY_DELETE: Route = Route {
    name: "entry-delete",
    door: Door::Api,
    answer: front_owned,
};
pub const ENTRY_DELETE_COMPAT: Route = Route {
    name: "entry-delete-compat",
    door: Door::Api,
    answer: front_owned,
};
pub const ENTRY_DISPUTE: Route = Route {
    name: "entry-dispute",
    door: Door::Api,
    answer: front_owned,
};
pub const ENTRY_DISPUTE_COMPAT: Route = Route {
    name: "entry-dispute-compat",
    door: Door::Api,
    answer: front_owned,
};
macro_rules! entry_front_route {
    ($constant:ident, $name:literal) => {
        pub const $constant: Route = Route {
            name: $name,
            door: Door::Api,
            answer: front_owned,
        };
    };
}
entry_front_route!(ENTRY_DERIVE_FROM, "entry-derive-from");
entry_front_route!(ENTRY_DERIVE_FROM_COMPAT, "entry-derive-from-compat");
entry_front_route!(ENTRY_DRAW_ON, "entry-draw-on");
entry_front_route!(ENTRY_DRAW_ON_COMPAT, "entry-draw-on-compat");
entry_front_route!(ENTRY_EDIT, "entry-edit");
entry_front_route!(ENTRY_EDIT_COMPAT, "entry-edit-compat");
entry_front_route!(ENTRY_PLACE, "entry-place");
entry_front_route!(ENTRY_PLACE_COMPAT, "entry-place-compat");
entry_front_route!(ENTRY_PROPOSE_SUPERSESSION, "entry-propose-supersession");
entry_front_route!(ENTRY_PROPOSE_SUPERSESSION_COMPAT, "entry-propose-supersession-compat");
entry_front_route!(ENTRY_REQUEST_ADOPTION, "entry-request-adoption");
entry_front_route!(ENTRY_REQUEST_ADOPTION_COMPAT, "entry-request-adoption-compat");
entry_front_route!(ENTRY_REVISE, "entry-revise");
entry_front_route!(ENTRY_REVISE_COMPAT, "entry-revise-compat");
entry_front_route!(ENTRY_SUPPORT, "entry-support");
entry_front_route!(ENTRY_SUPPORT_COMPAT, "entry-support-compat");
entry_front_route!(ENTRY_UNPLACE, "entry-unplace");
entry_front_route!(ENTRY_UNPLACE_COMPAT, "entry-unplace-compat");
entry_front_route!(ENTRY_WITHDRAW_CHALLENGE, "entry-withdraw-challenge");
entry_front_route!(ENTRY_WITHDRAW_CHALLENGE_COMPAT, "entry-withdraw-challenge-compat");

pub const LADDER_ITEM: Route = Route {
    name: "ladder-item",
    door: Door::Api,
    answer: ladder,
};
pub const LADDER_ITEMS: Route = Route {
    name: "ladder-items",
    door: Door::Api,
    answer: ladder,
};
pub const LADDER_ADOPTED: Route = Route {
    name: "ladder-adopted",
    door: Door::Api,
    answer: ladder,
};
pub const LADDER_BROWSE: Route = Route {
    name: "ladder-browse",
    door: Door::Api,
    answer: ladder,
};
pub const LADDER_ADOPTION: Route = Route {
    name: "ladder-adoption",
    door: Door::Api,
    answer: ladder,
};
pub const LADDER_RESOLVE: Route = Route {
    name: "ladder-resolve",
    door: Door::Api,
    answer: ladder,
};

pub const LADDER_MISSING: Route = Route {
    name: "ladder-summaries-missing",
    door: Door::Api,
    answer: ladder,
};

pub const SUITABILITY: Route = Route {
    name: "suitability",
    door: Door::Api,
    answer: suitability,
};
/// The writes are the front's own (`front/governance.rs`), as an activation's is: a table names
/// them here, and the handler never answers one.
pub const SUITABILITY_NEW: Route = Route {
    name: "suitability-new",
    door: Door::Api,
    answer: front_owned,
};
pub const SUITABILITY_NEW_COMPAT: Route = Route {
    name: "suitability-new-compat",
    door: Door::Api,
    answer: front_owned,
};
pub const SUITABILITY_DECIDE: Route = Route {
    name: "suitability-decide",
    door: Door::Api,
    answer: front_owned,
};
pub const SUITABILITY_DECIDE_COMPAT: Route = Route {
    name: "suitability-decide-compat",
    door: Door::Api,
    answer: front_owned,
};

pub const READ_HISTORY: Route = Route {
    name: "governance-history",
    door: Door::Api,
    answer: governance_read,
};
pub const READ_STANDING: Route = Route {
    name: "governance-standing",
    door: Door::Api,
    answer: governance_read,
};
pub const READ_DISPUTES: Route = Route {
    name: "governance-disputes",
    door: Door::Api,
    answer: governance_read,
};
pub const READ_APPLIES: Route = Route {
    name: "governance-applies",
    door: Door::Api,
    answer: governance_read,
};
pub const READ_CONDITIONS: Route = Route {
    name: "governance-conditions",
    door: Door::Api,
    answer: governance_read,
};
pub const READ_EXECUTION: Route = Route {
    name: "governance-execution",
    door: Door::Api,
    answer: governance_read,
};
pub const READ_DELIVERIES: Route = Route {
    name: "governance-deliveries",
    door: Door::Api,
    answer: governance_read,
};
pub const READ_QUESTIONS: Route = Route {
    name: "governance-questions",
    door: Door::Api,
    answer: governance_read,
};
pub const READ_SINCE: Route = Route {
    name: "governance-since",
    door: Door::Api,
    answer: governance_read,
};
pub const SUMMARIES: Route = Route {
    name: "ladder-summaries",
    door: Door::Api,
    answer: front_owned,
};
pub const SUMMARIES_COMPAT: Route = Route {
    name: "ladder-summaries-compat",
    door: Door::Api,
    answer: front_owned,
};
pub const SUMMARY: Route = Route {
    name: "ladder-summary",
    door: Door::Api,
    answer: front_owned,
};
pub const SUMMARY_COMPAT: Route = Route {
    name: "ladder-summary-compat",
    door: Door::Api,
    answer: front_owned,
};
pub const ARRIVE: Route = Route {
    name: "governance-arrive",
    door: Door::Api,
    answer: front_owned,
};
pub const ARRIVE_COMPAT: Route = Route {
    name: "governance-arrive-compat",
    door: Door::Api,
    answer: front_owned,
};
pub const ENTRY_GOVERNANCE: Route = Route {
    name: "entry-governance",
    door: Door::Api,
    answer: front_owned,
};
pub const ENTRY_GOVERNANCE_COMPAT: Route = Route {
    name: "entry-governance-compat",
    door: Door::Api,
    answer: front_owned,
};

/// `register.MAX_LIMIT`.
const GOVERNED_MOST: i128 = 1000;

fn governed(context: &Context, ask: &Ask) -> Reply {
    if !matches!(ask.path.as_str(), "/api/governed" | "/fluid/api/governed") {
        return Reply::NotOwned;
    }
    let Some(query) = Query::parse(&ask.query) else {
        return Reply::NotOwned;
    };
    let sent = query.first("limit");
    // `_limit`: what isn't a whole number in range is refused by the register, after the group and
    // the Kind have been read, so it travels as the 0 the register refuses.
    let limit = match sent.map(python::int) {
        None => None,
        Some(PythonInt::Unsure) => return Reply::NotOwned,
        Some(PythonInt::Value(n)) if (1..=GOVERNED_MOST).contains(&n) => u32::try_from(n).ok(),
        Some(_) => Some(0),
    };
    let args = GovernedArgs {
        kind: query.first("kind").map(str::to_owned),
        q: query.first("q").map(str::to_owned),
        state: query.first("state").map(str::to_owned),
    };
    let cursor = query
        .first("cursor")
        .map(|cursor| Cursor(cursor.to_owned()));
    let done = pressure::patiently(pressure::patience(), || {
        mentis_ops::run(
            &Governed,
            &*context.record,
            ReadClass::Foreground,
            &ReadRequest {
                args: args.clone(),
                cursor: cursor.clone(),
                limit,
                deadline: Instant::now() + READ_SCOPE_LIMIT,
            },
        )
    });
    match worker_reads::governed_body(done, sent) {
        Ok(Some(body)) => Reply::Answer {
            status: 200,
            content_type: "application/json",
            body,
        },
        Ok(None) => Reply::NotOwned,
        Err(error) => failed(error),
    }
}

fn authoring(context: &Context, ask: &Ask) -> Reply {
    if !matches!(
        ask.path.as_str(),
        "/api/governance/authoring" | "/fluid/api/governance/authoring"
    ) {
        return Reply::NotOwned;
    }
    run(context, &AuthoringListing, (), None, false)
}

/// `web._routes`' `/api/governance/*` reads.
fn governance_read(context: &Context, ask: &Ask) -> Reply {
    let which = match ask.path.strip_prefix("/api/governance/") {
        Some("history") => GovernanceAsk::History,
        Some("standing") => GovernanceAsk::Standing,
        Some("disputes") => GovernanceAsk::Disputes,
        Some("applies") => GovernanceAsk::Applies,
        Some("conditions") => GovernanceAsk::Conditions,
        Some("execution") => GovernanceAsk::Execution,
        Some("deliveries") => GovernanceAsk::Deliveries,
        Some("questions") => GovernanceAsk::Questions,
        Some("since") => GovernanceAsk::Since,
        _ => return Reply::NotOwned,
    };
    let Some(query) = Query::parse(&ask.query) else {
        return Reply::NotOwned;
    };
    let args = GovernanceArgs {
        ask: which,
        query: query.pairs(),
        window: context.window.clone(),
    };
    run(context, &GovernanceRead, args, None, false)
}

fn suitability(context: &Context, ask: &Ask) -> Reply {
    if ask.path != "/api/suitability" {
        return Reply::NotOwned;
    }
    run(context, &Suitability, (), None, false)
}

fn front_owned(_context: &Context, _ask: &Ask) -> Reply {
    Reply::NotOwned
}

fn subjects(context: &Context, ask: &Ask) -> Reply {
    if ask.path != "/api/governance/subjects" {
        return Reply::NotOwned;
    }
    run(context, &Subjects, (), None, false)
}

/// `web.ladder.routes`' reads. The path is read as sent, as Python reads it.
fn ladder(context: &Context, ask: &Ask) -> Reply {
    let Some(rest) = ask.path.strip_prefix("/api/ladder/") else {
        return Reply::NotOwned;
    };
    let which = match rest {
        "browse" => LadderAsk::Browse,
        "adoption" => LadderAsk::Adoption,
        "items" => LadderAsk::Items { adopted: false },
        "adopted" => LadderAsk::Items { adopted: true },
        "resolve" => LadderAsk::Resolve,
        "summaries/missing" => LadderAsk::Missing,
        _ => match rest.strip_prefix("items/") {
            // An id is plain; anything else is Python's to look for.
            Some(id) if is_plain_id(id) => LadderAsk::Item(id.to_owned()),
            _ => return Reply::NotOwned,
        },
    };
    let Some(query) = Query::parse(&ask.query) else {
        return Reply::NotOwned;
    };
    let args = LadderArgs {
        ask: which,
        query: query.pairs(),
        window: context.window.clone(),
        needs_you: context.needs_you.clone(),
    };
    if rest == "resolve" {
        return run(context, &LadderResolve, args, None, false);
    }
    run(context, &LadderRead, args, None, false)
}

fn is_plain_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 80
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}
