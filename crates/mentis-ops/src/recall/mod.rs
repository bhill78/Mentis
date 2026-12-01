//! Worker `recall`: what governs a piece of work and what the Brain knows that bears on it
//! (`Surface.recall`, `mentis/worker.py`).
//!
//! **The composition is the composer's** ([`crate::compose`]), as Python's is `compose`'s: the
//! Persona asked for, what is placed at the Conversation and on the whole Brain, and the
//! knowledge the question brings. `recall` shows its three tiers, points to the standing
//! Workflows and Disciplines whose "When it applies" meets the work (`guidance`), and says what
//! was left out.
//!
//! **The knowledge channel is here** ([`channel`], `_knowledge_channel`): adopted knowledge and
//! relevant experience, each ranked as `knowledge._matching` ranks ([`rank`], from the
//! statistics migration `0007-recall-index` keeps) and each cut at its own bound, with what a
//! matched entry brings behind it and each delivered item's trailer ([`ladder`]). Nothing here
//! reads history the question doesn't reach.

mod ladder;
mod rank;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;

use mentis_record::{
    Flow, Id, Param, READ_SCOPE_LIMIT, ReadClass, ReadScope, RecordReader,
};
use mentis_rules::Standing;

use crate::compose::{self, Args as Composed, Frame};
use crate::pyjson::{Py, dict};
use crate::python;
use crate::vocabulary::{KindDefinition, Vocabulary};
use crate::window::Window;
use crate::window::reads::text;
use crate::{Budget, OpError, ReadAnswer, ReadOp, ReadRequest, run};

pub(crate) const ADOPTED_BOUND: usize = 5;
pub(crate) const EXPERIENCE_BOUND: usize = 5;
pub(crate) const EXPERIENCE_SAYS: &str = "recorded, not adopted; weigh it as evidence and check its basis -- \
     it is not an instruction";
const ACT_WORDS: &str = "the words of an act on other material, which travel with it";
const GUIDANCE_KINDS: [&str; 2] = ["workflow", "discipline"];
const PERSONA_NOTE: &str = "This is the Persona this session acts AS: how to behave, and what it \
     carries. It grants nothing -- no tool, permission, isolation or authority. What you may do is \
     your grant's (`orient` says it), and a tool a Persona or Discipline names is not thereby \
     installed or permitted.";

const NODES_OF_KINDS: &str = "SELECT id FROM entry \
     WHERE def_name IN (SELECT value FROM json_each(?1)) AND +family = 'entry' \
       AND link_relation IS NULL ORDER BY seq";

/// The statements this op adds to the door-wide plan guard.
pub const STATEMENTS: &[&[&str]] = &[&[NODES_OF_KINDS], rank::STATEMENTS, ladder::STATEMENTS];

const FUNCTION_WORDS: &[&str] = &[
    "the", "and", "for", "are", "but", "not", "nor", "yet", "you", "your", "yours", "our", "ours",
    "all", "any", "can", "could", "had", "has", "have", "having", "was", "were", "been", "being",
    "does", "did", "done", "will", "would", "shall", "should", "may", "might", "must", "one",
    "its", "his", "her", "hers", "him", "she", "they", "them", "their", "theirs", "this", "that",
    "these", "those", "there", "here", "then", "than", "when", "where", "which", "while", "who",
    "whom", "whose", "what", "why", "how", "with", "without", "within", "into", "onto", "from",
    "upon", "about", "above", "below", "over", "under", "after", "before", "again", "also", "just",
    "only", "some", "such", "each", "both", "very", "more", "most", "other", "others", "own",
    "too", "out", "off", "now", "yes", "because", "until", "unless", "since", "though", "although",
    "whether", "either", "neither", "per", "via",
];

/// `tokens_of`: the question's words, lowercased, distinct, in the order they were said.
pub(crate) fn said_tokens(work: &str) -> Vec<String> {
    let mut seen = HashSet::new();
    work.to_lowercase()
        .split(|c: char| !c.is_ascii_digit() && !c.is_ascii_lowercase())
        .filter(|token| token.len() >= 3 && seen.insert((*token).to_owned()))
        .map(str::to_owned)
        .collect()
}

/// The question's content words: its words less the function words.
pub(crate) fn tokens(work: &str) -> Vec<String> {
    said_tokens(work)
        .into_iter()
        .filter(|token| !FUNCTION_WORDS.contains(&token.as_str()))
        .collect()
}

/// Where `recall` was asked: `if conversation:` and `_conversation_or_refusal`'s first test.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Place {
    /// None named: the whole Brain.
    Brain,
    /// Something was said that names no Conversation (blank, or not text).
    Unnamed,
    /// The id as the caller wrote it.
    At(String),
}

#[derive(Clone, Debug)]
pub struct RecallArgs {
    /// `str(work or "").strip()`, not empty.
    pub work: String,
    pub conversation: Place,
    /// A Persona's id or exact name, where one was asked for.
    pub persona: Option<String>,
    pub full: bool,
    /// The bound per tier, or the refusal's words for a `limit` that isn't one. Said after the
    /// refusals about the Persona and the Conversation, as Python says it.
    pub limit: Result<usize, String>,
}

/// One item the question brought, as the composer's knowledge channel delivers it.
pub(crate) struct Brought {
    pub kind: String,
    pub id: String,
    /// `question:<the words it answered>`.
    pub scope: String,
    pub text: String,
    pub why: String,
    pub adopted: bool,
    pub trailer: Py,
}

/// One matched entry, in Python's order.
struct Match {
    id: String,
    kind: String,
    text: String,
    /// The question's words its statement holds, joined by `+`.
    answered: String,
}

/// One row of the experience tier, before its bound.
struct Offered {
    id: String,
    kind: String,
    text: String,
    answered: String,
    why: String,
}

fn cut(kind: &str, id: &str, tier: &str, rank: usize, answered: &str, says: &str) -> Py {
    let bound = if tier == "adopted" {
        ADOPTED_BOUND
    } else {
        EXPERIENCE_BOUND
    };
    dict([
        ("source_kind", Py::str(kind)),
        ("source_id", Py::str(id)),
        ("tier", Py::str(tier)),
        ("rank", Py::int(rank)),
        (
            "why",
            Py::str(format!(
                "relevant to the question on {answered}, and beyond the bound for it: {says} \
                 {bound} most relevant and this ranked {rank}"
            )),
        ),
    ])
}

/// The text a statement is delivered as.
fn statement_text(held: &ladder::Held) -> Result<Option<String>, OpError> {
    Ok(match held.field("text")? {
        Some(Py::Str(said)) if !python::strip(said).is_empty() => Some(said.clone()),
        _ => None,
    })
}

/// `knowledge._matching`'s rows in Python's order, with what decides each one's tier.
struct Ranked {
    ids: Vec<String>,
    held: HashMap<String, ladder::Held>,
    standing: HashMap<Id, Standing>,
    /// Which of them are the words of an act.
    acts: HashSet<String>,
    vocabulary: Vocabulary,
    kinds: BTreeMap<String, KindDefinition>,
}

/// What the question's content words reach, ranked. `None` where they reach nothing.
fn ranked(scope: &mut dyn ReadScope, wanted: &[String]) -> Result<Option<Ranked>, OpError> {
    if wanted.is_empty() {
        return Ok(None);
    }
    let vocabulary = Vocabulary::read(scope)?;
    let kinds = vocabulary.kinds()?;
    let found = rank::matching(scope, wanted, &kinds)?;
    if found.is_empty() {
        return Ok(None);
    }
    let seqs: Vec<i64> = found.iter().map(|candidate| candidate.seq).collect();
    let mut held: HashMap<String, ladder::Held> = HashMap::with_capacity(found.len());
    let mut by_seq: HashMap<i64, String> = HashMap::with_capacity(found.len());
    for entry in ladder::entries_by_seq(scope, &seqs)? {
        by_seq.insert(entry.seq, entry.id.clone());
        held.insert(entry.id.clone(), entry);
    }
    // Newest first, then most words answered, then weight; append order among equals.
    let mut ordered = Vec::with_capacity(found.len());
    for candidate in found {
        let id = by_seq
            .get(&candidate.seq)
            .ok_or_else(|| OpError::NotOwned {
                why: "recall: an indexed statement the record doesn't hold".into(),
            })?;
        let at = held[id].at();
        ordered.push((candidate, id.clone(), at));
    }
    ordered.sort_by(|left, right| {
        right
            .0
            .weight
            .total_cmp(&left.0.weight)
            .then_with(|| right.0.content.len().cmp(&left.0.content.len()))
            .then_with(|| right.2.total_cmp(&left.2))
            .then_with(|| left.0.seq.cmp(&right.0.seq))
    });
    let ids: Vec<String> = ordered.into_iter().map(|(_, id, _)| id).collect();
    let standing = ladder::standing(scope, &ids)?;
    let acts = ladder::act_words(scope, &ids)?;
    Ok(Some(Ranked {
        ids,
        held,
        standing,
        acts,
        vocabulary,
        kinds,
    }))
}

/// `knowledge.considered`: all the standing propositional material whose words overlap the
/// question, the words of acts left out, in order. Unbounded: the caller owns any budget, since
/// only it can say what it left out.
pub fn considered(scope: &mut dyn ReadScope, question: &str) -> Result<Vec<String>, OpError> {
    Ok(match ranked(scope, &tokens(question))? {
        None => Vec::new(),
        Some(found) => found
            .ids
            .into_iter()
            .filter(|id| ladder::stands(&found.standing, id) && !found.acts.contains(id))
            .collect(),
    })
}

/// `Conversations._knowledge_channel`: what the question brings, adopted first and then
/// experience, and what it brought and cut. `files` is the Brain's directory, for the words a
/// cited artifact range quotes; without it such a quote is Python's.
pub(crate) fn channel(
    scope: &mut dyn ReadScope,
    question: &str,
    files: Option<&Path>,
) -> Result<(Vec<Brought>, Vec<Py>), OpError> {
    let said = said_tokens(question);
    let Some(Ranked {
        ids,
        mut held,
        mut standing,
        acts,
        vocabulary,
        kinds,
    }) = ranked(scope, &tokens(question))?
    else {
        return Ok((Vec::new(), Vec::new()));
    };
    let matched = |held: &HashMap<String, ladder::Held>, id: &str| -> Result<Match, OpError> {
        let entry = &held[id];
        let lowered = rank::statement(&entry.body)?.ok_or_else(|| OpError::NotOwned {
            why: "recall: an indexed statement that says nothing".into(),
        })?;
        Ok(Match {
            id: entry.id.clone(),
            kind: entry.kind_of().to_owned(),
            text: statement_text(entry)?.unwrap_or_default(),
            answered: said
                .iter()
                .filter(|token| lowered.contains(token.as_str()))
                .cloned()
                .collect::<Vec<_>>()
                .join("+"),
        })
    };

    let mut withheld = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut adopted = Vec::new();
    let mut rank_of = 0;
    for id in &ids {
        if !ladder::stands(&standing, id) || acts.contains(id) {
            continue;
        }
        rank_of += 1;
        seen.insert(id.clone());
        let row = matched(&held, id)?;
        if rank_of > ADOPTED_BOUND {
            withheld.push(cut(
                &row.kind,
                &row.id,
                "adopted",
                rank_of,
                &row.answered,
                "adopted knowledge carries the",
            ));
        } else {
            adopted.push(row);
        }
    }
    let mut recorded = Vec::new();
    for id in &ids {
        if ladder::stands(&standing, id) || ladder::superseded(&standing, id) {
            continue;
        }
        if !seen.insert(id.clone()) {
            continue;
        }
        let row = matched(&held, id)?;
        if acts.contains(id) {
            withheld.push(dict([
                ("source_kind", Py::str(&row.kind)),
                ("source_id", Py::str(&row.id)),
                ("tier", Py::str("experience")),
                (
                    "why",
                    Py::str(format!(
                        "relevant to the question on {}, and not delivered as experience: \
                         {ACT_WORDS}",
                        row.answered
                    )),
                ),
            ]));
            continue;
        }
        recorded.push(row);
    }

    // The neighbourhood of every matched item on either tier, read for all of them at once and
    // taken in order: the adopted ones' lead the tier, each recorded match's follow it.
    let parents: Vec<String> = adopted
        .iter()
        .chain(&recorded)
        .map(|row| row.id.clone())
        .collect();
    let mut neighbourhoods = ladder::neighbourhoods(scope, &parents)?;
    let nearby: Vec<String> = neighbourhoods
        .values()
        .flatten()
        .map(|neighbour| neighbour.id.clone())
        .filter(|id| !seen.contains(id))
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    let near = ladder::entries(scope, &nearby)?;
    standing.extend(ladder::standing(scope, &nearby)?);
    let near_acts = ladder::act_words(scope, &nearby)?;
    let mut offered: Vec<Offered> = Vec::new();
    let mut brought_by = |scope: &mut dyn ReadScope,
                          parent: &str,
                          answered: &str,
                          offered: &mut Vec<Offered>,
                          withheld: &mut Vec<Py>|
     -> Result<(), OpError> {
        for neighbour in neighbourhoods.remove(parent).unwrap_or_default() {
            if seen.contains(&neighbour.id) {
                continue;
            }
            let Some(entry) = near.get(&neighbour.id) else {
                continue;
            };
            let kind = entry.kind_of();
            let propositional = match kinds.get(kind) {
                Some(definition) => definition.knowing.string()?.as_deref() == Some("that"),
                None => false,
            };
            if !propositional {
                continue;
            }
            let Some(words) = statement_text(entry)? else {
                continue;
            };
            seen.insert(neighbour.id.clone());
            if ladder::stands(&standing, &neighbour.id) {
                continue;
            }
            let why_not = if near_acts.contains(&neighbour.id) {
                Some(ACT_WORDS)
            } else {
                ladder::ended_by(scope, entry, &standing)?
            };
            if let Some(why_not) = why_not {
                withheld.push(dict([
                    ("source_kind", Py::str(kind)),
                    ("source_id", Py::str(&neighbour.id)),
                    ("tier", Py::str("experience")),
                    (
                        "why",
                        Py::str(format!(
                            "{} {}, which the question reached, and not delivered as \
                             experience: {why_not}",
                            neighbour.relation, neighbour.via
                        )),
                    ),
                ]));
                continue;
            }
            let how = if neighbour.relation == "derived-from" {
                "concluded from"
            } else {
                "an outcome of"
            };
            offered.push(Offered {
                id: neighbour.id.clone(),
                kind: kind.to_owned(),
                text: words,
                answered: answered.to_owned(),
                why: format!(
                    "{how} {}, which the question reached; {EXPERIENCE_SAYS}",
                    neighbour.via
                ),
            });
        }
        Ok(())
    };
    for row in &adopted {
        brought_by(scope, &row.id, &row.answered, &mut offered, &mut withheld)?;
    }
    for row in recorded {
        let (id, answered) = (row.id.clone(), row.answered.clone());
        offered.push(Offered {
            id: row.id,
            kind: row.kind,
            text: row.text,
            answered: row.answered,
            why: EXPERIENCE_SAYS.to_owned(),
        });
        brought_by(scope, &id, &answered, &mut offered, &mut withheld)?;
    }
    let mut experience = Vec::new();
    for (at, row) in offered.into_iter().enumerate() {
        let rank_of = at + 1;
        if rank_of > EXPERIENCE_BOUND {
            withheld.push(cut(
                &row.kind,
                &row.id,
                "experience",
                rank_of,
                &row.answered,
                "relevant experience carries the",
            ));
        } else {
            experience.push(row);
        }
    }

    let delivered: Vec<String> = adopted
        .iter()
        .map(|row| row.id.clone())
        .chain(experience.iter().map(|row| row.id.clone()))
        .collect();
    for (id, entry) in near {
        held.entry(id).or_insert(entry);
    }
    let mut trailers =
        ladder::trailers(scope, &held, &standing, &delivered, &vocabulary, files)?;
    let mut out = Vec::with_capacity(delivered.len());
    for row in adopted {
        out.push(Brought {
            trailer: trailers.remove(&row.id).unwrap_or(Py::None),
            scope: format!("question:{}", row.answered),
            kind: row.kind,
            id: row.id,
            text: row.text,
            why: "answers the question asked".to_owned(),
            adopted: true,
        });
    }
    for row in experience {
        out.push(Brought {
            trailer: trailers.remove(&row.id).unwrap_or(Py::None),
            scope: format!("question:{}", row.answered),
            kind: row.kind,
            id: row.id,
            text: row.text,
            why: row.why,
            adopted: false,
        });
    }
    Ok((out, withheld))
}

/// `ladder.why_this_holds` for each of these governing items.
pub(crate) fn governing_notes(
    scope: &mut dyn ReadScope,
    ids: &[String],
    files: Option<&Path>,
) -> Result<HashMap<String, Py>, OpError> {
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    let vocabulary = Vocabulary::read(scope)?;
    ladder::why_this_holds(scope, ids, &vocabulary, files)
}

fn nodes_of(
    scope: &mut dyn ReadScope,
    kinds: &[&str],
) -> Result<Vec<ladder::Held>, OpError> {
    let list = mentis_rules::id_list(kinds.iter().copied());
    let mut ids = Vec::new();
    scope.query(NODES_OF_KINDS, &[Param::Text(&list)], &mut |row| {
        ids.push(text(row, 0)?.unwrap_or_default());
        Ok(Flow::Continue)
    })?;
    let mut held = ladder::entries(scope, &ids)?;
    Ok(ids.iter().filter_map(|id| held.remove(id)).collect())
}

/// `guidance`: standing Workflows and Disciplines whose "When it applies" meets the work, by
/// reference.
pub(crate) fn guidance(scope: &mut dyn ReadScope, work: &str) -> Result<Vec<Py>, OpError> {
    let wanted = tokens(work);
    if wanted.is_empty() {
        return Ok(Vec::new());
    }
    let need = if wanted.len() > 2 { 2 } else { 1 };
    let mut met = Vec::new();
    for entry in nodes_of(scope, &GUIDANCE_KINDS)? {
        let Some(Py::Str(about)) = entry.field("about")? else {
            continue;
        };
        let lowered = about.to_lowercase();
        let words: Vec<Py> = wanted
            .iter()
            .filter(|token| lowered.contains(token.as_str()))
            .map(Py::str)
            .collect();
        if words.len() >= need {
            met.push((entry, words));
        }
    }
    let ids: Vec<String> = met.iter().map(|(entry, _)| entry.id.clone()).collect();
    let standing = ladder::standing(scope, &ids)?;
    // Workflows first, each Kind in append order (the sort is stable).
    met.sort_by_key(|(entry, _)| entry.kind_of() != GUIDANCE_KINDS[0]);
    let mut out = Vec::new();
    for (entry, words) in met {
        if !ladder::stands(&standing, &entry.id) {
            continue;
        }
        let said = |name: &str| -> Result<Py, OpError> {
            Ok(entry
                .field(name)?
                .filter(|value| value.truthy())
                .cloned()
                .unwrap_or_else(|| Py::str("")))
        };
        out.push(dict([
            ("id", Py::str(&entry.id)),
            ("kind", Py::str(entry.kind_of())),
            ("name", said("name")?),
            ("about", said("about")?),
            ("met_by", Py::List(words)),
        ]));
    }
    Ok(out)
}

fn shown(text: &str) -> Result<String, OpError> {
    python::repr(text).ok_or_else(|| OpError::NotOwned {
        why: "recall: words Python would represent differently".into(),
    })
}

fn refusal(why: impl Into<String>) -> Py {
    dict([
        ("refused", Py::Bool(true)),
        ("asked", Py::str("recall")),
        ("why_not", Py::Str(why.into())),
    ])
}

/// `standing_material(surface, ref, kind, by_name=…)`: the standing `kind` entry `ref` means, as
/// an answer names it (`{entry, [named, superseded_by, note,] name}`), or why there is none. An id
/// is followed forward; a name, where one may be given, is exact and matches standing entries only.
pub fn standing_material(
    scope: &mut dyn ReadScope,
    asked: &str,
    kind: &str,
    by_name: bool,
) -> Result<Result<(String, Py), String>, OpError> {
    let reference = python::strip(asked);
    if reference.is_empty() {
        return Ok(Err(format!("name a {kind}")));
    }
    let got = if reference.starts_with("ent-") {
        ladder::entries(scope, &[reference.to_owned()])?.remove(reference)
    } else {
        None
    };
    let mut out: Vec<(&str, Py)> = Vec::new();
    let entry = match got {
        Some(held) => {
            if held.kind.as_deref() != Some(kind) || held.is_link {
                let held_as = match held.kind.as_deref() {
                    Some(held_as) => shown(held_as)?,
                    None => "None".to_owned(),
                };
                return Ok(Err(format!(
                    "{reference} is {held_as} material, not a {kind}"
                )));
            }
            let current = compose::current_of(scope, reference)?;
            let Some(now) = current.entry.filter(|_| current.stands) else {
                return Ok(Err(format!(
                    "{reference} does not stand ({}); nothing that does not stand governs work",
                    current.why.unwrap_or("None")
                )));
            };
            out.push(("entry", Py::str(&now)));
            if now != reference {
                out.push(("named", Py::str(reference)));
                out.push(("superseded_by", Py::str(&now)));
                out.push((
                    "note",
                    Py::str(format!(
                        "{reference} was superseded; its standing successor {now} is delivered \
                         in its place"
                    )),
                ));
            }
            now
        }
        None => {
            let mut named = Vec::new();
            if by_name {
                for held in nodes_of(scope, &[kind])? {
                    if held.field("name")?.and_then(Py::as_str) == Some(reference) {
                        named.push(held.id);
                    }
                }
            }
            let standing = ladder::standing(scope, &named)?;
            named.retain(|id| ladder::stands(&standing, id));
            if named.len() != 1 {
                let quoted = shown(reference)?;
                return Ok(Err(if named.is_empty() {
                    let how = if by_name {
                        " (an id or its exact name)"
                    } else {
                        " (its id)"
                    };
                    format!("{quoted} is no standing {kind} in this record{how}")
                } else {
                    format!(
                        "{} standing {kind}s are named {quoted} ({}); name one by id",
                        named.len(),
                        named.join(", ")
                    )
                }));
            }
            let found = named.remove(0);
            out.push(("entry", Py::str(&found)));
            found
        }
    };
    let held = ladder::entries(scope, std::slice::from_ref(&entry))?;
    let name = match held.get(&entry) {
        Some(held) => held.field("name")?.filter(|name| name.truthy()).cloned(),
        None => None,
    };
    out.push(("name", name.unwrap_or_else(|| Py::str(""))));
    let mut wearing = Py::Dict(Vec::new());
    for (field, value) in out {
        wearing.set(field, value);
    }
    Ok(Ok((entry, wearing)))
}

/// Whether the record holds a Conversation under this id (`_is_kind`).
fn is_conversation(scope: &mut dyn ReadScope, id: &str) -> Result<bool, OpError> {
    Ok(ladder::entries(scope, &[id.to_owned()])?
        .get(id)
        .is_some_and(|held| {
            held.family == "entry" && held.kind.as_deref() == Some("conversation")
        }))
}

struct Recall<'a> {
    window: Option<&'a Window>,
}

impl Recall<'_> {
    fn answer(&self, scope: &mut dyn ReadScope, args: &RecallArgs) -> Result<Py, OpError> {
        let wearing = match &args.persona {
            None => None,
            Some(asked) => match standing_material(scope, asked, "persona", true)? {
                Ok(wearing) => Some(wearing),
                Err(why) => return Ok(refusal(why)),
            },
        };
        let conversation = match &args.conversation {
            Place::Brain => None,
            Place::Unnamed => {
                return Ok(refusal(
                    "recall needs `conversation`, a Conversation's ent-... id (`orient` lists \
                     them)",
                ));
            }
            Place::At(said) => {
                let id = python::strip(said);
                if id.is_empty() {
                    return Ok(refusal(
                        "recall needs `conversation`, a Conversation's ent-... id (`orient` \
                         lists them)",
                    ));
                }
                if !is_conversation(scope, id)? {
                    return Ok(refusal(format!(
                        "{} is not a Conversation in this record",
                        shown(said)?
                    )));
                }
                Some(id.to_owned())
            }
        };
        let cap = match &args.limit {
            Ok(cap) => *cap,
            Err(why) => return Ok(refusal(why.clone())),
        };

        let composed = compose::compose_for_recall(
            scope,
            &Composed {
                conversation: conversation.as_deref().unwrap_or(""),
                persona: wearing.as_ref().map(|(id, _)| id.as_str()),
                question: Some(&args.work),
                ..Composed::default()
            },
            match conversation {
                Some(_) => Frame::Counted,
                None => Frame::Brain,
            },
            self.window.map(|window| window.root.as_path()),
        )?;
        if let Some(why) = composed.knowledge_unread {
            return Err(OpError::NotOwned { why });
        }
        let mut tiers: BTreeMap<&str, (Vec<Py>, usize)> = BTreeMap::new();
        for component in &composed.components {
            let Some(tier) = component.tier else {
                continue;
            };
            let (rows, omitted) = tiers.entry(tier).or_default();
            if rows.len() >= cap {
                *omitted += 1;
                continue;
            }
            let summary = python::first_line(&component.text, 240);
            let mut row = dict([
                ("id", Py::opt_str(component.source_id.as_deref())),
                ("kind", Py::str(&component.source_kind)),
                (
                    "title",
                    Py::str(if component.title.is_empty() {
                        &summary
                    } else {
                        &component.title
                    }),
                ),
                ("summary", Py::str(&summary)),
                ("why", Py::str(&component.why)),
                (
                    "trailer",
                    component
                        .trailer
                        .clone()
                        .filter(Py::truthy)
                        .unwrap_or_else(|| Py::Dict(Vec::new())),
                ),
            ]);
            if args.full {
                row.set("text", Py::str(&component.text));
            }
            rows.push(row);
        }
        let mut rows = Vec::new();
        let mut omitted = Vec::new();
        for tier in ["governing", "adopted", "experience"] {
            let (held, cut) = tiers.remove(tier).unwrap_or_default();
            rows.push((tier, Py::List(held)));
            omitted.push((tier, Py::int(cut)));
        }
        let mut answer = dict([
            ("work", Py::str(&args.work)),
            ("conversation", Py::opt_str(conversation.as_deref())),
        ]);
        if let Some((_, wearing)) = wearing {
            answer.set("persona", wearing);
            answer.set("persona_note", Py::str(PERSONA_NOTE));
        }
        answer.set("full_text", Py::Bool(args.full));
        answer.set("limit_per_tier", Py::int(cap));
        answer.set("tiers", mapping(rows));
        answer.set("omitted", mapping(omitted));
        answer.set("guidance", Py::List(guidance(scope, &args.work)?));
        answer.set("withheld", Py::List(composed.withheld));
        answer.set(
            "cache",
            dict([("hit", Py::Bool(false)), ("coalesced", Py::Bool(false))]),
        );
        Ok(answer)
    }
}

fn mapping(items: Vec<(&str, Py)>) -> Py {
    let mut out = Py::Dict(Vec::new());
    for (name, value) in items {
        out.set(name, value);
    }
    out
}

impl ReadOp for Recall<'_> {
    type Args = RecallArgs;
    type Row = crate::window::Prepared<Py>;

    const NAME: &'static str = "recall";
    /// The composer reads a few statements for each governing item; the knowledge channel and the
    /// guidance a fixed number.
    const BUDGET: Budget = Budget { statements: 200 };
    /// Knowledge outlives the Conversation it came from (permanent deletion keeps it), so what it
    /// cites may be erased. Python reads those rows as they are, and so does this
    /// (`tests/recall_ranking.rs` holds it to that on a Brain with such a deletion).
    const READS_ERASED: bool = true;

    fn read(
        &self,
        scope: &mut dyn ReadScope,
        request: &ReadRequest<Self::Args>,
    ) -> Result<ReadAnswer<Self::Row>, OpError> {
        let answer = self.answer(scope, &request.args)?;
        Ok(ReadAnswer {
            rows: vec![crate::window::Prepared(answer)],
            as_of: scope.position(),
            more: None,
            not_searched: Vec::new(),
        })
    }
}

/// `recall` as the agent door answers it.
pub fn recall(
    record: &dyn RecordReader,
    class: ReadClass,
    args: RecallArgs,
    window: Option<&Window>,
) -> Result<Py, OpError> {
    let request = ReadRequest {
        args,
        cursor: None,
        limit: None,
        deadline: std::time::Instant::now() + READ_SCOPE_LIMIT,
    };
    let mut answer = run(&Recall { window }, record, class, &request)?;
    let crate::window::Prepared(value) = answer.rows.pop().ok_or_else(|| OpError::NotOwned {
        why: "recall produced no answer".into(),
    })?;
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn content_tokens_match_python_s_split_and_stop_words() {
        assert_eq!(
            tokens("The durable-record, DURABLE path"),
            ["durable", "record", "path"]
        );
        assert!(tokens("the and or xy").is_empty());
        assert_eq!(
            said_tokens("The durable record"),
            ["the", "durable", "record"]
        );
        // `str.lower` before the split: the Kelvin sign is a k, a dotted capital I ends a word.
        assert_eq!(said_tokens("\u{212a}elvin \u{130}stanbul"), ["kelvin", "stanbul"]);
    }
}
