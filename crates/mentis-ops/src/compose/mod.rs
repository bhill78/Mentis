//! The governance composer: `Conversations.compose`, `conversation/__init__.py`, with
//! `Composition` (its rendering, what governs, what a delivery record carries), `condense` and
//! `render` (`conversation/condense.py`).
//!
//! ONE SEAM, AS IN PYTHON. What governs a run is composed here from the record: the Persona it
//! operates as and what that Persona carries, the material named for the work, what is placed at
//! its Conversation and on the whole Brain, the one Workflow step it was delegated for, and the
//! Conversation's compact orientation. Every component keeps its origin, and everything left out
//! is named in `withheld` with the reason.
//!
//! **Python's exact words, or nothing.** Each value is computed as Python computes it, or the
//! whole composition is [`OpError::NotOwned`] with the shape that is not read here yet. A caller
//! never receives a composition with a part silently missing.
//!
//! The knowledge channel (material chosen by the question, `_knowledge_channel`) is composed by
//! [`crate::recall`]'s ranking; see [`knowledge`].

mod brain_orientation;
mod carried;
mod condense;
mod knowledge;
mod orientation;
pub(crate) mod reader;
mod said;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;

use mentis_record::{Flow, Param, ReadScope, Value};

use crate::pyjson::{Py, dict};
use crate::window::reads::text;
use crate::{OpError, python};

pub use carried::already_carried;
pub use condense::{
    CONDITION_LIMIT, Delivery, Level, MET_BY_CHARS, MET_BY_WORDS, NOT_ESTABLISHED, Piece,
    REFERENCE_GROUP, Repository, bounded_met_by, condense, reasons, recorded, render,
    render_pieces,
};
pub(crate) use reader::Current;
use reader::{Reader, not_owned, stripped_or_empty, text_of};

/// The statements this module adds to the door-wide plan guard.
pub const STATEMENTS: &[&[&str]] = &[
    reader::STATEMENTS,
    orientation::STATEMENTS,
    brain_orientation::STATEMENTS,
    carried::STATEMENTS,
    FRAME_STATEMENTS,
];

pub const WHOLE_BRAIN_SCOPE: &str = "whole-brain";
const PERSONA_SCOPE: &str = "invocation:persona";
const NAMED_SCOPE: &str = "invocation:named";

/// One piece of behavioural material, with where it came from intact.
#[derive(Clone, Debug, PartialEq)]
pub struct Component {
    pub source_kind: String,
    pub source_id: Option<String>,
    pub scope: String,
    pub text: String,
    pub why: String,
    pub about: String,
    /// `knowledge`, `governance`, or absent where the Kind declares neither.
    pub supplied_as: Option<&'static str>,
    /// The other scopes that would have supplied this same material.
    pub also: Vec<String>,
    pub title: String,
    /// `governing`, `adopted`, `experience`, or absent.
    pub tier: Option<&'static str>,
    /// What travels with it (`ladder.trailer`, or `ladder.why_this_holds`).
    pub trailer: Option<Py>,
    /// Which activity of its source this is, for the one step of a Workflow.
    pub activity: Option<String>,
    /// That step's own `done_when`: what "# Your task" is told it is done when. Read from here,
    /// never parsed back out of `text`, which also says the Workflow's own completion
    /// (delivery correction C3).
    pub step_done_when: Option<String>,
}

impl Component {
    fn new(kind: &str, id: Option<&str>, scope: &str, text: String, why: String) -> Component {
        Component {
            source_kind: kind.to_owned(),
            source_id: id.map(str::to_owned),
            scope: scope.to_owned(),
            text,
            why,
            about: String::new(),
            supplied_as: None,
            also: Vec::new(),
            title: String::new(),
            tier: None,
            trailer: None,
            activity: None,
            step_done_when: None,
        }
    }

    /// `Composition.governing`'s predicate: material whose Kind directs work, delivered through a
    /// governing scope.
    pub fn governs(&self) -> bool {
        self.source_id.is_some()
            && self.supplied_as == Some("governance")
            && !self.source_kind.ends_with("orientation")
            && (self.scope == PERSONA_SCOPE
                || self.scope == NAMED_SCOPE
                || self.scope == WHOLE_BRAIN_SCOPE
                || self.scope.starts_with("persona:")
                || self.scope.starts_with("conversation:"))
    }

    /// `Composition._rendered`: one component as the run reads it.
    pub fn rendered(&self) -> Result<String, OpError> {
        let qualifier = match (self.tier, self.supplied_as) {
            (Some("experience"), _) => Some("experience"),
            (_, Some("governance")) => Some("governs"),
            (_, Some("knowledge")) => Some("knowledge"),
            _ => None,
        };
        let tag = match qualifier {
            Some(q) => format!("[{q} · {}]", self.source_kind),
            None => format!("[{}]", self.source_kind),
        };
        let offered = matches!(self.tier, Some("adopted" | "experience"));
        let mut text = self.text.clone();
        if offered && self.source_id.is_some() {
            let gist = python::first_line(&text, 160);
            if gist != python::strip(&text) {
                text = format!("{gist} [first line only; resolve its reference for the rest]");
            }
        }
        let mut body = if self.title.is_empty() {
            format!("{tag} {text}")
        } else {
            format!("{tag} {}\n{text}", self.title)
        };
        if let Some(id) = self.source_id.as_deref()
            && (self.governs() || offered) {
                body.push_str(&format!("\n(reference: {id})"));
            }
        if let Some(trailer) = self.trailer.as_ref().filter(|trailer| trailer.truthy()) {
            let line = if self.tier == Some("governing") {
                governing_note(trailer)?
            } else {
                knowledge::render_trailer(trailer, self.tier)?
            };
            if !line.is_empty() {
                body.push('\n');
                body.push_str(&line);
            }
        }
        Ok(body)
    }
}

/// `ladder._quote`.
pub(crate) fn quote(text: &str, most: usize) -> String {
    let said = python::words(text).collect::<Vec<_>>().join(" ");
    if said.chars().count() <= most {
        return said;
    }
    let mut cut: String = said.chars().take(most - 1).collect();
    cut.push('\u{2026}');
    cut
}

/// Who a challenge is by: `c.get("by_alias") or c.get("by")`.
pub(crate) fn challenger(challenge: &Py) -> Result<String, OpError> {
    for field in ["by_alias", "by"] {
        match challenge.get(field) {
            Some(value) if value.truthy() => return reader::python_str(value),
            _ => {}
        }
    }
    Ok("None".to_owned())
}

/// `ladder.render_governing_note`.
fn governing_note(note: &Py) -> Result<String, OpError> {
    let mut bits = Vec::new();
    if let Some(Py::Str(why)) = note.get("why").filter(|why| why.truthy()) {
        bits.push(why.clone());
    }
    for challenge in note.get("challenges").and_then(Py::as_list).unwrap_or(&[]) {
        let because = match challenge.get("because") {
            Some(Py::Str(because)) => because.as_str(),
            None | Some(Py::None) => "",
            Some(_) => return Err(not_owned("a challenge whose reason is not text")),
        };
        bits.push(format!(
            "open challenge by {}: “{}” -- it still governs",
            challenger(challenge)?,
            quote(because, 120)
        ));
    }
    Ok(if bits.is_empty() {
        String::new()
    } else {
        format!("  — {}", bits.join(" · "))
    })
}

/// Two components speaking to the same declared subject, differently.
#[derive(Clone, Debug, PartialEq)]
pub struct Conflict {
    pub about: String,
    /// Indexes into [`Composition::components`].
    pub components: Vec<usize>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Composition {
    pub components: Vec<Component>,
    pub conflicts: Vec<Conflict>,
    /// What was left out, each row as Python's `withheld` has it.
    pub withheld: Vec<Py>,
    /// WHY THE KNOWLEDGE CHANNEL IS NOT IN THIS COMPOSITION, when a question was asked and what it
    /// brings is not ranked here yet. `None` means the channel is complete (and may be empty).
    /// Everything else of the composition is whole; a caller says this to whoever reads it rather
    /// than passing the composition off as all the Brain had to offer.
    pub knowledge_unread: Option<String>,
    /// How many post lines of the orientation component say less than their post (each is its
    /// first line, at most 120 characters), counted where each line is made. Observability only:
    /// nothing rendered reads it.
    pub orientation_lines_cut: usize,
}

impl Composition {
    /// `payload`.
    pub fn payload(&self) -> Result<String, OpError> {
        Ok(self
            .components
            .iter()
            .map(Component::rendered)
            .collect::<Result<Vec<_>, _>>()?
            .join("\n\n"))
    }

    /// `governing_ids`: what a run was told governs it, in delivery order, each once.
    pub fn governing_ids(&self) -> Vec<String> {
        let mut seen = HashSet::new();
        self.components
            .iter()
            .filter(|c| c.governs())
            .filter_map(|c| c.source_id.clone())
            .filter(|id| seen.insert(id.clone()))
            .collect()
    }

    /// `sources`: what a delivery record carries about behavioural origin.
    pub fn sources(&self) -> Vec<Py> {
        self.components
            .iter()
            .map(|c| {
                let mut row = dict([
                    ("source_kind", Py::str(&c.source_kind)),
                    ("source_id", Py::opt_str(c.source_id.as_deref())),
                    ("scope", Py::str(&c.scope)),
                ]);
                if let Some(supplied) = c.supplied_as {
                    row.set("supplied_as", Py::str(supplied));
                }
                if let Some(tier) = c.tier {
                    row.set("tier", Py::str(tier));
                }
                if !c.also.is_empty() {
                    row.set("also", Py::List(c.also.iter().map(Py::str).collect()));
                }
                if let Some(activity) = c.activity.as_deref() {
                    row.set("activity", Py::str(activity));
                }
                row
            })
            .collect()
    }
}

/// What `compose` is asked.
#[derive(Clone, Debug, Default)]
pub struct Args<'a> {
    pub conversation: &'a str,
    pub participant: &'a str,
    pub persona: Option<&'a str>,
    /// Governed material named for this invocation, in the order it was named.
    pub behavioural: &'a [String],
    /// What is being asked, which the knowledge channel is matched against.
    pub question: Option<&'a str>,
    /// `<workflow>#<key>`: the step this work was delegated for.
    pub activity: Option<&'a Py>,
    /// The post of the request this run carries.
    pub carrying: Option<&'a str>,
    /// What is being asked now, as a component of its own. Dispatch passes none.
    pub request: &'a str,
}

fn withheld_row(kind: Option<&str>, id: Option<&str>, more: Vec<(&str, Py)>) -> Py {
    let mut row = dict([
        ("source_kind", Py::opt_str(kind)),
        ("source_id", Py::opt_str(id)),
    ]);
    for (name, value) in more {
        row.set(name, value);
    }
    row
}

fn holds(withheld: &[Py], id: &str) -> bool {
    withheld
        .iter()
        .any(|row| row.get("source_id").and_then(Py::as_str) == Some(id))
}

/// What a composition says about where the work is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Frame {
    /// The Conversation's compact orientation, as a run is given it.
    Oriented,
    /// Only how many posts that orientation leaves out: `recall` shows no orientation, and its
    /// `withheld` says the number.
    Counted,
    /// No Conversation (`Brain.compose`): nothing placed at one, and how many are only named.
    Brain,
}

/// How many posts an orientation shows (`recent=4`).
const ORIENTED_POSTS: usize = 4;
/// How many Conversations a Brain orientation names (`conversations=12`).
const NAMED_CONVERSATIONS: usize = 12;
const POSTS: &str = "SELECT COUNT(DISTINCT e.id) FROM entry l JOIN entry e ON e.id = l.link_from \
     WHERE l.link_to = ?1 AND l.link_relation = 'in-conversation' \
       AND +e.family = 'entry' AND +e.def_name = 'contribution'";
const CONVERSATIONS: &str = "SELECT id, seq FROM entry WHERE def_name = 'conversation' \
     AND seq > ?1 AND +family = 'entry' AND link_relation IS NULL ORDER BY seq LIMIT 64";
const SUPERSEDING: &str = "SELECT link_from FROM entry \
     WHERE link_from IN (SELECT value FROM json_each(?1)) AND +link_relation = ?2";
/// By the act, which few rows are: by the Conversation it would walk every act of each.
const DELETED: &str = "SELECT conversation FROM operational \
     WHERE act = 'conversation-deleted' \
       AND +conversation IN (SELECT value FROM json_each(?1))";
const FRAME_STATEMENTS: &[&str] = &[POSTS, CONVERSATIONS, SUPERSEDING, DELETED];

/// How many Conversations a Brain orientation would name: every one once, under its first entry,
/// the permanently deleted left out, at most [`NAMED_CONVERSATIONS`]. Reads only until it has
/// that many.
fn named_conversations(r: &mut Reader<'_>) -> Result<usize, OpError> {
    let superseding = crate::vocabulary::Vocabulary::read(r.scope)?.superseding_relation()?;
    let mut counted = 0;
    let mut after = 0i64;
    while counted < NAMED_CONVERSATIONS {
        let mut ids = Vec::new();
        r.scope
            .query(CONVERSATIONS, &[Param::Integer(after)], &mut |row| {
                ids.push(text(row, 0)?.unwrap_or_default());
                if let Value::Integer(seq) = row.value(1)? {
                    after = seq;
                }
                Ok(Flow::Continue)
            })?;
        if ids.is_empty() {
            break;
        }
        let list = mentis_rules::id_list(ids.iter().map(String::as_str));
        let mut gone = HashSet::new();
        r.scope.query(
            SUPERSEDING,
            &[Param::Text(&list), Param::Text(&superseding)],
            &mut |row| {
                gone.insert(text(row, 0)?.unwrap_or_default());
                Ok(Flow::Continue)
            },
        )?;
        r.scope.query(DELETED, &[Param::Text(&list)], &mut |row| {
            gone.insert(text(row, 0)?.unwrap_or_default());
            Ok(Flow::Continue)
        })?;
        counted += ids.iter().filter(|id| !gone.contains(*id)).count();
    }
    Ok(counted.min(NAMED_CONVERSATIONS))
}

/// How many of a Conversation's posts its orientation leaves out.
fn posts_left_out(r: &mut Reader<'_>, conversation: &str) -> Result<usize, OpError> {
    let mut posts = 0usize;
    r.scope
        .query(POSTS, &[Param::Text(conversation)], &mut |row| {
            if let Value::Integer(found) = row.value(0)? {
                posts = usize::try_from(found).unwrap_or(0);
            }
            Ok(Flow::Continue)
        })?;
    Ok(posts.saturating_sub(ORIENTED_POSTS))
}

/// `Conversations.orientation` as the detailed brief returns it: its keys, in order.
pub(crate) fn oriented_whole(
    scope: &mut dyn ReadScope,
    conversation: &str,
    participant: &str,
) -> Result<Vec<(&'static str, Py)>, OpError> {
    orientation::structured(&mut Reader::new(scope), conversation, participant)
}

/// `current_of`, for an op that follows a reference forward.
pub(crate) fn current_of(scope: &mut dyn ReadScope, reference: &str) -> Result<Current, OpError> {
    Reader::new(scope).current_of(reference)
}

/// `Conversations.governing_now(conversation, (), persona)`: every piece of governing material
/// work here would be delivered and that stands now -- placed at the Conversation (or only on the
/// whole Brain, with no Conversation), placed on the whole Brain, and carried by the Persona it
/// is done as -- sorted.
pub fn governing_now(
    scope: &mut dyn ReadScope,
    conversation: Option<&str>,
    persona: Option<&str>,
) -> Result<Vec<String>, OpError> {
    let mut reader = Reader::new(scope);
    let r = &mut reader;
    let mut holding: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    let mut placed: Vec<String> = Vec::new();
    if let Some(conversation) = conversation.filter(|c| !c.is_empty()) {
        for e in r.placed_procedural(conversation)? {
            placed.push(e.id);
        }
    }
    for place in r.whole_brain()? {
        for e in r.placed_procedural(&place)? {
            placed.push(e.id);
        }
    }
    for id in placed {
        if r.stands(&id)?.0 {
            holding.insert(id);
        }
    }
    if let Some(persona) = persona.filter(|p| !p.is_empty())
        && let Some(entry) = r.entry(persona)?
        && r.stands(persona)?.0
        && entry.is("persona")
    {
        for e in r.placed_procedural(persona)? {
            if r.stands(&e.id)?.0 {
                holding.insert(e.id);
            }
        }
    }
    Ok(holding.into_iter().collect())
}

/// `Conversations.compose`.
pub fn compose(scope: &mut dyn ReadScope, args: &Args<'_>) -> Result<Composition, OpError> {
    composed(scope, args, Frame::Oriented, None)
}

/// [`compose`] with the Brain's directory at hand, for the words a cited artifact range quotes:
/// without it a composition whose knowledge cites a short range says that channel is unread.
pub fn compose_with_files(
    scope: &mut dyn ReadScope,
    args: &Args<'_>,
    files: &Path,
) -> Result<Composition, OpError> {
    composed(scope, args, Frame::Oriented, Some(files))
}

/// The composition `recall` shows: no orientation is read, and the Brain's files are at hand for
/// a cited artifact's quoted words.
pub(crate) fn compose_for_recall(
    scope: &mut dyn ReadScope,
    args: &Args<'_>,
    frame: Frame,
    files: Option<&Path>,
) -> Result<Composition, OpError> {
    composed(scope, args, frame, files)
}

/// Arguments for `GET /api/context` (`web/__init__.py`, `path == "/api/context"`).
#[derive(Clone)]
pub struct ContextPreviewArgs {
    pub conversation: Option<String>,
    pub participant: Option<String>,
    pub persona: Option<String>,
    pub topic: Option<String>,
    pub behavioural: Vec<String>,
    pub material: Vec<String>,
    pub request: String,
    pub work: Option<String>,
    pub recent: Option<i64>,
    pub corpus_id: String,
    pub brain_root: std::path::PathBuf,
    pub overlay: crate::overlay::Overlay,
}

/// What `GET /api/context` answered, including Python's own error shapes so no-Python servers
/// match Python on invalid ids or topics without forwarding.
#[derive(Debug)]
pub enum ContextPreviewRow {
    Answered(Py),
    ValueError(String),
    IndexError,
}

impl serde::Serialize for ContextPreviewRow {
    fn serialize<S: serde::Serializer>(&self, to: S) -> Result<S::Ok, S::Error> {
        match self {
            ContextPreviewRow::Answered(py) => to.serialize_str(&py.dumps()),
            ContextPreviewRow::ValueError(why) => to.serialize_str(why),
            ContextPreviewRow::IndexError => to.serialize_str("IndexError"),
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct ContextPreview;

impl crate::ReadOp for ContextPreview {
    type Args = ContextPreviewArgs;
    type Row = ContextPreviewRow;
    const NAME: &'static str = "context-preview";
    const BUDGET: crate::Budget = crate::Budget { statements: 256 };
    const READS_ERASED: bool = true;

    fn read(
        &self,
        scope: &mut dyn ReadScope,
        req: &crate::ReadRequest<ContextPreviewArgs>,
    ) -> Result<crate::ReadAnswer<ContextPreviewRow>, OpError> {
        let a = &req.args;
        let row = compose_preview(scope, a)?;
        Ok(crate::ReadAnswer {
            rows: vec![row],
            as_of: scope.position(),
            more: None,
            not_searched: Vec::new(),
        })
    }
}

fn compose_preview(
    scope: &mut dyn ReadScope,
    a: &ContextPreviewArgs,
) -> Result<ContextPreviewRow, OpError> {
    // Check missing Persona up front so Python's `IndexError` is reproduced directly.
    if let Some(persona) = a.persona.as_deref() {
        let mut probe = Reader::new(scope);
        if probe.entry(persona)?.is_none() {
            return Ok(ContextPreviewRow::IndexError);
        }
    }
    let inner_args = Args {
        conversation: a.conversation.as_deref().unwrap_or(""),
        participant: a.participant.as_deref().unwrap_or(""),
        persona: a.persona.as_deref(),
        behavioural: &a.behavioural,
        question: a.work.as_deref(),
        activity: None,
        carrying: None,
        request: &a.request,
    };
    let mode = if a.conversation.is_some() {
        ComposeMode::PreviewConversation {
            participant: a.participant.as_deref(),
            recent: a.recent.unwrap_or(ORIENTED_POSTS as i64),
            topic: a.topic.as_deref(),
        }
    } else {
        ComposeMode::PreviewBrain {
            corpus_id: &a.corpus_id,
            participant: a.participant.as_deref(),
            recent: a.recent.unwrap_or(3),
            overlay: &a.overlay,
        }
    };
    let comp = match composed_inner(scope, &inner_args, &a.material, mode, Some(&a.brain_root)) {
        Ok(comp) => comp,
        Err(OpError::NotFound { .. }) => return Ok(ContextPreviewRow::IndexError),
        Err(OpError::BadRequest { why }) => return Ok(ContextPreviewRow::ValueError(why)),
        Err(other) => return Err(other),
    };
    if let Some(why) = comp.knowledge_unread {
        return Err(OpError::NotOwned { why });
    }
    let payload_chars = comp.payload()?.chars().count();
    let components: Vec<Py> = comp
        .components
        .iter()
        .map(|c| {
            let mut fields = vec![
                ("source_kind".to_owned(), Py::str(&c.source_kind)),
                ("source_id".to_owned(), Py::opt_str(c.source_id.as_deref())),
                ("scope".to_owned(), Py::str(&c.scope)),
                ("text".to_owned(), Py::str(&c.text)),
                ("why".to_owned(), Py::str(&c.why)),
                ("about".to_owned(), Py::str(&c.about)),
            ];
            if !c.title.is_empty() {
                fields.push(("title".to_owned(), Py::str(&c.title)));
            }
            if !c.also.is_empty() {
                fields.push((
                    "also".to_owned(),
                    Py::List(c.also.iter().map(Py::str).collect()),
                ));
            }
            fields.push(("tier".to_owned(), Py::opt_str(c.tier)));
            if let Some(trailer) = c.trailer.as_ref().filter(|t| t.truthy()) {
                fields.push(("trailer".to_owned(), trailer.clone()));
            }
            Py::Dict(fields)
        })
        .collect();
    let conflicts: Vec<Py> = comp
        .conflicts
        .iter()
        .map(|k| {
            let names: Vec<Py> = k
                .components
                .iter()
                .map(|&idx| {
                    let c = &comp.components[idx];
                    let label = c
                        .source_id
                        .as_deref()
                        .filter(|s| !s.is_empty())
                        .unwrap_or(&c.source_kind);
                    Py::str(label)
                })
                .collect();
            dict([("about", Py::str(&k.about)), ("components", Py::List(names))])
        })
        .collect();
    let mut out = vec![(
        "scope".to_owned(),
        Py::str(if a.conversation.is_some() {
            "conversation"
        } else {
            "brain"
        }),
    )];
    if let Some(work) = a.work.as_deref().filter(|w| !w.is_empty()) {
        out.push(("work".to_owned(), Py::str(work)));
    }
    out.push(("components".to_owned(), Py::List(components)));
    out.push(("conflicts".to_owned(), Py::List(conflicts)));
    out.push(("withheld".to_owned(), Py::List(comp.withheld)));
    out.push(("payload_chars".to_owned(), Py::int(payload_chars)));
    Ok(ContextPreviewRow::Answered(Py::Dict(out)))
}

enum ComposeMode<'a> {
    Frame(Frame),
    PreviewConversation {
        participant: Option<&'a str>,
        recent: i64,
        topic: Option<&'a str>,
    },
    PreviewBrain {
        corpus_id: &'a str,
        participant: Option<&'a str>,
        recent: i64,
        overlay: &'a crate::overlay::Overlay,
    },
}

fn composed(
    scope: &mut dyn ReadScope,
    args: &Args<'_>,
    frame: Frame,
    files: Option<&Path>,
) -> Result<Composition, OpError> {
    composed_inner(scope, args, &[], ComposeMode::Frame(frame), files)
}

fn composed_inner(
    scope: &mut dyn ReadScope,
    args: &Args<'_>,
    material: &[String],
    mode: ComposeMode<'_>,
    files: Option<&Path>,
) -> Result<Composition, OpError> {
    let mut reader = Reader::new(scope);
    let r = &mut reader;
    let mut components: Vec<Component> = Vec::new();
    let mut withheld: Vec<Py> = Vec::new();
    let conversation = args.conversation;

    if let Some(persona) = args.persona {
        let p = r
            .entry(persona)?
            .ok_or_else(|| not_owned("a Persona the record does not hold"))?;
        let name = text_of(&p.body, "name")?.ok_or_else(|| not_owned("a Persona with no name"))?;
        let why_not_persona = r.why_not(persona)?;
        match why_not_persona {
            Some(why) => withheld.push(withheld_row(
                Some("persona"),
                Some(persona),
                vec![("why", Py::str(why))],
            )),
            None => {
                let mut c = Component::new(
                    "persona",
                    Some(persona),
                    PERSONA_SCOPE,
                    r.said_with_links(&p)?,
                    format!("the participant is operating as {name}"),
                );
                c.about = text_of(&p.body, "about")?.unwrap_or_default();
                c.supplied_as = r.supplied_as("persona")?;
                c.title = r.title_of(&p)?;
                components.push(c);
            }
        }
        // WHAT THE PERSONA CARRIES, right after it.
        let carried_scope = format!("persona:{persona}");
        let carried = if p.is_node() && p.is("persona") {
            r.placed_procedural(persona)?
        } else {
            Vec::new()
        };
        for ins in carried {
            let kind = ins.kind_of().to_owned();
            let why_not = match (r.why_not(&ins.id)?, why_not_persona) {
                (Some(why), _) => Some(why),
                (None, Some("superseded")) => {
                    Some("carried by a Persona that does not stand (superseded)")
                }
                (None, Some(_)) => Some("carried by a Persona that is not established"),
                (None, None) => None,
            };
            if let Some(why) = why_not {
                withheld.push(withheld_row(
                    Some(&kind),
                    Some(&ins.id),
                    vec![("scope", Py::str(&carried_scope)), ("why", Py::str(why))],
                ));
                continue;
            }
            let mut c = Component::new(
                &kind,
                Some(&ins.id),
                &carried_scope,
                r.said_with_links(&ins)?,
                format!("carried by the Persona {name} this participant is operating as"),
            );
            c.about = text_of(&ins.body, "about")?.unwrap_or_default();
            c.supplied_as = r.supplied_as(&kind)?;
            c.title = r.title_of(&ins)?;
            components.push(c);
        }
    }

    // Durable behavioural material named explicitly for this invocation.
    for named in args.behavioural {
        let mut eid = named.clone();
        let Some(mut item) = r.entry(&eid)? else {
            withheld.push(withheld_row(
                None,
                Some(&eid),
                vec![("why", Py::str("not in this record"))],
            ));
            continue;
        };
        let (_, superseded) = r.stands(&eid)?;
        let mut why_named = "named explicitly for this invocation".to_owned();
        if superseded {
            let now = r.current_of(&eid)?;
            if let Some(successor) = now.entry.filter(|entry| now.stands && *entry != eid) {
                // NAMED, AND SINCE REPLACED: the successor governs in its place.
                withheld.push(withheld_row(
                    Some(item.kind_of()),
                    Some(&eid),
                    vec![
                        ("why", Py::str("superseded")),
                        ("superseded_by", Py::str(&successor)),
                        ("delivered_instead", Py::str(&successor)),
                    ],
                ));
                why_named.push_str(&format!(" (as {eid}, which it supersedes)"));
                item = r
                    .entry(&successor)?
                    .ok_or_else(|| not_owned("a successor that moved while it was read"))?;
                eid = successor;
            }
        }
        if let Some(why) = r.why_not(&eid)? {
            withheld.push(withheld_row(
                Some(item.kind_of()),
                Some(&eid),
                vec![("why", Py::str(why))],
            ));
            continue;
        }
        // NAMED AND ALSO CARRIED BY THE PERSONA: delivered once, saying it was named too.
        if let Some(held) = components
            .iter_mut()
            .find(|c| c.source_id.as_deref() == Some(eid.as_str()))
        {
            if !held.also.iter().any(|scope| scope == NAMED_SCOPE) {
                held.also.push(NAMED_SCOPE.to_owned());
            }
            continue;
        }
        let kind = item.kind_of().to_owned();
        let mut c = Component::new(
            &kind,
            Some(&eid),
            NAMED_SCOPE,
            r.said_with_links(&item)?,
            why_named,
        );
        c.about = text_of(&item.body, "about")?.unwrap_or_default();
        c.supplied_as = r.supplied_as(&kind)?;
        c.title = r.title_of(&item)?;
        components.push(c);
    }

    // What is placed here and directs work.
    let here_scope = format!("conversation:{conversation}");
    let placed_here = match mode {
        ComposeMode::Frame(Frame::Brain) | ComposeMode::PreviewBrain { .. } => Vec::new(),
        ComposeMode::Frame(Frame::Oriented | Frame::Counted)
        | ComposeMode::PreviewConversation { .. } => r.placed_procedural(conversation)?,
    };
    for ins in placed_here {
        let kind = ins.kind_of().to_owned();
        if let Some(why) = r.why_not(&ins.id)? {
            if !holds(&withheld, &ins.id) {
                withheld.push(withheld_row(
                    Some(&kind),
                    Some(&ins.id),
                    vec![("why", Py::str(why))],
                ));
            }
            continue;
        }
        if let Some(held) = components
            .iter_mut()
            .find(|c| c.source_id.as_deref() == Some(ins.id.as_str()))
        {
            held.also.push(here_scope.clone());
            continue;
        }
        let mut c = Component::new(
            &kind,
            Some(&ins.id),
            &here_scope,
            r.said_with_links(&ins)?,
            "durable material placed at this conversation".to_owned(),
        );
        c.about = text_of(&ins.body, "about")?.unwrap_or_default();
        c.supplied_as = r.supplied_as(&kind)?;
        c.title = r.title_of(&ins)?;
        components.push(c);
    }

    // And what is placed on the whole Brain.
    let mut everywhere = BTreeMap::new();
    for place in r.whole_brain()? {
        for entry in r.placed_procedural(&place)? {
            everywhere.entry(entry.id.clone()).or_insert(entry);
        }
    }
    for (eid, ins) in everywhere {
        let kind = ins.kind_of().to_owned();
        if let Some(why) = r.why_not(&eid)? {
            if !holds(&withheld, &eid) {
                withheld.push(withheld_row(
                    Some(&kind),
                    Some(&eid),
                    vec![("scope", Py::str(WHOLE_BRAIN_SCOPE)), ("why", Py::str(why))],
                ));
            }
            continue;
        }
        if let Some(held) = components
            .iter_mut()
            .find(|c| c.source_id.as_deref() == Some(eid.as_str()))
        {
            if !held.also.iter().any(|scope| scope == WHOLE_BRAIN_SCOPE) {
                held.also.push(WHOLE_BRAIN_SCOPE.to_owned());
            }
            continue;
        }
        let mut c = Component::new(
            &kind,
            Some(&eid),
            WHOLE_BRAIN_SCOPE,
            r.said_with_links(&ins)?,
            "durable material placed on the whole Brain".to_owned(),
        );
        c.about = text_of(&ins.body, "about")?.unwrap_or_default();
        c.supplied_as = r.supplied_as(&kind)?;
        c.title = r.title_of(&ins)?;
        components.push(c);
    }

    // The step this work was delegated for, after every placement and never merged with one.
    if let Some(activity) = args.activity.filter(|activity| activity.truthy()) {
        let (step, why_not) = activity_step(r, activity)?;
        withheld.extend(why_not);
        components.extend(step);
    }

    // Text supplied for this invocation alone (`material`).
    for m in material {
        components.push(Component::new(
            "invocation",
            None,
            "invocation",
            m.clone(),
            "supplied for this invocation only".to_owned(),
        ));
    }

    // Topic reaches composition only through orientation.
    let mut orientation_lines_cut = 0;
    let left_out = match mode {
        ComposeMode::Frame(Frame::Oriented) => {
            let oriented =
                orientation::orientation(r, conversation, args.participant, args.carrying)?;
            components.push(Component::new(
                "orientation",
                Some(conversation),
                &here_scope,
                oriented.rendered,
                "compact orientation, computed now".to_owned(),
            ));
            orientation_lines_cut = oriented.lines_cut;
            oriented.withheld
        }
        ComposeMode::PreviewConversation {
            participant,
            recent,
            topic,
        } => {
            let oriented = orientation::orientation_with(
                r,
                conversation,
                participant,
                args.carrying,
                recent,
                topic,
            )?;
            components.push(Component::new(
                "orientation",
                Some(conversation),
                &here_scope,
                oriented.rendered,
                "compact orientation, computed now".to_owned(),
            ));
            orientation_lines_cut = oriented.lines_cut;
            oriented.withheld
        }
        ComposeMode::Frame(Frame::Counted) => posts_left_out(r, conversation)?,
        ComposeMode::Frame(Frame::Brain) => {
            let named = named_conversations(r)?;
            withheld.push(withheld_row(
                Some("conversation"),
                None,
                vec![(
                    "why",
                    Py::str(format!(
                        "{named} conversations are named but their contents are not included; ask \
                         each one"
                    )),
                )],
            ));
            0
        }
        ComposeMode::PreviewBrain {
            corpus_id,
            participant,
            recent,
            overlay,
        } => {
            let (rendered, named) = brain_orientation::render_brain_orientation(
                r.scope,
                corpus_id,
                participant,
                recent,
                overlay,
            )?;
            components.push(Component::new(
                "brain-orientation",
                None,
                "brain",
                rendered,
                "compact brain orientation, computed now; names and counts only".to_owned(),
            ));
            withheld.push(withheld_row(
                Some("conversation"),
                None,
                vec![(
                    "why",
                    Py::str(format!(
                        "{named} conversations are named but their contents are not included; ask \
                         each one"
                    )),
                )],
            ));
            0
        }
    };
    if left_out > 0 {
        withheld.push(withheld_row(
            Some("contribution"),
            None,
            vec![(
                "why",
                Py::str(format!(
                    "{left_out} earlier contributions not included in compact orientation"
                )),
            )],
        ));
    }

    if !args.request.is_empty() {
        components.push(Component::new(
            "request",
            None,
            "invocation",
            args.request.to_owned(),
            "what is being asked now".to_owned(),
        ));
    }

    // The knowledge channel: last, and after the request.
    let mut knowledge_unread = None;
    if let Some(question) = args.question.filter(|question| !question.is_empty()) {
        match knowledge::channel(r, question, files) {
            Ok((got, cut)) => {
                components.extend(got);
                withheld.extend(cut);
            }
            Err(OpError::NotOwned { why }) => knowledge_unread = Some(why),
            Err(other) => return Err(other),
        }
    }

    // Governing material carries why it holds and what is challenged.
    let governing: Vec<String> = components
        .iter()
        .filter(|c| c.governs())
        .filter_map(|c| c.source_id.clone())
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    let mut sorted = governing;
    sorted.sort();
    let notes: HashMap<String, Py> = crate::recall::governing_notes(r.scope, &sorted, files)?;
    for c in components.iter_mut().filter(|c| c.governs()) {
        c.tier = Some("governing");
        c.trailer = c.source_id.as_ref().and_then(|id| notes.get(id).cloned());
    }

    let conflicts = conflicts(&components);
    Ok(Composition {
        components,
        conflicts,
        withheld,
        knowledge_unread,
        orientation_lines_cut,
    })
}

/// `activity_step`: the one step of a Workflow a request labelled with `label` is for.
fn activity_step(r: &mut Reader<'_>, label: &Py) -> Result<(Option<Component>, Vec<Py>), OpError> {
    let said = match label {
        Py::Str(said) if said.matches('#').count() == 1 => said,
        _ => {
            return Ok((
                None,
                vec![withheld_row(
                    None,
                    None,
                    vec![
                        ("activity", label.clone()),
                        (
                            "why",
                            Py::str(
                                "the recorded activity is not \"<workflow>#<key>\", so no step \
                                 is delivered",
                            ),
                        ),
                    ],
                )],
            ));
        }
    };
    let (reference, key) = said.split_once('#').unwrap();
    let (reference, key) = (python::strip(reference), python::strip(key));
    let now = r.current_of(reference)?;
    let named = r.entry(reference)?;
    let kind = named.as_ref().map(|entry| entry.kind_of().to_owned());
    let Some(current) = now.entry.clone().filter(|_| now.stands) else {
        return Ok((
            None,
            vec![withheld_row(
                kind.as_deref(),
                Some(now.entry.as_deref().unwrap_or(reference)),
                vec![
                    ("activity", Py::str(said)),
                    (
                        "why",
                        Py::str(format!(
                            "the Workflow this work's step is from has no standing version \
                             ({}), so no step is delivered",
                            now.why.unwrap_or("None")
                        )),
                    ),
                ],
            )],
        ));
    };
    let mut withheld = Vec::new();
    let mut why = format!("the step of this Workflow this work was delegated for (activity {key})");
    if current != reference {
        withheld.push(withheld_row(
            kind.as_deref(),
            Some(reference),
            vec![
                ("activity", Py::str(said)),
                ("why", Py::str("superseded")),
                ("superseded_by", Py::str(&current)),
                ("delivered_instead", Py::str(&current)),
            ],
        ));
        why.push_str(&format!(
            ", from its current version (named as {reference}, which it supersedes)"
        ));
    }
    let entry = r
        .entry(&current)?
        .ok_or_else(|| not_owned("a Workflow that moved while it was read"))?;
    let rows = r.activities_of(&entry)?;
    let Some(row) = rows
        .iter()
        .find(|row| row.get("key").and_then(Py::as_str) == Some(key))
    else {
        let shown = reader::repr(key);
        withheld.push(withheld_row(
            Some(entry.kind_of()),
            Some(&entry.id),
            vec![
                ("activity", Py::str(said)),
                (
                    "why",
                    Py::str(format!(
                        "its standing version has no activity keyed {shown}, so no step is \
                         delivered"
                    )),
                ),
            ],
        ));
        return Ok((None, withheld));
    };
    let name = stripped_or_empty(entry.body.get("name"))?;
    let mut lines = vec![format!(
        "Your step in this Workflow ({key}): {}",
        stripped_or_empty(row.get("what"))?
    )];
    lines.extend(step_completeness(&entry.id, row, &entry.body)?);
    let done = stripped_or_empty(row.get("done_when"))?;
    if !done.is_empty() {
        lines.push(format!("Done when: {done}"));
    }
    let kind = entry.kind_of().to_owned();
    let mut c = Component::new(&kind, Some(&entry.id), NAMED_SCOPE, lines.join("\n"), why);
    c.supplied_as = r.supplied_as(&kind)?;
    c.title = name;
    c.activity = Some(format!("{}#{key}", entry.id));
    c.step_done_when = (!done.is_empty()).then_some(done);
    Ok((Some(c), withheld))
}

/// `_step_completeness`: WHAT ELSE OF ITS WORKFLOW BINDS ONE STEP (delivery correction C3): the
/// step's own flags, as `said_activities` says them to the carrier, the decisions the Workflow
/// reserves, and the Workflow's own completion and interruption, which apply to every participant
/// of it. Its text and evidence stay by reference (`resolve`). Nothing is inferred.
fn step_completeness(workflow: &str, row: &Py, body: &Py) -> Result<Vec<String>, OpError> {
    let mut lines = Vec::new();
    if row.get("coordinates").is_some_and(Py::truthy) {
        lines.push(
            "Coordinates: carrying it out takes work this run does not carry (such as picking \
             up discovered work), which needs the request to have been granted `coordinate`"
                .to_owned(),
        );
    }
    if let Some(tier) = row.get("default_tier").filter(|v| v.truthy()) {
        lines.push(format!("Default tier: {}", reader::python_str(tier)?));
    }
    if row.get("authority_sensitive").is_some_and(Py::truthy) {
        lines.push("Authority-sensitive: its work needs frontier, high".to_owned());
    }
    let decisions: Vec<&str> = match body.get("decisions") {
        Some(Py::List(items)) => items
            .iter()
            .filter_map(Py::as_str)
            .map(python::strip)
            .filter(|d| !d.is_empty())
            .collect(),
        _ => Vec::new(),
    };
    if !decisions.is_empty() {
        lines.push(
            "Decisions this Workflow reserves (ask with `request_decision`; never make them \
             yourself):"
                .to_owned(),
        );
        lines.extend(decisions.iter().map(|d| format!("- {d}")));
    }
    for (key, label) in [
        ("done_when", "The whole Workflow is complete when"),
        ("interrupted", "If the work is interrupted"),
    ] {
        if let Some(Py::Str(said)) = body.get(key) {
            let said = python::strip(said);
            if !said.is_empty() {
                lines.push(format!("{label}: {said}"));
            }
        }
    }
    lines.push(format!(
        "The Workflow's text and the evidence it asks for: `resolve` ref={workflow}"
    ));
    Ok(lines)
}

/// `_conflicts`: deterministic, and it decides nothing.
fn conflicts(components: &[Component]) -> Vec<Conflict> {
    let mut by_subject: BTreeMap<String, (String, Vec<usize>)> = BTreeMap::new();
    for (at, c) in components.iter().enumerate() {
        let subject = python::strip(&c.about);
        if subject.is_empty() {
            continue;
        }
        by_subject
            .entry(subject.to_lowercase())
            .or_insert_with(|| (subject.to_owned(), Vec::new()))
            .1
            .push(at);
    }
    by_subject
        .into_values()
        .filter(|(_, group)| {
            group
                .iter()
                .map(|at| components[*at].text.as_str())
                .collect::<HashSet<_>>()
                .len()
                > 1
        })
        .map(|(about, components)| Conflict { about, components })
        .collect()
}
