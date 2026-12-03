//! R4.2's owner-side durable views.

use mentis_ops::annotations::ConversationOrigin;
use mentis_ops::conversation_live::{
    ConversationGoverns, ConversationInstructions, ConversationLinked, ConversationLinkedArgs,
    ConversationResponses, ConversationResponsesArgs, ResponseField,
};
use mentis_ops::conversation_secondary::{self, ConversationSecondary, ConversationSecondaryArgs};
use mentis_ops::conversation_secondary::{TurnFields, TurnFieldsArgs};
use mentis_ops::conversation_whole::{ConversationWhole, ConversationWholeArgs};
use mentis_ops::conversation_window::{self, ConversationWindow, ConversationWindowArgs, Mode};
use mentis_ops::pyjson::{Py, dict};
use mentis_ops::views::{
    ConversationFields, ConversationFieldsArgs, DecisionsView, DecisionsViewArgs, IntakeView,
    IntakeViewArgs, Personas, ThreadView, ThreadViewArgs, TurnView, TurnViewArgs, TurnsView,
    TurnsViewArgs,
};
use mentis_ops::{OpError, python};

use super::query::{Query, from_error};
use super::r41::{marked, read};
use super::window::ids_named;
use super::{Ask, Context, Door, Reply, Route};
use crate::front::snapshot::LiveRead;

pub const PERSONAS: Route = Route {
    name: "personas",
    door: Door::Api,
    answer: personas,
};
pub const CONVERSATION_FIELDS: Route = Route {
    name: "conversation-fields",
    door: Door::Api,
    answer: conversation_fields,
};
pub const CONVERSATION_GOVERNS: Route = Route {
    name: "conversation-governs",
    door: Door::Api,
    answer: conversation_governs,
};
pub const TURN_VIEW: Route = Route {
    name: "turn-view",
    door: Door::Api,
    answer: turn_view,
};
pub const INTAKE: Route = Route {
    name: "intake",
    door: Door::Api,
    answer: intake,
};
pub const TURNS: Route = Route {
    name: "turns",
    door: Door::Api,
    answer: turns,
};
pub const THREAD_VIEW: Route = Route {
    name: "thread-view",
    door: Door::Api,
    answer: thread_view,
};
pub const DECISIONS: Route = Route {
    name: "decisions",
    door: Door::FluidGet,
    answer: decisions,
};
pub const NEEDS_YOU_DECISIONS: Route = Route {
    name: "needs-you-decisions",
    door: Door::FluidGet,
    answer: needs_you_decisions,
};
pub const NEEDS_YOU_ABOUT: Route = Route {
    name: "needs-you-about",
    door: Door::FluidGet,
    answer: needs_you_about,
};

/// A read that can't finish in its time, or at all just now, even after [`read`]'s patience, is
/// answered busy (`503`, `Retry-After`) and **never forwarded** (owner, 2026-11-29): Python is slow
/// for the same reason, and a forward only moves the queue onto its one interpreter.
fn failed(error: OpError) -> Reply {
    match error {
        error if crate::pressure::under_pressure(&error) => Reply::Busy,
        other => from_error(other),
    }
}

/// A path segment read as itself. Python unquotes and may route anything else differently.
fn plain_id(segment: &str) -> bool {
    !segment.is_empty()
        && segment
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

fn turn_view(context: &Context, ask: &Ask) -> Reply {
    if Query::parse(&ask.query).is_none() {
        return Reply::NotOwned;
    }
    let Some(id) = ask.path.strip_prefix("/api/turns/") else {
        return Reply::NotOwned;
    };
    if !plain_id(id) {
        return Reply::NotOwned;
    }
    let live = context.snapshots.for_read();
    let asked = TurnViewArgs {
        turn: id.to_owned(),
        overlay: live.overlay.clone(),
    };
    match read(context, &TurnView { window: Some(&*context.window) }, &asked, None) {
        Ok(mut read) => answer_live(read.rows.pop().expect("turn view answers one row").0, &live),
        Err(OpError::NotFound { .. }) => Reply::NotOwned,
        Err(error) => failed(error),
    }
}

fn intake(context: &Context, ask: &Ask) -> Reply {
    if ask.path != "/api/intake" || Query::parse(&ask.query).is_none() {
        return Reply::NotOwned;
    }
    let live = context.snapshots.for_read();
    let asked = IntakeViewArgs {
        overlay: live.overlay.clone(),
    };
    match read(context, &IntakeView, &asked, None) {
        Ok(mut read) => answer_live(read.rows.pop().expect("intake answers one row").0, &live),
        Err(error) => failed(error),
    }
}

/// `_turns_read`'s refusal. `/api/turns` is not Fluid's door, so its kind is `_BadRequest`.
fn refused(words: &str) -> Reply {
    Reply::Answer {
        status: 400,
        content_type: "application/json",
        body: dict([("error", Py::str(words)), ("kind", Py::str("_BadRequest"))])
            .dumps()
            .into_bytes(),
    }
}

/// `_turns_read`'s ids: every `ids=` sent, joined. Its words are its own, so this isn't `_ids`.
fn turn_ids(query: &Query) -> Result<Vec<String>, Reply> {
    let raw = query.all("ids").join(",");
    let mut ids: Vec<String> = Vec::new();
    for id in raw.split(',') {
        let id = python::strip(id);
        if !id.is_empty() && !ids.iter().any(|seen| seen == id) {
            ids.push(id.to_owned());
        }
    }
    if ids.is_empty() {
        return Err(refused("name the Turns to read: /api/turns?ids=<id>,<id>"));
    }
    if ids.len() > 64 {
        return Err(refused(&format!(
            "{} Turns asked for in one read; at most 64 -- ask again for the rest",
            ids.len()
        )));
    }
    if let Some(id) = ids.iter().find(|id| id.contains('/')) {
        return Err(match python::repr(id) {
            Some(shown) => refused(&format!("not a Turn id: {shown}")),
            None => Reply::NotOwned,
        });
    }
    Ok(ids)
}

fn turns(context: &Context, ask: &Ask) -> Reply {
    if ask.path != "/api/turns" {
        return Reply::NotOwned;
    }
    let Some(query) = Query::parse(&ask.query) else {
        return Reply::NotOwned;
    };
    let ids = match turn_ids(&query) {
        Ok(v) => v,
        Err(r) => return r,
    };
    let live = context.snapshots.for_read();
    if query.first("fields").is_some() || Query::sent_blank(&ask.query, "fields") {
        let raw = query.all("fields").join(",");
        let mut fields = Vec::new();
        for field in raw
            .split(',')
            .map(python::strip)
            .filter(|field| !field.is_empty())
        {
            if !fields.iter().any(|seen| seen == field) {
                fields.push(field.to_owned());
            }
        }
        if fields.is_empty() {
            return refused("name the fields: ?fields=addressees,expectations,returned_with");
        }
        if let Some(unknown) = fields.iter().find(|field| {
            !matches!(
                field.as_str(),
                "addressees" | "expectations" | "returned_with"
            )
        }) {
            let Some(shown) = python::repr(unknown) else {
                return Reply::NotOwned;
            };
            return refused(&format!(
                "no such field: {shown}; ask for any of addressees, expectations, returned_with"
            ));
        }
        let asked = TurnFieldsArgs {
            ids,
            fields,
            overlay: live.overlay.clone(),
        };
        return match read(
            context,
            &TurnFields {
                window: Some(&*context.window),
            },
            &asked,
            None,
        ) {
            Ok(mut read) => answer(read.rows.pop().unwrap().0),
            Err(OpError::NotOwned { .. }) => Reply::NotOwned,
            Err(error) => failed(error),
        };
    }
    let asked = TurnsViewArgs {
        turns: ids,
        overlay: live.overlay.clone(),
    };
    match read(context, &TurnsView { window: Some(&*context.window) }, &asked, None) {
        Ok(mut read) => answer_live(read.rows.pop().unwrap().0, &live),
        Err(error) => failed(error),
    }
}

fn thread_view(context: &Context, ask: &Ask) -> Reply {
    if Query::parse(&ask.query).is_none() {
        return Reply::NotOwned;
    }
    let Some(rest) = ask.path.strip_prefix("/api/conversations/") else {
        return Reply::NotOwned;
    };
    let Some((conversation, root)) = rest.split_once("/thread/") else {
        return Reply::NotOwned;
    };
    if !plain_id(conversation) || !plain_id(root) {
        return Reply::NotOwned;
    }
    let live = context.snapshots.for_read();
    let asked = ThreadViewArgs {
        conversation: conversation.into(),
        root: root.into(),
        overlay: live.overlay.clone(),
    };
    match read(context, &ThreadView { window: Some(&*context.window) }, &asked, None) {
        Ok(mut read) => answer_live(read.rows.pop().unwrap().0, &live),
        Err(error) => failed(error),
    }
}

fn decisions(context: &Context, ask: &Ask) -> Reply {
    decisions_reply(context, ask, false)
}

fn needs_you_decisions(context: &Context, ask: &Ask) -> Reply {
    if ask.path != "/fluid/api/needs-you/decisions" {
        return Reply::NotOwned;
    }
    decisions_reply(context, ask, true)
}

fn needs_you_about(context: &Context, ask: &Ask) -> Reply {
    if ask.path != "/fluid/api/needs-you/about" {
        return Reply::NotOwned;
    }
    let Some(query) = Query::parse(&ask.query) else {
        return Reply::NotOwned;
    };
    if query.first("items") == Some("1") {
        let live = context.snapshots.for_read();
        let asked = mentis_ops::needs_you::NeedsYouArgs {
            mode: mentis_ops::needs_you::NeedsYouMode::Items,
            views: context.needs_you.clone(),
            overlay: live.overlay.clone(),
        };
        let mut listed_read = match read(context, &mentis_ops::needs_you::NeedsYou, &asked, None) {
            Ok(done) => done,
            Err(error) => return super::r41::failed(error),
        };
        let mut listed = listed_read.rows.pop().expect("needs-you items row").0;
        let cursor = mentis_ops::window::reads::change_cursor(listed_read.as_of);
        listed.set("cursor", cursor);
        let asks: Vec<String> = listed
            .get("items")
            .and_then(Py::as_list)
            .into_iter()
            .flatten()
            .filter_map(|item| {
                let first_ask = item
                    .get("asks")
                    .and_then(Py::as_list)
                    .and_then(|asks| asks.first())
                    .and_then(Py::as_str)
                    .filter(|s| !s.is_empty());
                first_ask
                    .or_else(|| {
                        item.get("key")
                            .and_then(Py::as_str)
                            .filter(|s| !s.is_empty())
                    })
                    .map(str::to_owned)
            })
            .collect();
        let brain = match crate::front::brain::of(&context.brain, &*context.record) {
            Ok(brain) => brain,
            Err(_) => return Reply::Unavailable,
        };
        let mut scope = match context.record.read_scope(mentis_ops::ReadClass::Foreground) {
            Ok(scope) => scope,
            Err(mentis_record::RecordError::ScopeExpired) => return Reply::Busy,
            Err(_) => return Reply::Unavailable,
        };
        let about = match crate::inspect::about_rows(scope.as_mut(), &context.brain, &asks) {
            Ok(rows) => rows,
            Err(crate::artifacts::Stop::Forward(_)) => return Reply::NotOwned,
            Err(crate::artifacts::Stop::Write(_)) => return Reply::Unavailable,
        };
        listed.set("about", Py::List(about));
        listed.set("brain", brain);
        return answer_live(listed, &live);
    }

    let ids = match ids_named(query.first("ids"), "ids") {
        Ok(ids) => ids,
        Err(reply) => return reply,
    };
    let brain = match crate::front::brain::of(&context.brain, &*context.record) {
        Ok(brain) => brain,
        Err(_) => return Reply::Unavailable,
    };
    let mut scope = match context.record.read_scope(mentis_ops::ReadClass::Foreground) {
        Ok(scope) => scope,
        Err(mentis_record::RecordError::ScopeExpired) => return Reply::Busy,
        Err(_) => return Reply::Unavailable,
    };
    let as_of = scope.position();
    let about = match crate::inspect::about_rows(scope.as_mut(), &context.brain, &ids) {
        Ok(rows) => rows,
        Err(crate::artifacts::Stop::Forward(_)) => return Reply::NotOwned,
        Err(crate::artifacts::Stop::Write(_)) => return Reply::Unavailable,
    };
    let out = dict([
        ("about", Py::List(about)),
        ("limit", Py::int(64)),
        ("brain", brain),
        ("cursor", mentis_ops::window::reads::change_cursor(as_of)),
    ]);
    answer(out)
}

fn decisions_reply(context: &Context, ask: &Ask, with_brain: bool) -> Reply {
    let Some(query) = Query::parse(&ask.query) else {
        return Reply::NotOwned;
    };
    let (post, ids) = if query.first("ids").is_some() {
        match ids_named(query.first("ids"), "ids") {
            Ok(ids) => (None, ids),
            Err(reply) => return reply,
        }
    } else if let Some(post) = query.first("post") {
        (Some(post.to_owned()), Vec::new())
    } else {
        return super::query::bad_request("name the post: ?post=<id>, or ?ids=");
    };
    let live = context.snapshots.for_read();
    let asked = DecisionsViewArgs {
        post,
        ids,
        overlay: live.overlay.clone(),
    };
    match read(
        context,
        &DecisionsView {
            window: Some(&*context.window),
        },
        &asked,
        None,
    ) {
        Ok(mut read) => {
            let mut row = read.rows.pop().unwrap().0;
            if with_brain {
                let brain = match crate::front::brain::of(&context.brain, &*context.record) {
                    Ok(brain) => brain,
                    Err(_) => return Reply::Unavailable,
                };
                row.set("brain", brain);
            }
            row.set(
                "cursor",
                mentis_ops::window::reads::change_cursor(read.as_of),
            );
            answer_live(row, &live)
        }
        // `raise NotFound`, which `handle_get` words without the id.
        Err(OpError::NotFound { .. }) => Reply::Answer {
            status: 404,
            content_type: "application/json",
            body: dict([
                ("error", Py::str("no such Fluid surface")),
                ("path", Py::str(&ask.path)),
            ])
            .dumps()
            .into_bytes(),
        },
        Err(error) => failed(error),
    }
}

fn answer(row: Py) -> Reply {
    Reply::Answer {
        status: 200,
        content_type: "application/json",
        body: row.dumps().into_bytes(),
    }
}

/// An answer with a live half, marked with what that half was read from.
fn answer_live(mut row: Py, live: &LiveRead) -> Reply {
    marked(&mut row, Some(live));
    answer(row)
}

fn personas(context: &Context, ask: &Ask) -> Reply {
    if ask.path != "/api/personas" || Query::parse(&ask.query).is_none() {
        return Reply::NotOwned;
    }
    match read(context, &Personas, &(), None) {
        Ok(mut read) => answer(read.rows.pop().expect("personas answers one row").0),
        Err(error) => failed(error),
    }
}

fn conversation_governs(context: &Context, ask: &Ask) -> Reply {
    if Query::parse(&ask.query).is_none() {
        return Reply::NotOwned;
    }
    let Some(conversation) = ask
        .path
        .strip_prefix("/api/conversations/")
        .and_then(|rest| rest.strip_suffix("/governs"))
        .filter(|conversation| plain_id(conversation))
    else {
        return Reply::NotOwned;
    };
    match read(context, &ConversationGoverns, &conversation.to_owned(), None) {
        Ok(mut result) => answer(result.rows.pop().expect("governs answers one row").0),
        Err(error) => failed(error),
    }
}

fn conversation_fields(context: &Context, ask: &Ask) -> Reply {
    let Some(query) = Query::parse(&ask.query) else {
        return Reply::NotOwned;
    };
    let Some(rest) = ask.path.strip_prefix("/api/conversations/") else {
        return Reply::NotOwned;
    };
    if let Some(conversation) = rest.strip_suffix("/origin") {
        if !plain_id(conversation) {
            return Reply::NotOwned;
        }
        return match read(context, &ConversationOrigin, &conversation.to_owned(), None) {
            Ok(mut result) => answer(result.rows.pop().unwrap().0),
            Err(error) => failed(error),
        };
    }
    if let Some(conversation) = rest.strip_suffix("/instructions") {
        if !plain_id(conversation) {
            return Reply::NotOwned;
        }
        return match read(
            context,
            &ConversationInstructions,
            &conversation.to_owned(),
            None,
        ) {
            Ok(mut result) => answer(result.rows.pop().unwrap().0),
            Err(OpError::NotFound { .. }) => Reply::NotOwned,
            Err(error) => failed(error),
        };
    }
    if let Some(conversation) = rest.strip_suffix("/linked") {
        if !plain_id(conversation) {
            return Reply::NotOwned;
        }
        let live = context.snapshots.for_read();
        return match read(
            context,
            &ConversationLinked {
                window: Some(&context.window),
            },
            &ConversationLinkedArgs {
                conversation: conversation.to_owned(),
                overlay: live.overlay.clone(),
            },
            None,
        ) {
            Ok(mut result) => answer(result.rows.pop().unwrap().0),
            Err(OpError::NotFound { .. }) => Reply::NotOwned,
            Err(error) => failed(error),
        };
    }
    if let Some(conversation) = rest.strip_suffix("/owed") {
        if !plain_id(conversation) {
            return Reply::NotOwned;
        }
        let live = context.snapshots.for_read();
        return match read(
            context,
            &mentis_ops::conversation_live::ConversationOwed,
            &mentis_ops::conversation_live::ConversationOwedArgs {
                conversation: conversation.to_owned(),
                overlay: live.overlay.clone(),
            },
            None,
        ) {
            Ok(mut result) => answer(result.rows.pop().unwrap().0),
            Err(OpError::NotFound { .. }) => Reply::NotOwned,
            Err(error) => failed(error),
        };
    }
    for (suffix, field) in [
        ("/awaiting", ResponseField::Awaiting),
        ("/failures", ResponseField::Failures),
    ] {
        if let Some(conversation) = rest.strip_suffix(suffix) {
            if !plain_id(conversation) {
                return Reply::NotOwned;
            }
            return match read(
                context,
                &ConversationResponses,
                &ConversationResponsesArgs {
                    conversation: conversation.to_owned(),
                    field,
                },
                None,
            ) {
                Ok(mut result) => answer(result.rows.pop().unwrap().0),
                Err(OpError::NotFound { .. }) => Reply::NotOwned,
                Err(error) => failed(error),
            };
        }
    }
    if !plain_id(rest) {
        return Reply::NotOwned;
    }
    // M5's secondary read is asked before `fields`: the client sends `fields=name` beside it, so
    // that a request Rust forwards is Python's cheapest answer, one with no `secondary`.
    if query.first("window") == Some("secondary") {
        return match secondary_ids(&query) {
            Some(ids) => conversation_secondary(context, rest, ids),
            None => Reply::NotOwned,
        };
    }
    let Some(raw) = query.first("fields") else {
        // Python reads `fields` first, and answers anything else with its whole read.
        return match window_asked(&query) {
            Some((mode, size, replies, topic)) => {
                conversation_window(context, rest, mode, size, replies, topic)
            }
            // Without `window=` this is the whole read; a window this does not name is Python's.
            None if query.first("window").is_none() => conversation_whole(context, rest, &query),
            None => Reply::NotOwned,
        };
    };
    let fields: Vec<String> = raw
        .split(',')
        .map(python::strip)
        .filter(|x| !x.is_empty())
        .map(str::to_owned)
        .collect();
    if fields.is_empty() {
        return answer(dict([
            (
                "error",
                Py::str("name the fields: ?fields=name,about,participants,topics"),
            ),
            ("fields", Py::str(raw)),
        ]));
    }
    if let Some(unknown) = fields
        .iter()
        .find(|field| !matches!(field.as_str(), "name" | "about" | "participants" | "topics"))
    {
        let Some(shown) = python::repr(unknown) else {
            return Reply::NotOwned;
        };
        return answer(dict([
            (
                "error",
                Py::str(format!(
                    "no such field: {shown}; ask for any of name, about, participants, topics"
                )),
            ),
            ("fields", Py::str(raw)),
        ]));
    }
    let asked = ConversationFieldsArgs {
        conversation: rest.to_owned(),
        fields,
    };
    match read(context, &ConversationFields, &asked, None) {
        Ok(mut read) => answer(read.rows.pop().expect("fields answers one row").0),
        Err(OpError::NotFound { .. }) => answer(dict([
            ("error", Py::str(format!("not a conversation: '{rest}'"))),
            ("conversation", Py::str(rest)),
        ])),
        Err(error) => failed(error),
    }
}

/// A count of ASCII digits, as `_batch_asked` takes one, and no more than `most`.
fn count(raw: &str, least: usize, most: usize) -> Option<usize> {
    if raw.is_empty() || raw.len() > 6 || !raw.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    raw.parse().ok().filter(|n| (least..=most).contains(n))
}

/// `?window=` as `docs/rust/M5-conversation-window.md` reads it. `None` is anything else, which goes
/// on to Python's batch read; so is a Topic focus (`topic=`), which the window doesn't draw.
fn window_asked(query: &Query) -> Option<(Mode, usize, usize, Option<String>)> {
    let raw = query.first("window")?;
    // A Topic focus pages the Topic's Turns. A thread or ids read NAMES its Turns -- a thread is a
    // reply structure, not a Topic slice (Python's thread read is unfocused for that reason) -- so
    // the Topic changes nothing about them: it is read as a plain id and left out of the answer.
    let topic = match query.first("topic") {
        None => None,
        Some(topic) if plain_id(topic) => (!matches!(raw, "thread" | "ids")).then(|| topic.to_owned()),
        Some(_) => return None,
    };
    let replies = match query.first("replies") {
        None => conversation_window::DEFAULT_REPLIES,
        Some(raw) => count(raw, 0, conversation_window::MOST)?,
    };
    match raw {
        "thread" => {
            let root = query.first("root").filter(|root| plain_id(root))?;
            let skip = match query.first("skip") {
                None => 0,
                Some(raw) => count(raw, 0, 999_999)?,
            };
            Some((
                Mode::Thread {
                    root: root.to_owned(),
                    skip,
                },
                conversation_window::DEFAULT_SIZE,
                replies,
                None,
            ))
        }
        "ids" => {
            let mut ids: Vec<String> = Vec::new();
            for id in query.first("ids")?.split(',') {
                if !plain_id(id) {
                    return None;
                }
                if !ids.iter().any(|seen| seen == id) {
                    ids.push(id.to_owned());
                }
            }
            if ids.len() > conversation_window::MOST {
                return None;
            }
            Some((
                Mode::Ids(ids),
                conversation_window::DEFAULT_SIZE,
                replies,
                None,
            ))
        }
        size => {
            let size = count(size, 1, conversation_window::MOST)?;
            let at = |name| query.first(name).map(|raw| count(raw, 0, 999_999_999));
            let mode = match (at("before"), at("after"), at("around")) {
                (None, None, None) => Mode::Recent,
                (Some(n), None, None) => Mode::Before(n? as u64),
                (None, Some(n), None) => Mode::After(n? as u64),
                (None, None, Some(n)) => Mode::Around(n? as u64),
                _ => return None,
            };
            Some((mode, size, replies, topic))
        }
    }
}

/// `?window=secondary&ids=<turn>,...`: plain ids, each once, at most
/// [`conversation_secondary::MOST`]. Anything else is Python's.
fn secondary_ids(query: &Query) -> Option<Vec<String>> {
    let mut ids: Vec<String> = Vec::new();
    for id in query.first("ids")?.split(',') {
        if !plain_id(id) {
            return None;
        }
        if !ids.iter().any(|seen| seen == id) {
            ids.push(id.to_owned());
        }
    }
    (ids.len() <= conversation_secondary::MOST).then_some(ids)
}

/// M5's secondary read: its live half (`live_execution`) is the snapshot's, and says how old.
fn conversation_secondary(context: &Context, conversation: &str, ids: Vec<String>) -> Reply {
    let live = context.snapshots.for_read();
    let asked = ConversationSecondaryArgs {
        conversation: conversation.to_owned(),
        ids,
        overlay: live.overlay.clone(),
    };
    let op = ConversationSecondary {
        window: Some(&*context.window),
    };
    match read(context, &op, &asked, None) {
        Ok(mut read) => answer_live(
            read.rows
                .pop()
                .expect("the secondary read answers one row")
                .0,
            &live,
        ),
        Err(error) => failed(error),
    }
}

/// The whole read of a Conversation: Fluid's facts and flows.
fn conversation_whole(context: &Context, conversation: &str, query: &Query) -> Reply {
    let live = context.snapshots.for_read();
    let sent = |name: &str| query.first(name).map(str::to_owned);
    let asked = ConversationWholeArgs {
        conversation: conversation.to_owned(),
        topic: sent("topic"),
        batch: sent("batch"),
        before: sent("before"),
        after: sent("after"),
        around: sent("around"),
        overlay: live.overlay.clone(),
    };
    let op = ConversationWhole {
        window: Some(&context.window),
    };
    match read(context, &op, &asked, None) {
        Ok(mut read) => answer_live(read.rows.pop().expect("the whole read answers one row").0, &live),
        // Python's read of a Conversation it hasn't is its own to answer.
        Err(OpError::NotFound { .. }) => Reply::NotOwned,
        Err(error) => failed(error),
    }
}

fn conversation_window(
    context: &Context,
    conversation: &str,
    mode: Mode,
    size: usize,
    replies: usize,
    topic: Option<String>,
) -> Reply {
    let asked = ConversationWindowArgs {
        conversation: conversation.to_owned(),
        mode,
        size,
        replies,
        topic,
    };
    match read(context, &ConversationWindow, &asked, None) {
        // The scope has gone: what stands behind its artifacts is hashed now, with none held.
        Ok(mut read) => answer(
            read.rows
                .pop()
                .expect("the window answers one row")
                .0
                .finish(&context.window),
        ),
        // Python's read of a Conversation it hasn't is its own to answer.
        Err(OpError::NotFound { .. }) => Reply::NotOwned,
        Err(error) => failed(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn running_out_of_time_is_busy_and_nothing_forwards() {
        use mentis_ops::RecordError;
        for gave_up in [
            OpError::Record(RecordError::ScopeExpired),
            OpError::Busy {
                why: "turns-view ran past its deadline".into(),
            },
        ] {
            assert_eq!(failed(gave_up), Reply::Busy);
        }
        assert!(matches!(
            failed(OpError::Record(RecordError::Sqlite {
                detail: "disk".into()
            })),
            Reply::Answer { status: 500, .. }
        ));
    }

    #[test]
    fn a_window_is_read_only_in_the_forms_the_contract_names() {
        let asked = |q: &str| window_asked(&Query::parse(q).unwrap());
        assert_eq!(asked("window=20"), Some((Mode::Recent, 20, 20, None)));
        assert_eq!(
            asked("window=5&before=40&replies=0"),
            Some((Mode::Before(40), 5, 0, None))
        );
        assert_eq!(
            asked("window=8&around=7"),
            Some((Mode::Around(7), 8, 20, None))
        );
        assert_eq!(
            asked("window=20&topic=ent-9&before=12"),
            Some((Mode::Before(12), 20, 20, Some("ent-9".into())))
        );
        assert_eq!(
            asked("window=thread&root=ent-1&skip=20&replies=10"),
            Some((
                Mode::Thread {
                    root: "ent-1".into(),
                    skip: 20
                },
                20,
                10,
                None
            ))
        );
        assert_eq!(
            asked("window=ids&ids=ent-1,ent-2,ent-1"),
            Some((
                Mode::Ids(vec!["ent-1".into(), "ent-2".into()]),
                20,
                20,
                None
            ))
        );
        // A Topic beside a thread or ids read changes nothing about the Turns they name.
        assert_eq!(
            asked("window=thread&root=ent-1&topic=ent-9"),
            asked("window=thread&root=ent-1")
        );
        assert_eq!(
            asked("window=ids&ids=ent-1,ent-2&topic=ent-9"),
            asked("window=ids&ids=ent-1,ent-2")
        );
        assert!(asked("window=ids&ids=ent-1&topic=ent-9").is_some());
        for python in [
            "batch=30",
            "window=0",
            "window=65",
            "window=%C2%B2",
            "window=20&before=3&after=4",
            "window=20&replies=65",
            "window=20&topic=a/b",
            "window=thread&root=ent-1&topic=a/b",
            "window=ids&ids=ent-1&topic=a/b",
            "window=20&before=x",
            "window=thread",
            "window=ids&ids=a/b",
        ] {
            assert_eq!(asked(python), None, "{python}");
        }
    }

    #[test]
    fn a_secondary_read_names_plain_ids_and_no_more_than_it_answers() {
        let ids = |q: &str| secondary_ids(&Query::parse(q).unwrap());
        assert_eq!(
            ids("window=secondary&ids=ent-1,ent-2,ent-1"),
            Some(vec!["ent-1".into(), "ent-2".into()])
        );
        let many: Vec<String> = (0..65).map(|n| format!("ent-{n}")).collect();
        assert_eq!(
            ids(&format!("window=secondary&ids={}", many.join(","))),
            None
        );
        assert_eq!(ids("window=secondary&ids=a/b"), None);
        assert_eq!(ids("window=secondary&ids=a,,b"), None);
        assert_eq!(ids("window=secondary"), None);
    }

    #[test]
    fn only_a_segment_python_reads_as_itself_is_read_here() {
        assert!(plain_id("ent-0123abc_d"));
        for odd in ["", "ent%2D1", "a b", "a;b", "caf\u{e9}", "a/b", "a.b"] {
            assert!(!plain_id(odd), "{odd:?}");
        }
    }
}
