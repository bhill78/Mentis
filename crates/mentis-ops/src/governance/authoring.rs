//! `governance_ui.authoring_listing` and `governance_ui.subjects`, `mentis/web/governance_ui.py`:
//! how the owner's surfaces offer to write each Kind, and the `about` subjects procedural material
//! already names. Read-only.

use mentis_record::{Flow, Param, ReadScope, pyunicode};

use crate::compose::reader::Reader;
use crate::pyjson::{Py, dict, loads};
use crate::stored::{Stored, python_says};
use crate::vocabulary::{KindDefinition, Vocabulary};
use crate::window::collections::PyRow;
use crate::window::reads::text;
use crate::{Budget, OpError, ReadAnswer, ReadOp, ReadRequest, python};

use super::answer;

/// `Capability`, `mentis/api/types.py`, in its order: the words a `capabilities` form input offers.
pub const CAPABILITIES: [&str; 18] = [
    "discover",
    "invoke_headless",
    "list_models",
    "request_model",
    "observe_actual_model",
    "request_effort",
    "observe_actual_effort",
    "observe_capacity",
    "session_identity",
    "resume",
    "deliver_at_start",
    "deliver_to_live",
    "isolate_from_machine_config",
    "reach_local_models",
    "call_mentis_tools",
    "write_unattended",
    "build_ui",
    "drive_browser",
];

const NODES_OF: &str = "SELECT id, body FROM entry \
     WHERE def_name = ?1 AND +family = 'entry' AND link_relation IS NULL ORDER BY seq";

pub const STATEMENTS: &[&str] = &[NODES_OF];

/// A stored definition value as Python holds it.
pub(crate) fn held(value: &Stored) -> Result<Py, OpError> {
    loads(value.text()).ok_or_else(|| python_says("a definition value this can't hold"))
}

/// `_SECTION.match(section)`: `^[a-z][a-z0-9-]{0,39}$`, whose `$` also stands before a final line
/// break.
fn is_section(section: &str) -> bool {
    let body = section.strip_suffix('\n').unwrap_or(section);
    let mut bytes = body.bytes();
    matches!(bytes.next(), Some(b'a'..=b'z'))
        && body.len() <= 40
        && bytes.all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'-'))
}

/// `SECTION_LABELS`.
fn section_label(section: &str) -> Option<&'static str> {
    match section {
        "instructions" => Some("Instructions"),
        "personas" => Some("Personas"),
        "rules" => Some("Rules & decisions"),
        _ => None,
    }
}

/// `str.capitalize()` of a section name, which [`is_section`] keeps to ASCII.
fn capitalized(section: &str) -> String {
    let mut chars = section.chars();
    match chars.next() {
        Some(first) => {
            let mut out = first.to_ascii_uppercase().to_string();
            out.extend(chars.map(|c| c.to_ascii_lowercase()));
            out
        }
        None => String::new(),
    }
}

/// `_declared`: a Kind's own `authoring` declaration, read as far as it can be.
fn declared(said: &Py) -> Option<Vec<(String, Py)>> {
    if !said.is_dict() {
        return None;
    }
    let section = said.get("section")?.as_str()?;
    if !is_section(section) || section == "start" {
        return None;
    }
    // `said.get("door", "entry") != "entry"`
    if said
        .get("door")
        .is_some_and(|door| door.as_str() != Some("entry"))
    {
        return None;
    }
    let label = said
        .get("section_label")
        .and_then(Py::as_str)
        .filter(|label| !python::strip(label).is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| {
            section_label(section).map_or_else(|| capitalized(section), str::to_owned)
        });
    let placeable = said.get("placeable");
    let shape = [
        ("section", Py::str(section)),
        ("section_label", Py::Str(label)),
        ("door", Py::str("entry")),
        (
            "placeable",
            Py::Bool(!matches!(placeable, Some(Py::Bool(false)))),
        ),
        (
            "by_reference",
            Py::Bool(placeable.and_then(Py::as_str) == Some("reference")),
        ),
        (
            "persona_placeable",
            Py::Bool(matches!(
                said.get("persona_placeable"),
                Some(Py::Bool(true))
            )),
        ),
        (
            "basis",
            Py::Bool(matches!(said.get("basis"), Some(Py::Bool(true)))),
        ),
    ];
    Some(
        shape
            .into_iter()
            .map(|(key, value)| (key.to_owned(), value))
            .collect(),
    )
}

/// `authoring(corpus, kind)`: how the owner's surface offers to write this Kind, or `None`.
pub fn authoring(definition: &KindDefinition) -> Result<Py, OpError> {
    let said = held(&definition.authoring)?;
    let own = declared(&said);
    let is_declared = own.is_some();
    let mut shape = match own {
        Some(shape) => shape,
        None => {
            // `_KNOWN`
            let (section, door) = match definition.kind.as_str() {
                "conversation-instruction" => ("instructions", "instruction"),
                "persona" => ("personas", "persona"),
                "rule" | "decision" | "lesson" => ("rules", "entry"),
                _ => return Ok(Py::None),
            };
            [
                ("section", Py::str(section)),
                (
                    "section_label",
                    Py::str(section_label(section).unwrap_or_default()),
                ),
                ("door", Py::str(door)),
                ("placeable", Py::Bool(door != "persona")),
                ("persona_placeable", Py::Bool(false)),
                ("basis", Py::Bool(door == "entry")),
            ]
            .into_iter()
            .map(|(key, value)| (key.to_owned(), value))
            .collect()
        }
    };
    shape.extend([
        ("declared".to_owned(), Py::Bool(is_declared)),
        (
            "placement_directs_work".to_owned(),
            Py::Bool(held(&definition.knowing)?.as_str() == Some("how")),
        ),
        ("standing_apt".to_owned(), held(&definition.standing_apt)?),
        (
            "expects_falsifier".to_owned(),
            held(&definition.expects_falsifier)?,
        ),
    ]);
    Ok(Py::Dict(shape))
}

/// What `/api/governance/authoring` and `/fluid/api/governance/authoring` answer.
#[derive(Clone, Copy, Debug, Default)]
pub struct AuthoringListing;

impl ReadOp for AuthoringListing {
    type Args = ();
    type Row = PyRow;
    const NAME: &'static str = "governance-authoring";
    /// The position and the definitions.
    const BUDGET: Budget = Budget { statements: 2 };

    fn read(
        &self,
        scope: &mut dyn ReadScope,
        _request: &ReadRequest<()>,
    ) -> Result<ReadAnswer<PyRow>, OpError> {
        let as_of = scope.position();
        let definitions = Vocabulary::read(scope)?.kinds()?;
        // By name, which is the order a `BTreeMap` of names holds them in.
        let mut kinds = Vec::with_capacity(definitions.len());
        for definition in definitions.values() {
            let offered = authoring(definition)?;
            kinds.push(dict([
                ("kind", Py::str(&definition.kind)),
                ("fields", held(&definition.fields)?),
                ("meaning", held(&definition.meaning)?),
                ("truth_apt", held(&definition.truth_apt)?),
                ("capturable", held(&definition.capturable)?),
                ("standing_apt", held(&definition.standing_apt)?),
                ("knowing", held(&definition.knowing)?),
                ("expects_falsifier", held(&definition.expects_falsifier)?),
                ("requires_basis", held(&definition.requires_basis)?),
                // `{**d, "authoring": ...}`: the declared key's place, the offered value.
                ("authoring", offered),
                ("form", held(&definition.form)?),
                ("version", Py::int(definition.version)),
            ]));
        }
        Ok(answer(
            as_of,
            dict([
                ("kinds", Py::List(kinds)),
                (
                    "capabilities",
                    Py::List(CAPABILITIES.iter().map(|word| Py::str(*word)).collect()),
                ),
            ]),
        ))
    }
}

/// `subjects(corpus)`, as `/api/governance/subjects` answers it.
#[derive(Clone, Copy, Debug, Default)]
pub struct Subjects;

struct Subject {
    folded: String,
    about: String,
    count: u64,
    kinds: Vec<String>,
}

impl ReadOp for Subjects {
    type Args = ();
    type Row = PyRow;
    const NAME: &'static str = "governance-subjects";
    /// The position, the definitions, the nodes of each Kind that directs work and names a subject,
    /// those rows and their standing, and what a deleted line asks of the ones superseded.
    const BUDGET: Budget = Budget { statements: 4_096 };

    fn read(
        &self,
        scope: &mut dyn ReadScope,
        _request: &ReadRequest<()>,
    ) -> Result<ReadAnswer<PyRow>, OpError> {
        let as_of = scope.position();
        let definitions = Vocabulary::read(scope)?.kinds()?;
        // Kind by Kind in name order, each Kind's entries in the record's.
        let mut said: Vec<(String, String, String)> = Vec::new();
        for (name, definition) in &definitions {
            if held(&definition.knowing)?.as_str() != Some("how") || !names_about(definition)? {
                continue;
            }
            let mut rows: Vec<(String, String)> = Vec::new();
            scope.query(NODES_OF, &[Param::Text(name)], &mut |row| {
                rows.push((
                    text(row, 0)?.unwrap_or_default(),
                    text(row, 1)?.unwrap_or_default(),
                ));
                Ok(Flow::Continue)
            })?;
            for (id, body) in rows {
                let body = loads(&body).ok_or_else(|| python_says("a body that is not JSON"))?;
                if !body.truthy() {
                    continue;
                }
                if !body.is_dict() {
                    return Err(python_says("a body that is not an object"));
                }
                let Some(about) = body.get("about").and_then(Py::as_str) else {
                    continue;
                };
                let about = python::strip(about);
                if !about.is_empty() {
                    said.push((name.clone(), id, about.to_owned()));
                }
            }
        }
        let ids: Vec<String> = said.iter().map(|(_, id, _)| id.clone()).collect();
        let mut reader = Reader::new(scope);
        reader.load(&ids)?;
        reader.stand(&ids)?;
        let mut seen: Vec<Subject> = Vec::new();
        let mut at: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
        for (kind, id, about) in said {
            if reader.inert(&id)? {
                continue;
            }
            let folded = pyunicode::casefold(&about);
            let index = *at.entry(folded.clone()).or_insert_with(|| {
                seen.push(Subject {
                    folded,
                    about,
                    count: 0,
                    kinds: Vec::new(),
                });
                seen.len() - 1
            });
            let row = &mut seen[index];
            row.count += 1;
            if !row.kinds.contains(&kind) {
                row.kinds.push(kind);
            }
        }
        seen.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.folded.cmp(&b.folded)));
        let rows = seen
            .into_iter()
            .map(|subject| {
                dict([
                    ("about", Py::Str(subject.about)),
                    ("count", Py::int(subject.count)),
                    (
                        "kinds",
                        Py::List(subject.kinds.into_iter().map(Py::Str).collect()),
                    ),
                ])
            })
            .collect();
        Ok(answer(as_of, dict([("subjects", Py::List(rows))])))
    }
}

/// `"about" in (d.get("fields") or ())`.
fn names_about(definition: &KindDefinition) -> Result<bool, OpError> {
    let fields = held(&definition.fields)?;
    if !fields.truthy() {
        return Ok(false);
    }
    match fields.as_list() {
        Some(items) => Ok(items.iter().any(|item| item.as_str() == Some("about"))),
        None => Err(python_says("declared fields that are not a list")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_section_is_a_short_lower_name_as_the_pattern_reads_one() {
        for good in ["rules", "a", "a-1", "rules\n"] {
            assert!(is_section(good), "{good:?}");
        }
        let long = "a".repeat(41);
        for bad in ["", "1a", "-a", "A", "a b", "a_b", "rules\n\n", "é", &long] {
            assert!(!is_section(bad), "{bad:?}");
        }
        assert!(is_section(&"a".repeat(40)));
        assert_eq!(capitalized("my-section"), "My-section");
    }
}
