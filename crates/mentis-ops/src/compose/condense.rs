//! Governance condensation: `conversation/condense.py`. How much of what governs a run the run
//! reads.
//!
//! The authoritative text is never rewritten, abbreviated or summarised. A conditional delivery
//! states the condition and where the material is read in full; a reference delivery states that
//! the material stands and where it is read; anything that cannot be represented safely in
//! shorthand is delivered in full, exactly as [`Component::rendered`] renders it.

use std::collections::HashSet;

use mentis_record::ReadScope;

use crate::pyjson::{Py, dict};
use crate::{OpError, python};

use super::reader::{Reader, not_owned, python_str};
use super::{Component, Composition, WHOLE_BRAIN_SCOPE};

/// `CONDITION_LIMIT`.
const CONDITION_LIMIT: usize = 240;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    Full,
    Conditional,
    Reference,
}

impl Level {
    pub fn name(self) -> &'static str {
        match self {
            Level::Full => "full",
            Level::Conditional => "conditional",
            Level::Reference => "reference",
        }
    }
}

/// What the caller says of the work's repository.
#[derive(Clone, Copy, Debug)]
pub enum Repository<'a> {
    /// Nothing is said, and `projects` is not asked.
    Unstated,
    /// The request's declared repository; `None` where it declares none.
    Declared(Option<&'a Py>),
}

/// One composed component and how much of it a run is handed.
#[derive(Clone, Debug, PartialEq)]
pub struct Delivery {
    pub level: Level,
    /// The applicability text used, verbatim.
    pub condition: Option<String>,
    /// Why this level, stated for the record.
    pub why: String,
    /// The work's words that met the condition.
    pub met_by: Vec<String>,
    /// The placement link whose declared level decided this, when one did (observability: the
    /// delivery plan names the link instead of copying its condition).
    pub link: Option<String>,
    /// The projects it is written for, when that is why it goes by reference.
    pub projects: Vec<String>,
}

impl Delivery {
    fn of(level: Level, condition: Option<String>, why: impl Into<String>) -> Delivery {
        Delivery {
            level,
            condition,
            why: why.into(),
            met_by: Vec::new(),
            link: None,
            projects: Vec::new(),
        }
    }
}

/// `recorded`: what the delivery record keeps of one condensation.
pub fn recorded(delivery: &Delivery) -> Py {
    let mut row = dict([
        ("level", Py::str(delivery.level.name())),
        ("level_why", Py::str(&delivery.why)),
    ]);
    if let Some(condition) = delivery.condition.as_deref().filter(|c| !c.is_empty()) {
        row.set("condition", Py::str(condition));
    }
    if !delivery.met_by.is_empty() {
        row.set(
            "met_by",
            Py::List(delivery.met_by.iter().map(Py::str).collect()),
        );
    }
    if !delivery.projects.is_empty() {
        row.set(
            "projects",
            Py::List(delivery.projects.iter().map(Py::str).collect()),
        );
    }
    row
}

/// `condense`: one Delivery per component, in the composition's own order.
pub fn condense(
    scope: &mut dyn ReadScope,
    composition: &Composition,
    known: &[String],
    question: Option<&str>,
    repository: Repository<'_>,
) -> Result<Vec<Delivery>, OpError> {
    let mut reader = Reader::new(scope);
    let known: HashSet<&str> = known.iter().map(String::as_str).collect();
    // A RUN THAT CARRIES ONE STEP OF A WORKFLOW is given that step, not the whole procedure again.
    let steps: HashSet<&str> = composition
        .components
        .iter()
        .filter(|c| c.activity.as_deref().is_some_and(|a| !a.is_empty()))
        .filter_map(|c| c.source_id.as_deref())
        .collect();
    let mut out = Vec::with_capacity(composition.components.len());
    for c in &composition.components {
        let stepped = c.source_id.as_deref().is_some_and(|id| steps.contains(id))
            && c.activity.as_deref().is_none_or(str::is_empty)
            && c.governs();
        out.push(if stepped {
            Delivery::of(
                Level::Reference,
                None,
                "this run carries one step of it, which is delivered; the whole Workflow is \
                 where to read the rest",
            )
        } else {
            delivery(&mut reader, c, &known, question, repository)?
        });
    }
    Ok(out)
}

/// `knowledge.meets`: the question's content words the text contains, when they are real overlap.
fn meets(question: &str, text: &str) -> Vec<String> {
    let wanted = crate::recall::tokens(question);
    if wanted.is_empty() {
        return Vec::new();
    }
    let lowered = text.to_lowercase();
    let found: Vec<String> = wanted
        .iter()
        .filter(|token| lowered.contains(token.as_str()))
        .cloned()
        .collect();
    let need = if wanted.len() > 2 { 2 } else { 1 };
    if found.len() >= need {
        found
    } else {
        Vec::new()
    }
}

/// `placement_delivery`: what the newest live placement of the entry there declares.
fn placement_delivery(
    r: &mut Reader<'_>,
    entry: &str,
    place: &str,
) -> Result<Option<(Py, Option<Py>, String)>, OpError> {
    if entry.is_empty() || place.is_empty() {
        return Ok(None);
    }
    let destinations: Vec<String> = if place == WHOLE_BRAIN_SCOPE {
        r.whole_brain()?
    } else {
        let place = place
            .strip_prefix("persona:")
            .or_else(|| place.strip_prefix("conversation:"))
            .unwrap_or(place);
        vec![place.to_owned()]
    };
    let links = r.links_from("scoped-to", &[entry])?;
    let links = r.in_force(links)?;
    // Python asks a destination at a time, so the links come grouped by destination.
    let mut live = Vec::new();
    for destination in &destinations {
        live.extend(links.iter().filter(|link| link.to == *destination));
    }
    let mut newest: Option<&super::reader::Link> = None;
    for link in live {
        if newest.is_none_or(|held| link.recorded_at >= held.recorded_at) {
            newest = Some(link);
        }
    }
    let Some(newest) = newest else {
        return Ok(None);
    };
    Ok(match newest.body.get("delivery") {
        None | Some(Py::None) => None,
        Some(delivery) => Some((
            delivery.clone(),
            newest.body.get("when").cloned(),
            newest.id.clone(),
        )),
    })
}

fn delivery(
    r: &mut Reader<'_>,
    c: &Component,
    known: &HashSet<&str>,
    question: Option<&str>,
    repository: Repository<'_>,
) -> Result<Delivery, OpError> {
    // 2. WHAT DOES NOT GOVERN IS NEVER CONDENSED.
    if !c.governs() {
        return Ok(Delivery::of(
            Level::Full,
            None,
            "not governing material, so it is delivered exactly as composed",
        ));
    }
    // 3. THE PERSONA BEING WORN.
    if c.scope == "invocation:persona" {
        return Ok(Delivery::of(
            Level::Full,
            None,
            "the Persona this run operates as is always delivered in full",
        ));
    }
    let id = c.source_id.as_deref().unwrap_or_default();
    // 3a. WRITTEN FOR OTHER PROJECTS.
    if let Repository::Declared(declared) = repository
        && let Some(out) = out_of_projects(r, id, declared)? {
            return Ok(out);
        }
    // 4. NAMED FOR THIS WORK, OR KNOWN TO IT.
    if c.scope == "invocation:named" || c.also.iter().any(|scope| scope == "invocation:named") {
        return Ok(Delivery::of(
            Level::Full,
            None,
            "named for this work: a condition known to apply",
        ));
    }
    if known.contains(id) {
        return Ok(Delivery::of(
            Level::Full,
            None,
            "listed as known to this work: a condition known to apply",
        ));
    }
    // 5. WHAT THE PLACEMENT DECLARES.
    let Some((level, when, link)) = placement_delivery(r, id, &c.scope)? else {
        return Ok(Delivery::of(
            Level::Full,
            None,
            "its placement declares no delivery, so it is delivered in full, as before",
        ));
    };
    // Decided in a closure so every early answer below still names the link that decided it.
    let decided = (|| -> Result<Delivery, OpError> {
        match level.as_str() {
        Some("full") => Ok(Delivery::of(Level::Full, None, "placed with delivery full")),
        Some("reference") => Ok(Delivery::of(
            Level::Reference,
            None,
            "placed by reference: it stands, and the run is given where to read it rather than \
             the text",
        )),
        Some("conditional") => {
            let condition = match when.as_ref().filter(|when| when.truthy()) {
                Some(Py::Str(when)) => when.clone(),
                Some(_) => return Err(not_owned("a placement condition that is not text")),
                None => c.about.clone(),
            };
            if python::strip(&condition).is_empty() {
                return Ok(Delivery::of(
                    Level::Full,
                    None,
                    "placed conditional, but no condition is recorded to state, so it is \
                     delivered in full",
                ));
            }
            if condition.chars().count() > CONDITION_LIMIT {
                return Ok(Delivery::of(
                    Level::Full,
                    Some(condition),
                    format!(
                        "its condition is longer than {CONDITION_LIMIT} characters and cannot be \
                         represented safely in shorthand, so it is delivered in full"
                    ),
                ));
            }
            // 6. A CONDITION KNOWN TO APPLY TO THIS WORK is no condition at all, for this run.
            let words = match question.filter(|question| !question.is_empty()) {
                Some(question) => meets(question, &condition),
                None => Vec::new(),
            };
            if !words.is_empty() {
                let mut met = Delivery::of(
                    Level::Full,
                    Some(condition),
                    "the question meets its condition, so the condition is known to apply and \
                     it is delivered in full",
                );
                met.met_by = words;
                return Ok(met);
            }
            Ok(Delivery::of(
                Level::Conditional,
                Some(condition),
                "placed conditional, and nothing says its condition applies to this work",
            ))
        }
        // A DECLARED LEVEL NOTHING RECOGNISES reads as none: full, never a guess.
        Some(other) => {
            let shown = super::reader::repr(other);
            Ok(Delivery::of(
                Level::Full,
                None,
                format!(
                    "its placement declares a delivery nothing recognises ({shown}), so it is \
                     delivered in full"
                ),
            ))
        }
        None => Err(not_owned("a delivery level that is not text")),
        }
    })();
    decided.map(|mut decided| {
        decided.link = Some(link);
        decided
    })
}

/// `_out_of_projects`: by reference when the entry's `projects` do not cover this work.
fn out_of_projects(
    r: &mut Reader<'_>,
    id: &str,
    repository: Option<&Py>,
) -> Result<Option<Delivery>, OpError> {
    let Some(entry) = r.entry(id)? else {
        return Ok(None);
    };
    let projects: Vec<String> = match entry.body.get("projects") {
        Some(Py::List(named)) => {
            let mut out = Vec::new();
            for project in named {
                let said = python_str(project)?;
                let said = python::strip(&said);
                if !said.is_empty() {
                    out.push(said.to_owned());
                }
            }
            out
        }
        _ => Vec::new(),
    };
    if projects.is_empty() {
        return Ok(None);
    }
    let repository = match repository {
        Some(declared @ Py::Dict(_)) => declared.get("path"),
        other => other,
    };
    let Some(Py::Str(repository)) = repository else {
        return Ok(None);
    };
    if python::strip(repository).is_empty() {
        return Ok(None);
    }
    // `_path_names_a_project`: a folder of the path is one of them, or a checkout named after one.
    let names: Vec<String> = projects
        .iter()
        .map(|project| project.to_lowercase())
        .collect();
    let covered = repository
        .split(['\\', '/'])
        .filter(|part| !part.is_empty())
        .map(str::to_lowercase)
        .any(|part| {
            names.iter().any(|name| {
                part == *name
                    || part.starts_with(&format!("{name}-"))
                    || part.starts_with(&format!("{name}_"))
            })
        });
    if covered {
        return Ok(None);
    }
    let shown = super::reader::repr(repository);
    let mut out = Delivery::of(
        Level::Reference,
        None,
        format!(
            "written for {}, and this request declares repository {shown}, so it is delivered \
             by reference",
            projects.join(", ")
        ),
    );
    out.projects = projects;
    Ok(Some(out))
}

/// The group a reference-level component is listed in: the one closing line
/// "Also standing, by reference: ..." that names several ids.
pub const REFERENCE_GROUP: &str = "also-standing-by-reference";

/// What one component renders as in [`render`]: its own block, or its entry in the closing
/// reference line (`group` is then [`REFERENCE_GROUP`]). The text is exactly what `render` joins.
#[derive(Clone, Debug, PartialEq)]
pub struct Piece {
    pub text: String,
    pub group: Option<&'static str>,
}

/// `rendered_pieces`: per component, in the composition's order, what [`render`] puts in the
/// run's prompt for it. Observability only: `render` is built from these, so they cannot drift.
pub fn render_pieces(
    composition: &Composition,
    deliveries: &[Delivery],
) -> Result<Vec<Piece>, OpError> {
    let mut pieces = Vec::new();
    for (c, d) in composition.components.iter().zip(deliveries) {
        let id = c.source_id.as_deref().unwrap_or("None");
        pieces.push(match d.level {
            Level::Reference if !d.projects.is_empty() => {
                let about = python::words(&c.about).collect::<Vec<_>>().join(" ");
                let mut lead = if c.title.is_empty() {
                    id.to_owned()
                } else {
                    c.title.clone()
                };
                if !about.is_empty()
                    && about.chars().count() <= CONDITION_LIMIT
                    && !lead.contains(&about)
                {
                    lead.push_str(&format!(" — {about}"));
                }
                Piece {
                    text: format!(
                        "[governs · {} · by reference] {lead}. Written for {}, which this work is \
                         not shown to be; if it is, read it in full with resolve(\"{id}\") before \
                         acting under it. (reference: {id})",
                        c.source_kind,
                        d.projects.join(", ")
                    ),
                    group: None,
                }
            }
            Level::Reference => Piece {
                text: if c.title.is_empty() {
                    id.to_owned()
                } else {
                    format!("{id} ({})", c.title)
                },
                group: Some(REFERENCE_GROUP),
            },
            Level::Conditional => {
                let lead = if c.title.is_empty() {
                    "Applies".to_owned()
                } else {
                    format!("{} — applies", c.title)
                };
                Piece {
                    text: format!(
                        "[governs · {} · conditional] {lead} when: {}. Read it in full with \
                         resolve(\"{id}\") before acting under it. (reference: {id})",
                        c.source_kind,
                        d.condition.as_deref().unwrap_or("None")
                    ),
                    group: None,
                }
            }
            Level::Full => Piece {
                text: c.rendered()?,
                group: None,
            },
        });
    }
    Ok(pieces)
}

/// `render`: what the run reads.
pub fn render(composition: &Composition, deliveries: &[Delivery]) -> Result<String, OpError> {
    let mut blocks = Vec::new();
    let mut referenced = Vec::new();
    for piece in render_pieces(composition, deliveries)? {
        match piece.group {
            Some(_) => referenced.push(piece.text),
            None => blocks.push(piece.text),
        }
    }
    if !referenced.is_empty() {
        blocks.push(format!(
            "Also standing, by reference: {}",
            referenced.join(", ")
        ));
    }
    Ok(blocks.join("\n\n"))
}
