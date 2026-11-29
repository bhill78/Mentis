//! The record-only pieces of the legacy full Conversation form. Each has its own read so a client
//! pays only for the piece it asks for; none folds the Conversation's Turns or unrelated history.

use mentis_record::{Flow, Param, ReadScope};

use crate::pyjson::{Py, dict, float_repr, loads};
use crate::stored::python_says;
use crate::views::ViewRow;
use crate::vocabulary::{Ground, KindDefinition, Vocabulary};
use crate::window::reads::{self, CONVERSATION};
use crate::{Budget, OpError, ReadAnswer, ReadOp, ReadRequest};

const SCOPED_TO: &str = "scoped-to";
const KIND: &str = "SELECT family,def_name,link_relation FROM entry WHERE id=?1";
const MATERIAL: &str = "SELECT id,def_name,body FROM entry \
    WHERE family='entry' AND link_relation IS NULL \
      AND id IN (SELECT value FROM json_each(?1)) ORDER BY seq";

#[derive(Clone, Copy, Debug, Default)]
pub struct ConversationInstructions;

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
