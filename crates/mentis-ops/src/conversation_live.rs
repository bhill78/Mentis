//! The record-only pieces of the legacy full Conversation form. Each has its own read so a client
//! pays only for the piece it asks for; none folds the Conversation's Turns or unrelated history.

use std::collections::{HashMap, HashSet};

use mentis_record::{Flow, Id, Param, ReadScope};

use crate::conversation_secondary::{TurnFields, TurnFieldsArgs};
use crate::expectation_states::{ExpectationState, ExpectationStates, ExpectationStatesArgs};
use crate::overlay::{Overlay, execution_refs};
use crate::pyjson::{Py, dict, float_repr, loads};
use crate::stored::python_says;
use crate::views::ViewRow;
use crate::vocabulary::{Ground, KindDefinition, Vocabulary};
use crate::window::Window;
use crate::window::reads::{self, CONVERSATION};
use crate::{Budget, OpError, ReadAnswer, ReadOp, ReadRequest};

const SCOPED_TO: &str = "scoped-to";
const KIND: &str = "SELECT family,def_name,link_relation FROM entry WHERE id=?1";
const MATERIAL: &str = "SELECT id,def_name,body FROM entry \
    WHERE +family='entry' AND link_relation IS NULL \
      AND id IN (SELECT value FROM json_each(?1)) ORDER BY seq";
const LINKED_TURNS: &str = "SELECT id,body,attributed_to,written_by,recorded_at FROM entry \
    WHERE +family='entry' AND +def_name='contribution' AND link_relation IS NULL \
      AND id IN (SELECT value FROM json_each(?1)) ORDER BY seq";
const CONVERSATION_TURNS: &str = "SELECT DISTINCT e.id FROM entry l JOIN entry e ON e.id=l.link_from \
    WHERE l.link_relation='in-conversation' AND l.link_to=?1 AND e.family='entry' \
      AND e.def_name='contribution' AND e.link_relation IS NULL ORDER BY e.recorded_at,e.seq";
const CONVERSATION_EXPECTATIONS: &str = "SELECT id FROM operational \
    WHERE conversation=?1 AND +act='expectation-recorded' ORDER BY seq";

#[derive(Clone, Debug)]
pub struct ConversationOwedArgs {
    pub conversation: String,
    pub overlay: Overlay,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct ConversationOwed;

impl ReadOp for ConversationOwed {
    type Args = ConversationOwedArgs;
    type Row = ViewRow;
    const NAME: &'static str = "conversation-owed";
    // Conversation and expectation selection; the eight-statement batched state; reply ancestry;
    // aliases. Every statement is set-based and scoped to this Conversation's named rows.
    const BUDGET: Budget = Budget { statements: 16 };

    fn read(
        &self,
        scope: &mut dyn ReadScope,
        request: &ReadRequest<Self::Args>,
    ) -> Result<ReadAnswer<Self::Row>, OpError> {
        let conversation = request.args.conversation.as_str();
        require_conversation(scope, conversation)?;

        let mut ids = Vec::new();
        scope.query(
            CONVERSATION_EXPECTATIONS,
            &[Param::Text(conversation)],
            &mut |row| {
                ids.push(reads::text(row, 0)?.unwrap_or_default());
                Ok(Flow::Continue)
            },
        )?;
        let states = ExpectationStates
            .read(
                scope,
                &ReadRequest {
                    args: ExpectationStatesArgs { ids },
                    cursor: None,
                    limit: None,
                    deadline: request.deadline,
                },
            )?
            .rows;
        let open: Vec<&ExpectationState> = states
            .iter()
            .filter(|state| !state.response_present)
            .collect();

        let mut turns = Vec::new();
        scope.query(
            CONVERSATION_TURNS,
            &[Param::Text(conversation)],
            &mut |row| {
                turns.push(reads::text(row, 0)?.unwrap_or_default());
                Ok(Flow::Continue)
            },
        )?;
        let mut chain_ids = turns.clone();
        chain_ids.extend(open.iter().filter_map(|state| state.turn.clone()));
        chain_ids.sort();
        chain_ids.dedup();
        let named: Vec<&str> = chain_ids.iter().map(String::as_str).collect();
        let mut chain = HashMap::new();
        for link in reads::links_from(scope, reads::REPLIES_TO, &named)? {
            chain.entry(link.from).or_insert(link.to);
        }
        let order: HashMap<&str, usize> = turns
            .iter()
            .enumerate()
            .map(|(at, id)| (id.as_str(), at))
            .collect();
        let here: std::collections::HashSet<&str> = order.keys().copied().collect();

        let mut people = Vec::new();
        for state in &open {
            people.extend(state.requested_by.clone());
            people.extend(state.expected_of.clone());
        }
        people.sort();
        people.dedup();
        let names = crate::views::aliases(scope, &people)?;

        let mut owed = Vec::with_capacity(open.len());
        for state in open {
            let turn = state.turn.as_deref().unwrap_or_default();
            let root = thread_root(turn, &chain, &order, &here);
            let path = ancestry(turn, &chain, &here);
            let live = execution_refs(&request.args.overlay, state, scope)?;
            let mut row = expectation_state_py(state, live, false)?;
            row.set("root", Py::str(root));
            row.set("path", Py::List(path.into_iter().map(Py::str).collect()));
            row.set(
                "requested_by_alias",
                Py::opt_str(
                    state
                        .requested_by
                        .as_deref()
                        .map(|id| names.get(id).map_or(id, String::as_str)),
                ),
            );
            row.set(
                "expected_of_alias",
                Py::opt_str(
                    state
                        .expected_of
                        .as_deref()
                        .map(|id| names.get(id).map_or(id, String::as_str)),
                ),
            );
            owed.push(row);
        }
        Ok(ReadAnswer {
            rows: vec![ViewRow(dict([
                ("conversation", Py::str(conversation)),
                ("owed", Py::List(owed)),
            ]))],
            as_of: scope.position(),
            more: None,
            not_searched: vec![],
        })
    }
}

fn serde_py<T: serde::Serialize>(value: &T) -> Result<Py, OpError> {
    loads(&serde_json::to_string(value).map_err(|_| python_says("a value this cannot encode"))?)
        .ok_or_else(|| python_says("a value this cannot encode"))
}

fn stored_py(value: &crate::stored::Stored) -> Result<Py, OpError> {
    loads(value.text()).ok_or_else(|| python_says("an expectation value this cannot read"))
}

/// `expectation_state` in Python's insertion order, with `live` as its `live_execution`.
/// `latest` keeps `latest_activity`, which a Conversation's `owed` rows leave out.
pub(crate) fn expectation_state_py(
    state: &ExpectationState,
    live: Vec<String>,
    latest: bool,
) -> Result<Py, OpError> {
    let mut row = dict([
        ("expectation", Py::str(&state.expectation)),
        ("turn", Py::opt_str(state.turn.as_deref())),
        ("conversation", Py::opt_str(state.conversation.as_deref())),
        ("expects", stored_py(&state.expects)?),
        (
            "requires",
            Py::List(
                state
                    .requires
                    .iter()
                    .map(stored_py)
                    .collect::<Result<_, _>>()?,
            ),
        ),
        ("options", stored_py(&state.options)?),
        (
            "material",
            Py::List(
                state
                    .material
                    .iter()
                    .map(stored_py)
                    .collect::<Result<_, _>>()?,
            ),
        ),
    ]);
    if let Some(fields) = &state.presentation_fields
        && let Py::Dict(items) = serde_py(fields)?
    {
        for (key, value) in items {
            row.set(&key, value);
        }
    }
    for (key, value) in [
        ("because", Py::opt_str(state.because.as_deref())),
        ("recorded_by", Py::opt_str(state.recorded_by.as_deref())),
        ("requested_by", Py::opt_str(state.requested_by.as_deref())),
        ("expected_of", Py::opt_str(state.expected_of.as_deref())),
        ("assigned", serde_py(&state.assigned)?),
        ("unassigned", Py::Bool(state.unassigned)),
        ("response_present", Py::Bool(state.response_present)),
        ("satisfied_by", serde_py(&state.satisfied_by)?),
        ("withdrawn", serde_py(&state.withdrawn)?),
        ("lapsed", serde_py(&state.lapsed)?),
        (
            "replies_from_expected",
            serde_py(&state.replies_from_expected)?,
        ),
        ("live_execution", serde_py(&live)?),
        ("failures", serde_py(&state.failures)?),
        ("delegations", serde_py(&state.delegations)?),
    ] {
        row.set(key, value);
    }
    if latest {
        row.set("latest_activity", serde_py(&state.latest_activity)?);
    }
    if let Some(input) = &state.input {
        row.set("input", serde_py(input)?);
    }
    if let Some(form) = &state.form {
        row.set("form", stored_py(form)?);
        row.set(
            "index",
            stored_py(
                state
                    .index
                    .as_ref()
                    .ok_or_else(|| python_says("a form with no index"))?,
            )?,
        );
        row.set(
            "question",
            stored_py(
                state
                    .question
                    .as_ref()
                    .ok_or_else(|| python_says("a form with no question"))?,
            )?,
        );
        row.set("answer", serde_py(&state.answer)?);
    }
    Ok(row)
}

fn thread_root<'a>(
    turn: &'a str,
    chain: &'a HashMap<String, String>,
    order: &HashMap<&str, usize>,
    here: &std::collections::HashSet<&str>,
) -> &'a str {
    let mut seen = std::collections::HashSet::new();
    let mut up = turn;
    loop {
        let Some(next) = chain.get(up).map(String::as_str) else {
            return up;
        };
        if !here.contains(next) {
            return up;
        }
        if seen.contains(next) || next == turn {
            let mut ring: Vec<&str> = seen.into_iter().collect();
            ring.extend([up, next]);
            ring.sort_by_key(|id| (order.get(id).copied().unwrap_or(0), *id));
            return ring[0];
        }
        seen.insert(up);
        up = next;
    }
}

fn ancestry<'a>(
    turn: &'a str,
    chain: &'a HashMap<String, String>,
    here: &std::collections::HashSet<&str>,
) -> Vec<&'a str> {
    let mut out = vec![turn];
    let mut seen = std::collections::HashSet::from([turn]);
    let mut up = chain.get(turn).map(String::as_str);
    while let Some(id) = up.filter(|id| here.contains(id) && !seen.contains(id)) {
        out.push(id);
        seen.insert(id);
        up = chain.get(id).map(String::as_str);
    }
    out.reverse();
    out
}

#[derive(Clone, Copy, Debug, Default)]
pub struct ConversationInstructions;

#[derive(Clone, Copy, Debug)]
pub enum ResponseField {
    Awaiting,
    Failures,
}

#[derive(Clone, Debug)]
pub struct ConversationResponsesArgs {
    pub conversation: String,
    pub field: ResponseField,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct ConversationResponses;

impl ReadOp for ConversationResponses {
    type Args = ConversationResponsesArgs;
    type Row = ViewRow;
    const NAME: &'static str = "conversation-responses";
    const BUDGET: Budget = Budget { statements: 50 };

    fn read(
        &self,
        scope: &mut dyn ReadScope,
        request: &ReadRequest<Self::Args>,
    ) -> Result<ReadAnswer<Self::Row>, OpError> {
        let conversation = request.args.conversation.as_str();
        let [awaiting, failures] = response_rows(scope, conversation)?;
        let rows = match request.args.field {
            ResponseField::Awaiting => awaiting,
            ResponseField::Failures => failures,
        };
        let field = match request.args.field {
            ResponseField::Awaiting => "awaiting",
            ResponseField::Failures => "failures",
        };
        Ok(ReadAnswer {
            rows: vec![ViewRow(dict([
                ("conversation", Py::str(conversation)),
                (field, Py::List(rows)),
            ]))],
            as_of: scope.position(),
            more: None,
            not_searched: vec![],
        })
    }
}

/// Both of [`ConversationResponses`]' lists, `awaiting` and `failures`, from one read of the
/// Turns' addressees.
pub(crate) fn response_rows(
    scope: &mut dyn ReadScope,
    conversation: &str,
) -> Result<[Vec<Py>; 2], OpError> {
    require_conversation(scope, conversation)?;
    let mut ids = Vec::new();
    scope.query(
        CONVERSATION_TURNS,
        &[Param::Text(conversation)],
        &mut |row| {
            ids.push(reads::text(row, 0)?.unwrap_or_default());
            Ok(Flow::Continue)
        },
    )?;
    let mut statuses = crate::conversation_secondary::original_addressee_status(scope, &ids)?;
    let mut awaiting = Vec::new();
    let mut failures = Vec::new();
    for id in ids {
        let Some(Py::List(people)) = statuses.remove(&id) else {
            continue;
        };
        for person in people {
            let responded = person.get("responded").is_some_and(Py::truthy);
            let failed = person.get("failed").is_some_and(Py::truthy);
            let who = person
                .get("participant")
                .and_then(Py::as_str)
                .unwrap_or_default();
            let alias = person.get("alias").and_then(Py::as_str).unwrap_or(who);
            let delivered = person.get("delivered").is_some_and(Py::truthy);
            if !responded && !failed {
                awaiting.push(dict([
                    ("what", Py::str("awaiting response")),
                    ("conversation", Py::str(conversation)),
                    ("contribution", Py::str(&id)),
                    ("participant", Py::str(who)),
                    (
                        "detail",
                        Py::str(format!(
                            "{alias} was addressed and has not replied; delivered={}",
                            if delivered { "True" } else { "False" }
                        )),
                    ),
                    ("delivered", Py::Bool(delivered)),
                ]));
            }
            if failed {
                failures.push(dict([
                    ("what", Py::str("delivery failed")),
                    ("conversation", Py::str(conversation)),
                    ("contribution", Py::str(&id)),
                    ("participant", Py::str(who)),
                    (
                        "detail",
                        Py::str(format!("delivery to {alias} was observed to fail")),
                    ),
                ]));
            }
        }
    }
    Ok([awaiting, failures])
}

#[derive(Clone, Debug)]
pub struct ConversationLinkedArgs {
    pub conversation: String,
    pub overlay: Overlay,
}

#[derive(Clone, Copy, Default)]
pub struct ConversationLinked<'w> {
    pub window: Option<&'w Window>,
}

impl ReadOp for ConversationLinked<'_> {
    type Args = ConversationLinkedArgs;
    type Row = ViewRow;
    const NAME: &'static str = "conversation-linked";
    // Plain linked Turns, at most 64, are read in sets. Any other shape is read one Turn view at a
    // time, as Python does, up to [`MOST_LINKED`]. Neither reads unrelated history.
    const BUDGET: Budget = Budget {
        statements: 120 + MOST_LINKED as u32 * 600,
    };

    fn read(
        &self,
        scope: &mut dyn ReadScope,
        request: &ReadRequest<Self::Args>,
    ) -> Result<ReadAnswer<Self::Row>, OpError> {
        match self.plain(scope, request) {
            Err(OpError::NotOwned { .. }) => self.each(scope, &request.args, None),
            answered => answered,
        }
    }
}

/// The most linked Turns one read renders; more forwards.
const MOST_LINKED: usize = 512;

/// `view["linked"]`: where a linked Turn lives, and who linked it here.
fn linked_from(
    link: &reads::Link,
    home: &str,
    home_names: &HashMap<String, String>,
    linker_names: &HashMap<String, String>,
) -> Py {
    let by = link.attributed_to.as_deref();
    dict([
        ("link", Py::str(&link.id)),
        ("home", Py::str(home)),
        (
            "home_name",
            Py::str(home_names.get(home).map_or(home, String::as_str)),
        ),
        ("by", Py::opt_str(by)),
        (
            "by_alias",
            Py::opt_str(by.map(|id| linker_names.get(id).map_or(id, String::as_str))),
        ),
        ("at", link.recorded_at.clone()),
    ])
}

impl ConversationLinked<'_> {
    /// The piece as a Topic in force draws it: only the linked Turns in `wanted`, with
    /// `linked_total` still counting every link.
    pub(crate) fn within(
        &self,
        scope: &mut dyn ReadScope,
        args: &ConversationLinkedArgs,
        wanted: &HashSet<String>,
    ) -> Result<ViewRow, OpError> {
        self.each(scope, args, Some(wanted))?
            .rows
            .pop()
            .ok_or_else(|| python_says("a linked piece with no answer"))
    }

    /// `[_linked_view(st, x, cid) for x in links_here]`: each Turn's whole view, placed here.
    fn each(
        &self,
        scope: &mut dyn ReadScope,
        args: &ConversationLinkedArgs,
        wanted: Option<&HashSet<String>>,
    ) -> Result<ReadAnswer<ViewRow>, OpError> {
        let conversation = args.conversation.as_str();
        require_conversation(scope, conversation)?;
        let links = reads::links_to(scope, reads::LINKED_INTO, &[conversation])?;
        let links = reads::in_force(scope, links)?;
        let linked_total = links.len();
        let links: Vec<reads::Link> = links
            .into_iter()
            .filter(|link| wanted.is_none_or(|wanted| wanted.contains(&link.from)))
            .collect();
        if links.len() > MOST_LINKED {
            return Err(python_says("a Conversation with more than 512 linked Turns"));
        }
        let named: Vec<&str> = links.iter().map(|link| link.from.as_str()).collect();
        let homes = reads::homes_of(scope, &named)?;
        let home_ids: Vec<&str> = homes.values().map(String::as_str).collect();
        let home_names = reads::names_of(scope, &home_ids)?;
        let linker_ids: Vec<Id> = links
            .iter()
            .filter_map(|link| link.attributed_to.clone().map(Id))
            .collect();
        let linker_names = crate::lists::aliases_of(scope, &linker_ids)?;
        let mut shown = Vec::with_capacity(links.len());
        for link in &links {
            let home = homes
                .get(&link.from)
                .ok_or_else(|| python_says("a linked entry that is in no Conversation"))?;
            let mut view = crate::views::turn_shown_in(
                scope,
                &link.from,
                &args.overlay,
                conversation,
                self.window,
            )?;
            view.set("linked", linked_from(link, home, &home_names, &linker_names));
            shown.push(view);
        }
        Ok(ReadAnswer {
            rows: vec![ViewRow(dict([
                ("conversation", Py::str(conversation)),
                ("linked", Py::List(shown)),
                ("linked_total", Py::int(linked_total)),
            ]))],
            as_of: scope.position(),
            more: None,
            not_searched: vec![],
        })
    }

    /// The set-read path: plain current text Turns, nothing filed, replied or asked.
    fn plain(
        &self,
        scope: &mut dyn ReadScope,
        request: &ReadRequest<ConversationLinkedArgs>,
    ) -> Result<ReadAnswer<ViewRow>, OpError> {
        let conversation = request.args.conversation.as_str();
        require_conversation(scope, conversation)?;
        let links = reads::links_to(scope, reads::LINKED_INTO, &[conversation])?;
        let links = reads::in_force(scope, links)?;
        if links.len() > 64 {
            return Err(python_says("a Conversation with more than 64 linked Turns"));
        }
        let linked_total = links.len();
        let ids: Vec<String> = links.iter().map(|link| link.from.clone()).collect();
        let named: Vec<&str> = ids.iter().map(String::as_str).collect();
        let homes = reads::homes_of(scope, &named)?;
        if homes.len() != links.len() {
            return Err(python_says(
                "a linked entry that is not a Turn in a Conversation",
            ));
        }
        let home_ids: Vec<&str> = links
            .iter()
            .filter_map(|link| homes.get(&link.from).map(String::as_str))
            .collect();
        let home_names = reads::names_of(scope, &home_ids)?;
        let linker_ids: Vec<Id> = links
            .iter()
            .filter_map(|link| link.attributed_to.clone().map(Id))
            .collect();
        let linker_names = crate::lists::aliases_of(scope, &linker_ids)?;

        struct Entry {
            parts: Vec<Py>,
            author: Option<String>,
            written_by: Option<String>,
            at: Py,
        }
        let asked = mentis_rules::id_list(named.iter().copied());
        let mut entries = HashMap::new();
        scope.query(LINKED_TURNS, &[Param::Text(&asked)], &mut |row| {
            let id = reads::text(row, 0)?.unwrap_or_default();
            let body = reads::text(row, 1)?.as_deref().and_then(loads);
            let parts = match body.as_ref().and_then(|body| body.get("parts")) {
                Some(Py::List(parts))
                    if parts
                        .iter()
                        .all(|part| part.get("type").and_then(Py::as_str) == Some("text")) =>
                {
                    parts.clone()
                }
                _ => return Ok(Flow::Continue),
            };
            entries.insert(
                id,
                Entry {
                    parts,
                    author: reads::text(row, 2)?,
                    written_by: reads::text(row, 3)?,
                    at: reads::number(row, 4)?,
                },
            );
            Ok(Flow::Continue)
        })?;
        if entries.len() != ids.len() {
            return Err(python_says("a linked Turn body this cannot render exactly"));
        }

        // These richer shapes keep Python's complete current rendering until their shared batch
        // readers move. None is guessed or silently omitted.
        if !reads::links_from(scope, reads::ABOUT_TOPIC, &named)?.is_empty()
            || !reads::links_from(scope, reads::REPLIES_TO, &named)?.is_empty()
            || !reads::links_to(scope, "anchors-in", &named)?.is_empty()
        {
            return Err(python_says(
                "a linked Turn with a filing, parent, or anchor",
            ));
        }
        let replies = reads::links_to(scope, reads::REPLIES_TO, &named)?;
        let mut replies_of: HashMap<String, Vec<String>> = HashMap::new();
        for reply in replies {
            replies_of.entry(reply.to).or_default().push(reply.from);
        }
        let linked_into = reads::links_from(scope, reads::LINKED_INTO, &named)?;
        let linked_into = reads::in_force(scope, linked_into)?;
        let mut linked_of: HashMap<String, Vec<String>> = HashMap::new();
        for membership in linked_into {
            linked_of
                .entry(membership.from)
                .or_default()
                .push(membership.to);
        }
        let numbers = reads::numbers_of(scope, &homes)?;
        let author_ids: Vec<Id> = entries
            .values()
            .filter_map(|entry| entry.author.clone().map(Id))
            .collect();
        let author_names = crate::lists::aliases_of(scope, &author_ids)?;
        let acts = crate::conversation_secondary::turn_acts(scope, &ids)?;
        if acts.values().flatten().any(|act| {
            matches!(
                act.act.as_deref(),
                Some("result-recovered" | "work-discovered" | "expectation-recorded")
            )
        }) {
            return Err(python_says(
                "a linked Turn with recovery, discovered work, or an ask",
            ));
        }
        let work = crate::window::classify::classify(scope, &named)?;
        let secondary = TurnFields {
            window: self.window,
        }
        .read(
            scope,
            &ReadRequest {
                args: TurnFieldsArgs {
                    ids: ids.clone(),
                    fields: vec![
                        "addressees".to_owned(),
                        "expectations".to_owned(),
                        "returned_with".to_owned(),
                    ],
                    overlay: request.args.overlay.clone(),
                },
                cursor: None,
                limit: None,
                deadline: request.deadline,
            },
        )?;
        let mut secondary_of = HashMap::new();
        if let Some(Py::List(rows)) = secondary.rows[0].0.get("turns") {
            for row in rows {
                if let (Some(id), Some(turn)) =
                    (row.get("id").and_then(Py::as_str), row.get("turn").cloned())
                {
                    secondary_of.insert(id.to_owned(), turn);
                }
            }
        }
        if secondary_of.len() != ids.len()
            || secondary_of.values().any(|turn| {
                turn.get("expectations")
                    .and_then(Py::as_list)
                    .is_some_and(|items| !items.is_empty())
            })
        {
            return Err(python_says(
                "a linked Turn secondary view this cannot render exactly",
            ));
        }

        let mut shown = Vec::with_capacity(links.len());
        for link in links {
            let home = homes
                .get(&link.from)
                .ok_or_else(|| python_says("a linked Turn with no home"))?;
            let entry = &entries[&link.from];
            let turn_acts = acts.get(&link.from).map_or(&[][..], Vec::as_slice);
            let ran = turn_acts.iter().rfind(|act| {
                act.execution.as_deref().is_some_and(|id| !id.is_empty())
                    && !act.is("execution-started")
                    && act.conversation.as_deref() == Some(conversation)
            });
            let secondary = &secondary_of[&link.from];
            let mut view = dict([
                ("id", Py::str(&link.from)),
                (
                    "number",
                    numbers.get(&link.from).copied().map_or(Py::None, Py::int),
                ),
                ("parts", Py::List(entry.parts.clone())),
                ("anchors", Py::List(vec![])),
                (
                    "returned_with",
                    secondary
                        .get("returned_with")
                        .cloned()
                        .unwrap_or(Py::List(vec![])),
                ),
                ("recovered", Py::None),
                (
                    "execution",
                    Py::opt_str(ran.and_then(|act| act.execution.as_deref())),
                ),
                (
                    "runtime",
                    Py::opt_str(ran.and_then(|act| act.runtime.as_deref())),
                ),
                ("author", Py::opt_str(entry.author.as_deref())),
                (
                    "author_alias",
                    Py::opt_str(
                        entry
                            .author
                            .as_deref()
                            .map(|id| author_names.get(id).map_or(id, String::as_str)),
                    ),
                ),
                ("written_by", Py::opt_str(entry.written_by.as_deref())),
                ("at", entry.at.clone()),
                (
                    "addressees",
                    secondary
                        .get("addressees")
                        .cloned()
                        .unwrap_or(Py::List(vec![])),
                ),
                ("topics", Py::List(vec![])),
                (
                    "linked_into",
                    Py::List(
                        linked_of
                            .remove(&link.from)
                            .unwrap_or_default()
                            .into_iter()
                            .map(Py::str)
                            .collect(),
                    ),
                ),
                ("answering", Py::None),
                (
                    "replies",
                    Py::List(
                        replies_of
                            .remove(&link.from)
                            .unwrap_or_default()
                            .into_iter()
                            .map(Py::str)
                            .collect(),
                    ),
                ),
                ("chose", crate::views::chose_of(turn_acts)?),
                (
                    "expectations",
                    secondary
                        .get("expectations")
                        .cloned()
                        .unwrap_or(Py::List(vec![])),
                ),
                ("decision_forms", Py::List(vec![])),
                ("operational_acts", Py::int(turn_acts.len())),
                ("discovered_under", Py::None),
                (
                    "agent_work",
                    work.get(&link.from).cloned().unwrap_or(Py::None),
                ),
                ("revision", Py::None),
                ("deleted", Py::None),
            ]);
            view.set("linked", linked_from(&link, home, &home_names, &linker_names));
            shown.push(view);
        }
        Ok(ReadAnswer {
            rows: vec![ViewRow(dict([
                ("conversation", Py::str(conversation)),
                ("linked", Py::List(shown)),
                ("linked_total", Py::int(linked_total)),
            ]))],
            as_of: scope.position(),
            more: None,
            not_searched: vec![],
        })
    }
}

impl ReadOp for ConversationInstructions {
    type Args = String;
    type Row = ViewRow;
    const NAME: &'static str = "conversation-instructions";
    // Kind; placements; their two-statement standing check; material; current vocabulary.
    const BUDGET: Budget = Budget { statements: 6 };

    fn read(
        &self,
        scope: &mut dyn ReadScope,
        request: &ReadRequest<Self::Args>,
    ) -> Result<ReadAnswer<Self::Row>, OpError> {
        let conversation = request.args.as_str();
        require_conversation(scope, conversation)?;
        let placed = reads::links_to(scope, SCOPED_TO, &[conversation])?;
        let placed = reads::in_force(scope, placed)?;
        let mut ids = Vec::with_capacity(placed.len());
        for link in placed {
            if !ids.contains(&link.from) {
                ids.push(link.from);
            }
        }
        let entries = material(scope, &ids)?;
        let kinds = Vocabulary::read(scope)?.kinds()?;
        let mut instructions = Vec::new();
        for entry in entries {
            let Some(definition) = entry.kind.as_deref().and_then(|kind| kinds.get(kind)) else {
                continue;
            };
            if definition.ground()? != Ground::DirectsWork {
                continue;
            }
            let body = loads(&entry.body)
                .filter(Py::is_dict)
                .ok_or_else(|| python_says("procedural material whose body this cannot read"))?;
            instructions.push(dict([
                ("id", Py::str(entry.id)),
                ("kind", Py::opt_str(entry.kind.as_deref())),
                ("text", Py::str(content_of(&body, definition)?)),
                ("about", body.get("about").cloned().unwrap_or(Py::None)),
            ]));
        }
        Ok(ReadAnswer {
            rows: vec![ViewRow(dict([
                ("conversation", Py::str(conversation)),
                ("instructions", Py::List(instructions)),
            ]))],
            as_of: scope.position(),
            more: None,
            not_searched: vec![],
        })
    }
}

fn require_conversation(scope: &mut dyn ReadScope, id: &str) -> Result<(), OpError> {
    let mut conversation = false;
    scope.query(KIND, &[Param::Text(id)], &mut |row| {
        conversation = reads::text(row, 0)?.as_deref() == Some("entry")
            && reads::text(row, 1)?.as_deref() == Some(CONVERSATION)
            && reads::text(row, 2)?.is_none();
        Ok(Flow::Stop)
    })?;
    if conversation {
        Ok(())
    } else {
        Err(OpError::NotFound {
            what: id.to_owned(),
        })
    }
}

struct Material {
    id: String,
    kind: Option<String>,
    body: String,
}

fn material(scope: &mut dyn ReadScope, ids: &[String]) -> Result<Vec<Material>, OpError> {
    if ids.is_empty() {
        return Ok(vec![]);
    }
    let asked = mentis_rules::id_list(ids.iter().map(String::as_str));
    let mut out = Vec::with_capacity(ids.len());
    scope.query(MATERIAL, &[Param::Text(&asked)], &mut |row| {
        out.push(Material {
            id: reads::text(row, 0)?.unwrap_or_default(),
            kind: reads::text(row, 1)?,
            body: reads::text(row, 2)?.unwrap_or_default(),
        });
        Ok(Flow::Continue)
    })?;
    Ok(out)
}

/// `conversation.content_of`, for the ordinary JSON values whose Python spelling is exact here.
/// Anything richer forwards the whole read rather than changing words that direct work.
pub(crate) fn content_of(body: &Py, definition: &KindDefinition) -> Result<String, OpError> {
    let principal = ["text", "behaviour"]
        .into_iter()
        .find_map(|name| body.get(name).filter(|value| value.truthy()))
        .map(python_scalar)
        .transpose()?
        .unwrap_or_default();
    let fields = definition.fields.items_or_none()?;
    if fields.is_empty() {
        return Ok(principal);
    }
    let form = loads(definition.form.text()).unwrap_or(Py::None);
    let mut out = if principal.is_empty() {
        Vec::new()
    } else {
        vec![principal]
    };
    for field in fields {
        let name = field
            .string()?
            .ok_or_else(|| python_says("a procedural field whose name is not text"))?;
        if matches!(name.as_str(), "text" | "behaviour" | "name" | "about") {
            continue;
        }
        let Some(value) = body.get(&name).filter(|value| said_by_content_of(value)) else {
            continue;
        };
        let label = form
            .get(&name)
            .and_then(|declaration| {
                declaration
                    .get("delivered_label")
                    .filter(|value| value.truthy())
                    .or_else(|| declaration.get("label").filter(|value| value.truthy()))
            })
            .map(python_scalar)
            .transpose()?
            .unwrap_or_else(|| field_label(&name));
        let said = match value {
            Py::List(items) => {
                let mut lines = Vec::with_capacity(items.len());
                for item in items {
                    lines.push(format!("- {}", python_scalar(item)?));
                }
                format!("{label}:\n{}", lines.join("\n"))
            }
            Py::Bool(value) => format!("{label}: {}", if *value { "yes" } else { "no" }),
            Py::Str(value) if value.trim().contains('\n') => {
                format!("{label}:\n{}", value.trim())
            }
            value => format!("{label}: {}", python_scalar(value)?),
        };
        out.push(said);
    }
    Ok(out.join("\n\n"))
}

/// What `content_of` skips is None, "", [] and {} alone: a False or a 0 is said.
fn said_by_content_of(value: &Py) -> bool {
    match value {
        Py::None => false,
        Py::Str(text) => !text.is_empty(),
        Py::List(items) => !items.is_empty(),
        Py::Dict(fields) => !fields.is_empty(),
        _ => true,
    }
}

fn python_scalar(value: &Py) -> Result<String, OpError> {
    match value {
        Py::None => Ok("None".to_owned()),
        Py::Bool(true) => Ok("True".to_owned()),
        Py::Bool(false) => Ok("False".to_owned()),
        Py::Int(value) | Py::Str(value) => Ok(value.clone()),
        Py::Float(value) => Ok(float_repr(*value)),
        Py::List(_) | Py::Dict(_) => Err(python_says(
            "procedural material with structured words Python has to render",
        )),
    }
}

fn field_label(name: &str) -> String {
    let words = name.replace('_', " ").to_lowercase();
    let mut chars = words.chars();
    chars
        .next()
        .map(|first| first.to_uppercase().collect::<String>() + chars.as_str())
        .unwrap_or_default()
}
