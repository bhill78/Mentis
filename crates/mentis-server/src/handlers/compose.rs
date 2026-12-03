//! The composer's reads (lane npcompose).
//!
//! `GET /fluid/api/result-ref?ref=<id>` (`fluid/__init__.py`, `rest == "result-ref"`): one exact
//! launch reference, through the owner's read door and the same resolver as Work and Needs You
//! (`inspect._Resolver(st).of`), with the Brain that answered and the change cursor it was read
//! at. No Work association is invented.
//!
//! Reused: [`super::window::ids_named`] (`_read._ids`), [`crate::inspect::Resolver`] (with the kept
//! current work's `found`, as `GET /api/work` gives it), [`crate::front::brain::key`]
//! (`inspect.brain_key`), `mentis_ops::window::reads::change_cursor`.

use mentis_ops::current_work::WAIT;
use mentis_ops::pyjson::{Py, dict};
use mentis_ops::window::reads::change_cursor;
use mentis_record::ReadClass;

use super::query::{Query, bad_request};
use super::window::ids_named;
use super::{Ask, Context, Door, Reply, Route};
use crate::artifacts::Rec;

pub const RESULT_REF: Route = Route {
    name: "result-ref",
    door: Door::FluidGet,
    answer: result_ref,
};

/// `inspect.brain_of(corpus)` from `brain_key`'s `<corpus_id>@<instance>`.
fn brain_of(key: Option<&str>) -> Py {
    match key.and_then(|key| key.rsplit_once('@')) {
        Some((corpus, instance)) => dict([
            ("corpus_id", Py::str(corpus)),
            ("instance", Py::str(instance)),
        ]),
        None => dict([("corpus_id", Py::None), ("instance", Py::None)]),
    }
}

fn result_ref(context: &Context, ask: &Ask) -> Reply {
    if ask.path.trim_end_matches('/') != "/fluid/api/result-ref" {
        return Reply::NotOwned;
    }
    let Some(query) = Query::parse(&ask.query) else {
        return Reply::NotOwned;
    };
    let refs = match ids_named(query.first("ref"), "ref") {
        Ok(refs) => refs,
        Err(reply) => return reply,
    };
    if refs.len() != 1 {
        return bad_request("name one reference: ?ref=<id>");
    }
    match answer(context, &refs[0]) {
        Some(body) => Reply::Answer {
            status: 200,
            content_type: "application/json",
            body: body.into_bytes(),
        },
        None => Reply::NotOwned,
    }
}

/// The body, or `None` where Python says it (a reference the resolver leaves to Python, which
/// lists what it can't read as `unreadable`).
fn answer(context: &Context, reference: &str) -> Option<String> {
    let record = &*context.record;
    let relations = context
        .current_work
        .current(record, WAIT, |model| model.relations.clone())
        .ok()?;
    let found = |id: &str| relations.found(id);
    let key = crate::front::brain::key(&context.brain, record).ok()?;
    let mut scope = record.read_scope(ReadClass::Foreground).ok()?;
    // `at`, taken before the read, so a change landing during it is reported again.
    let at = change_cursor(scope.position());
    let mut rec = Rec::reading(scope.as_mut(), &context.brain);
    let inspection = crate::inspect::Resolver::new(&found)
        .of(&mut rec, reference)
        .ok()?;
    Some(
        dict([
            ("inspection", inspection),
            ("brain", brain_of(key.as_deref())),
            ("cursor", at),
        ])
        .dumps(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_brain_is_named_as_brain_of_names_it() {
        assert_eq!(
            brain_of(Some("c-1@abcd")).dumps(),
            r#"{"corpus_id": "c-1", "instance": "abcd"}"#
        );
        assert_eq!(
            brain_of(None).dumps(),
            r#"{"corpus_id": null, "instance": null}"#
        );
    }
}
