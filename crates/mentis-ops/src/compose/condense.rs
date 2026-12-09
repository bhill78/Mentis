//! Governance condensation: `conversation/condense.py`. How much of what governs a run the run
//! reads.
//!
//! The authoritative text is never rewritten, abbreviated or summarised. A conditional delivery
//! states the condition, complete, that its applicability to this work is not established, and
//! where the material is read in full; a reference delivery states that the material stands and
//! where it is read. Nothing is upgraded to full because words of the work overlap a condition:
//! overlap is kept as evidence (`met_by`), never as proof that the condition applies. A placement
//! whose declaration cannot be read (no condition, a level nothing recognises, a level or condition
//! that is not text) goes by reference with that reason stated on its line.

use std::collections::HashSet;

use mentis_record::ReadScope;

use crate::pyjson::{Py, dict};
use crate::{OpError, python};

use super::reader::{Reader, python_str};
use super::{Component, Composition, WHOLE_BRAIN_SCOPE};

/// `CONDITION_LIMIT`: the longest condition the owner's place door stores for a new placement.
/// A legacy condition over it is still delivered complete, never cut.
pub const CONDITION_LIMIT: usize = 240;

/// Every reason `condense` states for a level, each named once (review CR4-3). The producer
/// below states a level with these and nothing else, and the delivery plan's reason codes
/// (`mentis-server` `mars::observe::level_reason`) match on the same constants, so rewording a
/// reason cannot leave the mapper matching a sentence nobody states any more. The bytes a run
/// reads are unchanged: these are the sentences that were already stated, named. Python's
/// `condense.py` states the same sentences as literals (it records sentences, not codes).
pub mod reasons {
    /// A run that carries one step of a Workflow is given the step, not the whole again.
    pub const STEP_CARRIED: &str = "this run carries one step of it, which is delivered; the \
                                    whole Workflow is where to read the rest";
    /// What does not govern is never condensed.
    pub const NOT_GOVERNING: &str = "not governing material, so it is delivered exactly as composed";
    /// The Persona being worn.
    pub const PERSONA_WORN: &str = "the Persona this run operates as is always delivered in full";
    /// Named for this work.
    pub const NAMED: &str = "named for this work: a condition known to apply";
    /// Listed as known to this work.
    pub const KNOWN: &str = "listed as known to this work: a condition known to apply";
    /// A placement that declares no delivery.
    pub const PLACEMENT_NONE: &str = "its placement declares no delivery, so it is delivered in \
                                      full, as before";
    /// A placement declaring `full`.
    pub const PLACEMENT_FULL: &str = "placed with delivery full";
    /// A placement declaring `reference`.
    pub const PLACEMENT_REFERENCE: &str = "placed by reference: it stands, and the run is given \
                                           where to read it rather than the text";
    /// `NOT_ESTABLISHED`: why a conditional entry stays conditional (F4).
    pub const NOT_ESTABLISHED: &str = "applicability not established";
    // The reasons a placement that cannot be read as declared goes by reference, each said on
    // the run's own line (`Delivery::stated`, which adds `STATED_SUFFIX` to `why`).
    /// A conditional placement whose `when` is not text.
    pub const CONDITION_NOT_TEXT: &str = "its placement records a condition that is not text";
    /// A conditional placement with no condition to state (no `when`, no `about`).
    pub const CONDITIONAL_EMPTY: &str = "its placement is conditional but records no condition \
                                         to state";
    /// A declared level nothing recognises; the producer follows it with ` (<the level, repr>)`.
    pub const LEVEL_UNRECOGNISED: &str = "its placement declares a delivery nothing recognises";
    /// A declared level that is not text.
    pub const LEVEL_NOT_TEXT: &str = "its placement declares a delivery level that is not text";
    /// What `Delivery::stated` appends to a stated reason to make the recorded `why`.
    pub const STATED_SUFFIX: &str = ", so it is delivered by reference with that stated";

    /// Every reason above that opens a recorded `why` (not the suffix), so a guard can prove
    /// each has a code. `out_of_projects` is not here: its `why` names the projects and the
    /// repository, and its code is decided from `Delivery::projects`, whatever the words.
    pub const ALL: [&str; 13] = [
        STEP_CARRIED,
        NOT_GOVERNING,
        PERSONA_WORN,
        NAMED,
        KNOWN,
        PLACEMENT_NONE,
        PLACEMENT_FULL,
        PLACEMENT_REFERENCE,
        NOT_ESTABLISHED,
        CONDITION_NOT_TEXT,
        CONDITIONAL_EMPTY,
        LEVEL_UNRECOGNISED,
        LEVEL_NOT_TEXT,
    ];
}

pub use reasons::NOT_ESTABLISHED;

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
    /// Why it goes by reference, said on its own line, when its placement cannot be read.
    pub stated: Option<String>,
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
            stated: None,
        }
    }

    /// By reference, with the reason the run is told on the line (one of [`reasons`], with the
    /// unrecognised level's repr after [`reasons::LEVEL_UNRECOGNISED`]). Public so the delivery
    /// plan's guard (`mentis-server` `mars::observe`) maps what this constructor really records.
    pub fn stated(reason: String) -> Delivery {
        let mut out = Delivery::of(
            Level::Reference,
            None,
            format!("{reason}{}", reasons::STATED_SUFFIX),
        );
        out.stated = Some(reason);
        out
    }
}

/// The most `met_by` words a record keeps, and the most characters of each (A-8).
pub const MET_BY_WORDS: usize = 10;
pub const MET_BY_CHARS: usize = 32;

/// `met_by` as a record keeps it: its first `MET_BY_WORDS` words, each cut to `MET_BY_CHARS`
/// characters. Evidence of overlap, never the condition's text.
pub fn bounded_met_by(words: &[String]) -> Py {
    Py::List(
        words
            .iter()
            .take(MET_BY_WORDS)
            .map(|word| Py::str(word.chars().take(MET_BY_CHARS).collect::<String>()))
            .collect(),
    )
}

/// `recorded`: what the delivery record keeps of one condensation. `met_by` is bounded
/// (`bounded_met_by`, A-8).
pub fn recorded(delivery: &Delivery) -> Py {
    let mut row = dict([
        ("level", Py::str(delivery.level.name())),
        ("level_why", Py::str(&delivery.why)),
    ]);
    if let Some(condition) = delivery.condition.as_deref().filter(|c| !c.is_empty()) {
        row.set("condition", Py::str(condition));
    }
    if !delivery.met_by.is_empty() {
        row.set("met_by", bounded_met_by(&delivery.met_by));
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
            Delivery::of(Level::Reference, None, reasons::STEP_CARRIED)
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
        return Ok(Delivery::of(Level::Full, None, reasons::NOT_GOVERNING));
    }
    // 3. THE PERSONA BEING WORN.
    if c.scope == "invocation:persona" {
        return Ok(Delivery::of(Level::Full, None, reasons::PERSONA_WORN));
    }
    let id = c.source_id.as_deref().unwrap_or_default();
    // 3a. WRITTEN FOR OTHER PROJECTS.
    if let Repository::Declared(declared) = repository
        && let Some(out) = out_of_projects(r, id, declared)? {
            return Ok(out);
        }
    // 4. NAMED FOR THIS WORK, OR KNOWN TO IT.
    if c.scope == "invocation:named" || c.also.iter().any(|scope| scope == "invocation:named") {
        return Ok(Delivery::of(Level::Full, None, reasons::NAMED));
    }
    if known.contains(id) {
        return Ok(Delivery::of(Level::Full, None, reasons::KNOWN));
    }
    // 5. WHAT THE PLACEMENT DECLARES.
    let Some((level, when, link)) = placement_delivery(r, id, &c.scope)? else {
        return Ok(Delivery::of(Level::Full, None, reasons::PLACEMENT_NONE));
    };
    // Decided in a closure so every early answer below still names the link that decided it.
    let decided = (|| -> Result<Delivery, OpError> {
    match level.as_str() {
        Some("full") => Ok(Delivery::of(Level::Full, None, reasons::PLACEMENT_FULL)),
        Some("reference") => Ok(Delivery::of(Level::Reference, None, reasons::PLACEMENT_REFERENCE)),
        Some("conditional") => {
            let condition = match when.as_ref().filter(|when| when.truthy()) {
                Some(Py::Str(when)) => when.clone(),
                Some(_) => {
                    return Ok(Delivery::stated(reasons::CONDITION_NOT_TEXT.to_owned()));
                }
                None => c.about.clone(),
            };
            if python::strip(&condition).is_empty() {
                return Ok(Delivery::stated(reasons::CONDITIONAL_EMPTY.to_owned()));
            }
            // 6. OVERLAP IS EVIDENCE, NEVER PROOF: the condition is stated complete, applicability
            // stays unestablished, and the words the work shares with it are kept for the record.
            let words = match question.filter(|question| !question.is_empty()) {
                Some(question) => meets(question, &condition),
                None => Vec::new(),
            };
            let mut out = Delivery::of(Level::Conditional, Some(condition), NOT_ESTABLISHED);
            out.met_by = words;
            Ok(out)
        }
        // A DECLARED LEVEL NOTHING RECOGNISES is never read as full: by reference, reason stated.
        Some(other) => Ok(Delivery::stated(format!(
            "{} ({})",
            reasons::LEVEL_UNRECOGNISED,
            super::reader::repr(other)
        ))),
        None => Ok(Delivery::stated(reasons::LEVEL_NOT_TEXT.to_owned())),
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

/// `_lead`: the name a by-reference line opens with, and its one-line `about` where that fits.
fn lead_of(c: &Component, id: &str) -> String {
    let about = python::words(&c.about).collect::<Vec<_>>().join(" ");
    let mut lead = if c.title.is_empty() {
        id.to_owned()
    } else {
        c.title.clone()
    };
    if !about.is_empty() && about.chars().count() <= CONDITION_LIMIT && !lead.contains(&about) {
        lead.push_str(&format!(" — {about}"));
    }
    lead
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
            Level::Reference if d.stated.is_some() => Piece {
                text: format!(
                    "[governs · {} · by reference] {}. Delivered by reference because {}: \
                     whether it applies to this work is not established; if it may, read it in \
                     full with resolve(\"{id}\") before acting under it. (reference: {id})",
                    c.source_kind,
                    lead_of(c, id),
                    d.stated.as_deref().unwrap_or_default()
                ),
                group: None,
            },
            Level::Reference if !d.projects.is_empty() => Piece {
                text: format!(
                    "[governs · {} · by reference] {}. Written for {}, which this work is \
                     not shown to be; if it is, read it in full with resolve(\"{id}\") before \
                     acting under it. (reference: {id})",
                    c.source_kind,
                    lead_of(c, id),
                    d.projects.join(", ")
                ),
                group: None,
            },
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
                        "[governs · {} · conditional] {lead} when: {}. Whether it applies to this \
                         work is not established; if it may, read it in full with resolve(\"{id}\") \
                         before acting under it. (reference: {id})",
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

#[cfg(test)]
mod tests {
    use super::{Delivery, Level, MET_BY_CHARS, MET_BY_WORDS, recorded};
    use crate::pyjson::Py;

    #[test]
    fn a_record_keeps_at_most_ten_met_by_words_of_at_most_32_characters() {
        let mut long = Delivery::of(Level::Conditional, Some("c".into()), "x");
        long.met_by = (0..14).map(|i| format!("{i}{}", "w".repeat(40))).collect();
        let row = recorded(&long);
        let Some(Py::List(kept)) = row.get("met_by") else {
            panic!("no met_by: {row:?}");
        };
        assert_eq!(kept.len(), MET_BY_WORDS);
        for (i, word) in kept.iter().enumerate() {
            let word = word.as_str().unwrap();
            assert_eq!(word.chars().count(), MET_BY_CHARS);
            assert!(word.starts_with(&i.to_string()));
        }
        // Within the bounds, kept as they are.
        let mut short = Delivery::of(Level::Conditional, Some("c".into()), "x");
        short.met_by = vec!["windows".into(), "installer".into()];
        assert_eq!(
            recorded(&short).get("met_by"),
            Some(&Py::List(vec![Py::str("windows"), Py::str("installer")]))
        );
        assert!(recorded(&Delivery::of(Level::Full, None, "x")).get("met_by").is_none());
    }
}
