//! The record-only pieces of the legacy full Conversation form. Each has its own read so a client
//! pays only for the piece it asks for; none folds the Conversation's Turns or unrelated history.

use std::collections::HashMap;

use mentis_record::{Flow, Id, Param, ReadScope};

use crate::conversation_secondary::{TurnFields, TurnFieldsArgs};
use crate::overlay::Overlay;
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
    WHERE family='entry' AND link_relation IS NULL \
      AND id IN (SELECT value FROM json_each(?1)) ORDER BY seq";
const LINKED_TURNS: &str = "SELECT id,body,attributed_to,written_by,recorded_at FROM entry \
    WHERE family='entry' AND def_name='contribution' AND link_relation IS NULL \
      AND id IN (SELECT value FROM json_each(?1)) ORDER BY seq";
const CONVERSATION_TURNS: &str = "SELECT DISTINCT e.id FROM entry l JOIN entry e ON e.id=l.link_from \
    WHERE l.link_relation='in-conversation' AND l.link_to=?1 AND e.family='entry' \
      AND e.def_name='contribution' AND e.link_relation IS NULL ORDER BY e.recorded_at,e.seq";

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
        let mut rows = Vec::new();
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
                match request.args.field {
                    ResponseField::Awaiting if !responded && !failed => rows.push(dict([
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
                    ])),
                    ResponseField::Failures if failed => rows.push(dict([
                        ("what", Py::str("delivery failed")),
                        ("conversation", Py::str(conversation)),
                        ("contribution", Py::str(&id)),
                        ("participant", Py::str(who)),
                        (
                            "detail",
                            Py::str(format!("delivery to {alias} was observed to fail")),
                        ),
                    ])),
                    _ => {}
                }
            }
        }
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
    // Every per-Turn fact is read in a set. Cost follows the at-most-64 linked Turns, never a
    // statement loop over them or unrelated Conversation history.
    const BUDGET: Budget = Budget { statements: 120 };

    fn read(
        &self,
        scope: &mut dyn ReadScope,
        request: &ReadRequest<Self::Args>,
    ) -> Result<ReadAnswer<Self::Row>, OpError> {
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
            let by = link.attributed_to.as_deref();
            view.set(
                "linked",
                dict([
                    ("link", Py::str(&link.id)),
                    ("home", Py::str(home)),
                    (
                        "home_name",
                        Py::str(home_names.get(home).map_or(home.as_str(), String::as_str)),
                    ),
                    ("by", Py::opt_str(by)),
                    (
                        "by_alias",
                        Py::opt_str(by.map(|id| linker_names.get(id).map_or(id, String::as_str))),
                    ),
                    ("at", link.recorded_at),
                ]),
            );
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
fn content_of(body: &Py, definition: &KindDefinition) -> Result<String, OpError> {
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
        let Some(value) = body.get(&name).filter(|value| value.truthy()) else {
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
