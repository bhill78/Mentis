//! The owner's durable record reads: thin HTTP adapters over `mentis-ops`.

use mentis_ops::kinds::Definitions;

use super::r41::run;
use super::{Ask, Context, Door, Reply, Route};

pub const KINDS: Route = Route {
    name: "kinds",
    door: Door::Api,
    answer: kinds,
};

fn kinds(context: &Context, ask: &Ask) -> Reply {
    if ask.path != "/api/kinds" {
        return Reply::NotOwned;
    }
    run(context, &Definitions, (), None, false)
}
