//! Route identities for the native existing-folder Source slice.
//!
//! POST bodies are owned by `front::source`, because ordinary handlers never consume a body.
//! These route values keep the door and route-table identity in the same checked registry.

use super::query::Query;
use super::{Ask, Context, Door, Reply, Route};
use crate::source_reads::OwnerRead;
use crate::worker_reads::Read;

pub const PLAN: Route = Route {
    name: "source-plan",
    door: Door::Api,
    answer: not_a_get,
};

pub const SWEEP: Route = Route {
    name: "source-sweep",
    door: Door::Api,
    answer: not_a_get,
};

pub const REVISE_SWEEP: Route = Route {
    name: "source-revise-sweep",
    door: Door::Api,
    answer: not_a_get,
};

pub const LIST: Route = Route {
    name: "source-list",
    door: Door::Api,
    answer: not_a_get,
};

pub const COLLECTION: Route = Route {
    name: "source-collection",
    door: Door::Api,
    answer: not_a_get,
};

pub const RUN: Route = Route {
    name: "source-run",
    door: Door::Api,
    answer: not_a_get,
};

pub const CANCEL: Route = Route {
    name: "source-run-cancel",
    door: Door::Api,
    answer: not_a_get,
};

pub const BIND: Route = Route {
    name: "source-bind",
    door: Door::Api,
    answer: not_a_get,
};

pub const UNBIND: Route = Route {
    name: "source-unbind",
    door: Door::Api,
    answer: not_a_get,
};

pub const DECLARE: Route = Route {
    name: "source-declare",
    door: Door::Api,
    answer: not_a_get,
};

fn not_a_get(_context: &Context, _ask: &Ask) -> Reply {
    Reply::NotOwned
}

// -- the owner's record-backed reads (`crate::source_reads::owner`) -------------------------------

pub const OBJECTS: Route = Route {
    name: "source-objects",
    door: Door::Api,
    answer: objects,
};

pub const HISTORY: Route = Route {
    name: "source-history",
    door: Door::Api,
    answer: history,
};

pub const LINKS: Route = Route {
    name: "source-links",
    door: Door::Api,
    answer: links,
};

pub const COLLECTION_PAGE: Route = Route {
    name: "source-collection-page",
    door: Door::Api,
    answer: collection_page,
};

pub const PAGE: Route = Route {
    name: "source-page",
    door: Door::Api,
    answer: page,
};

pub const SEARCH: Route = Route {
    name: "source-search",
    door: Door::Api,
    answer: search,
};

pub const PROVENANCE: Route = Route {
    name: "source-provenance",
    door: Door::Api,
    answer: provenance,
};

pub const COMPARE: Route = Route {
    name: "source-compare",
    door: Door::Api,
    answer: compare,
};

pub const RENDERED: Route = Route {
    name: "source-rendered",
    door: Door::Api,
    answer: rendered,
};

pub const RECORD: Route = Route {
    name: "source-record",
    door: Door::Api,
    answer: record,
};

pub const FOLDERS: Route = Route {
    name: "source-folders",
    door: Door::Api,
    answer: folders,
};

pub const CITE: Route = Route {
    name: "source-cite",
    door: Door::Api,
    answer: cite,
};

const PREFIX: &str = "/api/sources/";

/// The collection segment of `/api/sources/<c>/<what>`, as sent (`_routes` splits the path and
/// decodes nothing).
fn collection<'a>(path: &'a str, what: &str) -> Option<&'a str> {
    let rest = path.strip_prefix(PREFIX)?;
    let (collection, tail) = rest.split_once('/')?;
    (tail == what && !collection.is_empty()).then_some(collection)
}

fn owned(context: &Context, ask: &Ask, read: OwnerRead<'_>) -> Reply {
    if ask.method != "GET" {
        return Reply::NotOwned;
    }
    let Some(query) = Query::parse(&ask.query) else {
        return Reply::NotOwned;
    };
    let one = |key: &str| query.first(key).map(str::to_owned);
    match crate::source_reads::owner(read, &one, &*context.record, &context.window) {
        Read::Body(body) => Reply::Answer {
            status: 200,
            content_type: "application/json",
            body,
        },
        Read::NotOwned => Reply::NotOwned,
        Read::Unavailable => Reply::Unavailable,
        Read::Busy => Reply::Busy,
    }
}

fn objects(context: &Context, ask: &Ask) -> Reply {
    match collection(&ask.path, "objects") {
        Some(c) => owned(context, ask, OwnerRead::Objects(c)),
        None => Reply::NotOwned,
    }
}

fn history(context: &Context, ask: &Ask) -> Reply {
    match collection(&ask.path, "history") {
        Some(c) => owned(context, ask, OwnerRead::History(c)),
        None => Reply::NotOwned,
    }
}

fn links(context: &Context, ask: &Ask) -> Reply {
    match collection(&ask.path, "links") {
        Some(c) => owned(context, ask, OwnerRead::Links(c)),
        None => Reply::NotOwned,
    }
}

fn collection_page(context: &Context, ask: &Ask) -> Reply {
    match collection(&ask.path, "page") {
        Some(c) => owned(context, ask, OwnerRead::CollectionPage(c)),
        None => Reply::NotOwned,
    }
}

fn page(context: &Context, ask: &Ask) -> Reply {
    owned(context, ask, OwnerRead::Page)
}

fn search(context: &Context, ask: &Ask) -> Reply {
    owned(context, ask, OwnerRead::Search)
}

fn provenance(context: &Context, ask: &Ask) -> Reply {
    owned(context, ask, OwnerRead::Provenance)
}

fn compare(context: &Context, ask: &Ask) -> Reply {
    owned(context, ask, OwnerRead::Compare)
}

fn rendered(context: &Context, ask: &Ask) -> Reply {
    owned(context, ask, OwnerRead::Rendered)
}

fn record(context: &Context, ask: &Ask) -> Reply {
    owned(context, ask, OwnerRead::Record)
}

fn folders(context: &Context, ask: &Ask) -> Reply {
    owned(context, ask, OwnerRead::Folders)
}

fn cite(context: &Context, ask: &Ask) -> Reply {
    owned(context, ask, OwnerRead::Cite)
}
