//! The first record-owned slices of worker `recall`.
//!
//! A question with no indexed propositional overlap has complete empty knowledge tiers. Equivalent
//! plain matches whose ranking is provably newest-first supply adopted knowledge and link-free
//! recorded experience with their independent visible bounds. Standing Workflow and Discipline
//! applicability is selected from bounded FTS candidates, and simple current governing material
//! placed on its Conversation or the whole Brain is composed too. Proving the knowledge negative
//! through FTS, and reading placement through indexed scoped links, is independent of unrelated
//! history. Anything richer forwards whole until the corresponding composition source is native;
//! a partial composition must never look like an empty one.

use std::collections::{HashMap, HashSet};

use mentis_record::{Flow, Id, Param, READ_SCOPE_LIMIT, ReadClass, ReadScope, RecordReader, Value};
use mentis_rules::standing_many;

use crate::pyjson::{Py, dict, loads};
use crate::python;
use crate::vocabulary::{Ground, Vocabulary};
use crate::window::Prepared;
use crate::window::reads::{self, text};
use crate::{Budget, OpError, ReadAnswer, ReadOp, ReadRequest, run};

const CONVERSATION: &str = "SELECT 1 FROM entry WHERE id = ?1 AND family = 'entry' \
     AND def_name = 'conversation' AND link_relation IS NULL LIMIT 1";

const CONTRIBUTIONS: &str = "SELECT COUNT(*) FROM entry l JOIN entry e ON e.id = l.link_from \
     WHERE l.link_relation = 'in-conversation' AND l.link_to = ?1 \
       AND e.family = 'entry' AND e.def_name = 'contribution' AND e.link_relation IS NULL";

const WHOLE_BRAIN: &str = "SELECT id FROM entry WHERE def_name = 'whole-brain' \
     AND family = 'entry' AND link_relation IS NULL ORDER BY seq";
const MATERIAL: &str = "SELECT id,def_name,body,seq,attributed_to,recorded_at FROM entry WHERE family = 'entry' \
     AND link_relation IS NULL AND id IN (SELECT value FROM json_each(?1)) ORDER BY seq";
/// Evidence makes the governing trailer non-empty. It is a complete-composition forward until the
/// trailer reader moves; `scoped-to` itself is the placement already being composed.
const OTHER_OUTGOING: &str = "SELECT 1 FROM entry WHERE link_from IN \
     (SELECT value FROM json_each(?1)) AND link_relation IS NOT NULL \
     AND link_relation IN ('derived-from','extracted-from','outcome-of','in-context') LIMIT 1";
/// A link other than establishment or recording can change adoption status, make an entry the
/// words of an act, supply a basis/trailer or bring a derived neighbourhood. Recording provenance
/// itself is read below through the bounded `produced` link and operational-id point lookup.
const KNOWLEDGE_LINK: &str = "SELECT 1 FROM entry WHERE link_relation IS NOT NULL \
     AND link_relation NOT IN ('establishes','produced') AND \
     (link_from IN (SELECT value FROM json_each(?1)) \
      OR link_to IN (SELECT value FROM json_each(?1))) LIMIT 1";

const RECORDING_ACTS: &str = "SELECT l.link_to,o.id,o.at,o.actor,o.act,o.conversation,o.turn, \
     o.execution,o.runtime,o.detail FROM entry l JOIN operational o ON o.id = l.link_from \
     WHERE l.link_relation = 'produced' AND l.link_to IN (SELECT value FROM json_each(?1)) \
     ORDER BY l.seq";

/// Statements whose narrow paths the door-wide EXPLAIN guard must prove even when its real Brain
/// does not happen to contain this recall shape.
pub const STATEMENTS: &[&str] = &[RECORDING_ACTS];

/// Trigram FTS supplies a bounded superset of knowledge and guidance candidates. Composition then
/// narrows them by current Kind, selected field and standing; 65 says the bounded reader must leave
/// the whole answer to Python.
const OVERLAP: &str = "SELECT ref FROM entry_fts_trigram WHERE entry_fts_trigram MATCH ?1 \
     AND family = 'entry' LIMIT 65";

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

#[derive(Clone, Debug)]
pub struct RecallArgs {
    pub work: String,
    pub conversation: String,
    pub full: bool,
    pub limit: usize,
}

#[derive(Clone, Copy, Debug)]
struct Recall;

fn said_tokens(work: &str) -> Vec<String> {
    let mut out = Vec::new();
    for token in work
        .to_ascii_lowercase()
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|token| token.len() >= 3)
    {
        if !out.iter().any(|seen| seen == token) {
            out.push(token.to_owned());
        }
    }
    out
}

fn tokens(work: &str) -> Vec<String> {
    said_tokens(work)
        .into_iter()
        .filter(|token| !FUNCTION_WORDS.contains(&token.as_str()))
        .collect()
}

fn quoted(token: &str) -> String {
    format!("\"{}\"", token.replace('"', "\"\""))
}

fn answer(
    args: &RecallArgs,
    governing: Vec<Py>,
    omitted_governing: usize,
    adopted: Vec<Py>,
    omitted_adopted: usize,
    experience: Vec<Py>,
    omitted_experience: usize,
    guidance: Vec<Py>,
    withheld: Vec<Py>,
) -> Py {
    let tiers = dict([
        ("governing", Py::List(governing)),
        ("adopted", Py::List(adopted)),
        ("experience", Py::List(experience)),
    ]);
    let omitted = dict([
        ("governing", Py::int(omitted_governing)),
        ("adopted", Py::int(omitted_adopted)),
        ("experience", Py::int(omitted_experience)),
    ]);
    dict([
        ("work", Py::str(&args.work)),
        ("conversation", Py::str(&args.conversation)),
        ("full_text", Py::Bool(args.full)),
        ("limit_per_tier", Py::int(args.limit)),
        ("tiers", tiers),
        ("omitted", omitted),
        ("guidance", Py::List(guidance)),
        ("withheld", Py::List(withheld)),
        (
            "cache",
            dict([("hit", Py::Bool(false)), ("coalesced", Py::Bool(false))]),
        ),
    ])
}

struct Material {
    id: String,
    kind: String,
    body: Py,
    seq: i64,
    attributed_to: Option<String>,
    recorded_at: f64,
}

#[derive(Clone, Debug)]
struct RecordingAct {
    id: String,
    at: f64,
    actor: String,
    act: String,
    conversation: Option<String>,
    turn: Option<String>,
    execution: Option<String>,
    runtime: Option<String>,
    detail: Py,
}

fn recording_acts(
    scope: &mut dyn ReadScope,
    ids: &[String],
) -> Result<HashMap<String, RecordingAct>, OpError> {
    let list = mentis_rules::id_list(ids.iter().map(String::as_str));
    let mut raw: HashMap<String, Vec<RecordingAct>> = HashMap::new();
    scope.query(RECORDING_ACTS, &[Param::Text(&list)], &mut |row| {
        let target = text(row, 0)?.unwrap_or_default();
        let at = match row.value(2)? {
            Value::Real(at) => at,
            Value::Integer(at) => at as f64,
            _ => {
                return Err(mentis_record::RecordError::Sqlite {
                    detail: "recording act time is not a number".into(),
                });
            }
        };
        let detail = loads(&text(row, 9)?.unwrap_or_default()).ok_or_else(|| {
            mentis_record::RecordError::Sqlite {
                detail: "recording act detail is not JSON".into(),
            }
        })?;
        raw.entry(target).or_default().push(RecordingAct {
            id: text(row, 1)?.unwrap_or_default(),
            at,
            actor: text(row, 3)?.unwrap_or_default(),
            act: text(row, 4)?.unwrap_or_default(),
            conversation: text(row, 5)?,
            turn: text(row, 6)?,
            execution: text(row, 7)?,
            runtime: text(row, 8)?,
            detail,
        });
        Ok(Flow::Continue)
    })?;
    let mut out = HashMap::new();
    for (target, acts) in raw {
        // `ladder._recording_act`: prefer the named recording acts in contract order and choose the
        // earliest of one kind; otherwise retain the first produced act in append order.
        let picked = ["material-recorded", "material-proposed"]
            .into_iter()
            .find_map(|name| {
                acts.iter()
                    .filter(|act| act.act == name)
                    .min_by(|left, right| left.at.total_cmp(&right.at))
            })
            .or_else(|| acts.first())
            .cloned();
        if let Some(picked) = picked {
            out.insert(target, picked);
        }
    }
    Ok(out)
}

fn material(
    scope: &mut dyn ReadScope,
    ids: &[String],
) -> Result<HashMap<String, Material>, OpError> {
    let list = mentis_rules::id_list(ids.iter().map(String::as_str));
    let mut raw = Vec::new();
    scope.query(MATERIAL, &[Param::Text(&list)], &mut |row| {
        raw.push((
            text(row, 0)?.unwrap_or_default(),
            text(row, 1)?.unwrap_or_default(),
            text(row, 2)?.unwrap_or_default(),
            match row.value(3)? {
                Value::Integer(seq) => seq,
                _ => {
                    return Err(mentis_record::RecordError::Sqlite {
                        detail: "material sequence is not an integer".into(),
                    });
                }
            },
            text(row, 4)?,
            match row.value(5)? {
                Value::Real(at) => at,
                Value::Integer(at) => at as f64,
                _ => {
                    return Err(mentis_record::RecordError::Sqlite {
                        detail: "material recorded_at is not a number".into(),
                    });
                }
            },
        ));
        Ok(Flow::Continue)
    })?;
    let mut out = HashMap::new();
    for (id, kind, body, seq, attributed_to, recorded_at) in raw {
        let body = loads(&body)
            .filter(Py::is_dict)
            .ok_or_else(|| OpError::NotOwned {
                why: "procedural material Python has to read".into(),
            })?;
        out.insert(
            id.clone(),
            Material {
                id,
                kind,
                body,
                seq,
                attributed_to,
                recorded_at,
            },
        );
    }
    Ok(out)
}

struct Relevant {
    adopted: Vec<Py>,
    omitted_adopted: usize,
    experience: Vec<Py>,
    omitted_experience: usize,
    guidance: Vec<Py>,
    withheld: Vec<Py>,
}

/// Classify the bounded FTS candidates. Plain propositions with identical matched content words
/// and statement length have equal BM25 terms, making their order exactly newest-first. Link-free
/// entries then have complete adopted or recorded-experience trailers and independent bounds.
/// Other propositional ranks and linked trailers remain Python's. Workflow and Discipline
/// applicability is complete too; its only selection facts are current standing and substring
/// overlap with `about`.
fn relevant(
    scope: &mut dyn ReadScope,
    said: &[String],
    wanted: &[String],
    ids: &[String],
    cap: usize,
    full: bool,
) -> Result<Relevant, OpError> {
    if ids.is_empty() {
        return Ok(Relevant {
            adopted: Vec::new(),
            omitted_adopted: 0,
            experience: Vec::new(),
            omitted_experience: 0,
            guidance: Vec::new(),
            withheld: Vec::new(),
        });
    }
    if ids.len() >= 65 {
        return Err(OpError::NotOwned {
            why: "more than 64 indexed recall candidates".into(),
        });
    }
    let entries = material(scope, ids)?;
    let vocabulary = Vocabulary::read(scope)?.kinds()?;
    let mut guides = Vec::new();
    let mut propositions = Vec::new();
    for entry in entries.values() {
        let Some(definition) = vocabulary.get(&entry.kind) else {
            continue;
        };
        if definition.knowing.string()?.as_deref() == Some("that") {
            let mut words = String::new();
            for field in ["text", "limits"] {
                if let Some(value) = entry.body.get(field).and_then(Py::as_str) {
                    words.push_str(value);
                    words.push(' ');
                }
            }
            let lowered = words.to_ascii_lowercase();
            if wanted.iter().any(|token| lowered.contains(token)) {
                propositions.push(entry);
            }
        }
        if !matches!(entry.kind.as_str(), "workflow" | "discipline") {
            continue;
        }
        let Some(about) = entry.body.get("about").and_then(Py::as_str) else {
            continue;
        };
        let lowered = about.to_ascii_lowercase();
        let met_by: Vec<&str> = wanted
            .iter()
            .filter(|token| lowered.contains(token.as_str()))
            .map(String::as_str)
            .collect();
        let need = if wanted.len() > 2 { 2 } else { 1 };
        if met_by.len() >= need {
            guides.push((entry, met_by));
        }
    }
    let named: Vec<Id> = guides
        .iter()
        .map(|(entry, _)| Id(entry.id.clone()))
        .chain(propositions.iter().map(|entry| Id(entry.id.clone())))
        .collect();
    let standing = standing_many(scope, &named, None)?;
    let mut adopted = Vec::new();
    let mut withheld = Vec::new();
    if !propositions.is_empty() {
        // Python ranks by matched-word rarity, matched-word count, a statement-length
        // normalisation and then recorded time.  When every candidate has the same matched
        // content words and byte-for-byte ASCII statement length, the first three terms are
        // identical whatever unrelated propositional material exists.  The order is therefore
        // exactly newest first.  Anything else keeps Python's complete ranking.
        let shape = |entry: &Material| {
            let text = entry.body.get("text").and_then(Py::as_str).unwrap_or("");
            let limits = entry
                .body
                .get("limits")
                .and_then(Py::as_str)
                .filter(|value| !value.trim().is_empty())
                .unwrap_or("");
            let lowered = format!("{text} {limits}").to_ascii_lowercase();
            let matched: Vec<&str> = wanted
                .iter()
                .filter(|token| lowered.contains(token.as_str()))
                .map(String::as_str)
                .collect();
            (text.is_ascii() && limits.is_ascii(), lowered.len(), matched)
        };
        let first_shape = shape(propositions[0]);
        if !first_shape.0
            || propositions
                .iter()
                .skip(1)
                .any(|entry| shape(entry) != first_shape)
        {
            return Err(OpError::NotOwned {
                why: "indexed propositional ranking remains Python's".into(),
            });
        }
        propositions.sort_by(|left, right| {
            right
                .recorded_at
                .total_cmp(&left.recorded_at)
                .then_with(|| left.seq.cmp(&right.seq))
        });
    }
    if !propositions.is_empty() {
        let list = mentis_rules::id_list(propositions.iter().map(|entry| entry.id.as_str()));
        let mut linked = false;
        scope.query(KNOWLEDGE_LINK, &[Param::Text(&list)], &mut |_| {
            linked = true;
            Ok(Flow::Stop)
        })?;
        if linked {
            return Err(OpError::NotOwned {
                why: "knowledge with a basis, act, outcome, challenge or neighbourhood remains Python's"
                    .into(),
            });
        }
    }
    let acts = recording_acts(
        scope,
        &propositions
            .iter()
            .map(|entry| entry.id.clone())
            .collect::<Vec<_>>(),
    )?;
    let people: Vec<String> = propositions
        .iter()
        .filter_map(|entry| {
            acts.get(&entry.id)
                .map(|act| act.actor.clone())
                .or_else(|| entry.attributed_to.clone())
        })
        .collect();
    let aliases = crate::views::aliases(scope, &people)?;
    let turns: Vec<&str> = acts
        .values()
        .filter_map(|act| act.turn.as_deref())
        .collect();
    let homes = reads::homes_of(scope, &turns)?;
    let numbers = reads::numbers_of(scope, &homes)?;
    let mut conversations: HashSet<String> = acts
        .values()
        .filter_map(|act| act.conversation.clone())
        .collect();
    conversations.extend(homes.values().cloned());
    let mut personas = HashSet::new();
    for act in acts.values() {
        let Some(persona) = act.detail.get("persona") else {
            continue;
        };
        if matches!(persona, Py::None) {
            continue;
        }
        let Some(persona) = persona.as_str() else {
            return Err(OpError::NotOwned {
                why: "recording provenance with a non-text Persona remains Python's".into(),
            });
        };
        if persona.starts_with("ent-") {
            personas.insert(persona.to_owned());
        }
    }
    let named: Vec<Id> = conversations.iter().cloned().map(Id).collect();
    let names = mentis_rules::name_reads(scope, &named)?;
    let persona_entries = material(scope, &personas.iter().cloned().collect::<Vec<_>>())?;
    let conversation_name = |id: Option<&str>| -> Result<Py, OpError> {
        let Some(id) = id else {
            return Ok(Py::None);
        };
        Ok(match names.get(&Id(id.to_owned())) {
            Some(mentis_rules::NameRead::Named(name)) => Py::str(name),
            Some(mentis_rules::NameRead::Unnamed) | None => Py::None,
            Some(mentis_rules::NameRead::NotPlain) => {
                return Err(OpError::NotOwned {
                    why: "recording provenance with a non-text name remains Python's".into(),
                });
            }
        })
    };
    let persona_name = |id: Option<&str>| -> Result<Py, OpError> {
        let Some(entry) = id.and_then(|id| persona_entries.get(id)) else {
            return Ok(Py::None);
        };
        Ok(match entry.body.get("name") {
            None | Some(Py::None) => Py::None,
            Some(Py::Str(name)) => Py::str(name),
            Some(_) => {
                return Err(OpError::NotOwned {
                    why: "recording provenance with a non-text Persona name remains Python's"
                        .into(),
                });
            }
        })
    };
    let mut ranked_adopted = Vec::new();
    let mut ranked_experience = Vec::new();
    for entry in propositions {
        let state = standing
            .get(&Id(entry.id.clone()))
            .ok_or_else(|| OpError::NotOwned {
                why: "knowledge standing moved while recall read it".into(),
            })?;
        if !state.stands && !state.superseded_by.is_empty() {
            return Err(OpError::NotOwned {
                why: "superseded recorded experience remains Python's".into(),
            });
        }
        let text = entry
            .body
            .get("text")
            .and_then(Py::as_str)
            .filter(|text| !text.trim().is_empty())
            .ok_or_else(|| OpError::NotOwned {
                why: "matching knowledge without plain text remains Python's".into(),
            })?;
        let act = acts.get(&entry.id);
        let participant = act
            .map(|act| act.actor.as_str())
            .or(entry.attributed_to.as_deref());
        let turn = act.and_then(|act| act.turn.as_deref());
        let conversation = act.and_then(|act| {
            act.conversation
                .as_deref()
                .or_else(|| turn.and_then(|turn| homes.get(turn).map(String::as_str)))
        });
        let persona = act
            .and_then(|act| act.detail.get("persona"))
            .and_then(Py::as_str);
        let model = act
            .and_then(|act| act.detail.get("model"))
            .cloned()
            .unwrap_or(Py::None);
        let recorded_by = dict([
            ("participant", Py::opt_str(participant)),
            (
                "alias",
                Py::opt_str(participant.map(|id| aliases.get(id).map_or(id, String::as_str))),
            ),
            (
                "runtime",
                Py::opt_str(act.and_then(|act| act.runtime.as_deref())),
            ),
            ("model", model),
            ("persona", Py::opt_str(persona)),
            ("persona_name", persona_name(persona)?),
            ("conversation", Py::opt_str(conversation)),
            ("conversation_name", conversation_name(conversation)?),
            ("turn", Py::opt_str(turn)),
            (
                "number",
                turn.and_then(|turn| numbers.get(turn))
                    .map_or(Py::None, |number| Py::int(*number)),
            ),
            (
                "execution",
                Py::opt_str(act.and_then(|act| act.execution.as_deref())),
            ),
            ("at", Py::Float(entry.recorded_at)),
            ("act", Py::opt_str(act.map(|act| act.id.as_str()))),
        ]);
        let limits = entry
            .body
            .get("limits")
            .and_then(Py::as_str)
            .filter(|limits| !limits.trim().is_empty());
        let trailer = dict([
            ("recorded_by", recorded_by),
            ("basis", Py::List(Vec::new())),
            ("limits", Py::opt_str(limits)),
            ("outcomes", Py::List(Vec::new())),
            ("outcomes_total", Py::int(0)),
            ("challenges", Py::List(Vec::new())),
            (
                "status",
                Py::str(if state.stands { "adopted" } else { "recorded" }),
            ),
        ]);
        let summary = python::first_line(text, 240);
        let mut row = dict([
            ("id", Py::str(&entry.id)),
            ("kind", Py::str(&entry.kind)),
            ("title", Py::str(&summary)),
            ("summary", Py::str(&summary)),
            (
                "why",
                Py::str(if state.stands {
                    "answers the question asked"
                } else {
                    "recorded, not adopted; weigh it as evidence and check its basis -- it is not an instruction"
                }),
            ),
            ("trailer", trailer),
        ]);
        if full {
            row.set("text", Py::str(text));
        }
        if state.stands {
            ranked_adopted.push((entry, row));
        } else {
            ranked_experience.push((entry, row));
        }
    }
    const ADOPTED_BOUND: usize = 5;
    for (at, (entry, row)) in ranked_adopted.into_iter().enumerate() {
        let rank = at + 1;
        if rank > ADOPTED_BOUND {
            let answered = said
                .iter()
                .filter(|token| {
                    let text = entry.body.get("text").and_then(Py::as_str).unwrap_or("");
                    let limits = entry.body.get("limits").and_then(Py::as_str).unwrap_or("");
                    text.to_ascii_lowercase().contains(token.as_str())
                        || limits.to_ascii_lowercase().contains(token.as_str())
                })
                .cloned()
                .collect::<Vec<_>>()
                .join("+");
            withheld.push(dict([
                ("source_kind", Py::str(&entry.kind)),
                ("source_id", Py::str(&entry.id)),
                ("tier", Py::str("adopted")),
                ("rank", Py::int(rank)),
                (
                    "why",
                    Py::str(format!(
                        "relevant to the question on {answered}, and beyond the bound for it: adopted knowledge carries the 5 most relevant and this ranked {rank}"
                    )),
                ),
            ]));
        } else {
            adopted.push(row);
        }
    }
    let omitted_adopted = adopted.len().saturating_sub(cap);
    adopted.truncate(cap);
    let mut experience = Vec::new();
    const EXPERIENCE_BOUND: usize = 5;
    for (at, (entry, row)) in ranked_experience.into_iter().enumerate() {
        let rank = at + 1;
        if rank > EXPERIENCE_BOUND {
            let answered = said
                .iter()
                .filter(|token| {
                    let text = entry.body.get("text").and_then(Py::as_str).unwrap_or("");
                    let limits = entry.body.get("limits").and_then(Py::as_str).unwrap_or("");
                    text.to_ascii_lowercase().contains(token.as_str())
                        || limits.to_ascii_lowercase().contains(token.as_str())
                })
                .cloned()
                .collect::<Vec<_>>()
                .join("+");
            withheld.push(dict([
                ("source_kind", Py::str(&entry.kind)),
                ("source_id", Py::str(&entry.id)),
                ("tier", Py::str("experience")),
                ("rank", Py::int(rank)),
                (
                    "why",
                    Py::str(format!(
                        "relevant to the question on {answered}, and beyond the bound for it: relevant experience carries the 5 most relevant and this ranked {rank}"
                    )),
                ),
            ]));
        } else {
            experience.push(row);
        }
    }
    let omitted_experience = experience.len().saturating_sub(cap);
    experience.truncate(cap);
    guides.sort_by_key(|(entry, _)| (if entry.kind == "workflow" { 0 } else { 1 }, entry.seq));
    let mut guidance = Vec::new();
    for (entry, met_by) in guides {
        if !standing
            .get(&Id(entry.id.clone()))
            .is_some_and(|state| state.stands)
        {
            continue;
        }
        guidance.push(dict([
            ("id", Py::str(&entry.id)),
            ("kind", Py::str(&entry.kind)),
            (
                "name",
                Py::str(entry.body.get("name").and_then(Py::as_str).unwrap_or("")),
            ),
            (
                "about",
                Py::str(entry.body.get("about").and_then(Py::as_str).unwrap_or("")),
            ),
            (
                "met_by",
                Py::List(met_by.into_iter().map(Py::str).collect()),
            ),
        ]));
    }
    Ok(Relevant {
        adopted,
        omitted_adopted,
        experience,
        omitted_experience,
        guidance,
        withheld,
    })
}

fn governing(
    scope: &mut dyn ReadScope,
    conversation: &str,
    cap: usize,
    full: bool,
) -> Result<(Vec<Py>, usize, Vec<Py>), OpError> {
    let mut whole = Vec::new();
    scope.query(WHOLE_BRAIN, &[], &mut |row| {
        whole.push(text(row, 0)?.unwrap_or_default());
        Ok(Flow::Continue)
    })?;
    let mut targets: Vec<&str> = vec![conversation];
    targets.extend(whole.iter().map(String::as_str));
    let placed = reads::links_to(scope, "scoped-to", &targets)?;
    let placed = reads::in_force(scope, placed)?;
    let whole_set: HashSet<&str> = whole.iter().map(String::as_str).collect();
    let mut here = HashSet::new();
    let mut everywhere = HashSet::new();
    for link in placed {
        if link.to == conversation {
            here.insert(link.from);
        } else if whole_set.contains(link.to.as_str()) {
            everywhere.insert(link.from);
        }
    }
    let mut ids: Vec<String> = here.union(&everywhere).cloned().collect();
    ids.sort();
    if ids.is_empty() {
        return Ok((Vec::new(), 0, Vec::new()));
    }
    let entries = material(scope, &ids)?;
    let vocabulary = Vocabulary::read(scope)?.kinds()?;
    let named: Vec<Id> = ids.iter().cloned().map(Id).collect();
    let standing = standing_many(scope, &named, None)?;

    let list = mentis_rules::id_list(ids.iter().map(String::as_str));
    let mut richer = false;
    scope.query(OTHER_OUTGOING, &[Param::Text(&list)], &mut |_| {
        richer = true;
        Ok(Flow::Stop)
    })?;
    if richer {
        return Err(OpError::NotOwned {
            why: "governing material with evidence needs its trailer".into(),
        });
    }

    let mut ordered: Vec<String> = here.iter().cloned().collect();
    ordered.sort();
    let mut rest: Vec<String> = everywhere.difference(&here).cloned().collect();
    rest.sort();
    ordered.extend(rest);
    let mut rows = Vec::new();
    let mut withheld = Vec::new();
    let mut omitted = 0;
    for id in ordered {
        let entry = entries.get(&id).ok_or_else(|| OpError::NotOwned {
            why: "a placed entry moved while recall read it".into(),
        })?;
        let Some(definition) = vocabulary.get(&entry.kind) else {
            continue;
        };
        if definition.ground()? != Ground::DirectsWork {
            continue;
        }
        // A form changes the component title and may contain reference-valued delivered fields.
        // The existing instruction renderer owns those words; composition will share it next.
        if loads(definition.form.text()).is_some_and(|form| form.truthy()) {
            return Err(OpError::NotOwned {
                why: "formed governance needs the full composer".into(),
            });
        }
        let state = standing
            .get(&Id(id.clone()))
            .ok_or_else(|| OpError::NotOwned {
                why: "standing moved while recall read it".into(),
            })?;
        if !state.incoming.is_empty() {
            return Err(OpError::NotOwned {
                why: "challenged governance needs its trailer".into(),
            });
        }
        let scope_name = if here.contains(&id) {
            "conversation"
        } else {
            "whole-brain"
        };
        if !state.stands {
            let mut held = dict([
                ("source_kind", Py::str(&entry.kind)),
                ("source_id", Py::str(&entry.id)),
                (
                    "why",
                    Py::str(if state.superseded_by.is_empty() {
                        "not established"
                    } else {
                        "superseded"
                    }),
                ),
            ]);
            if !here.contains(&id) {
                held.set("scope", Py::str(scope_name));
                // `scope` precedes `why` in Python's whole-Brain row.
                if let Py::Dict(items) = &mut held {
                    let scope = items.pop().unwrap();
                    items.insert(2, scope);
                }
            }
            withheld.push(held);
            continue;
        }
        let words = crate::conversation_live::content_of(&entry.body, definition)?;
        let summary = python::first_line(&words, 240);
        if rows.len() >= cap {
            omitted += 1;
            continue;
        }
        let why = if here.contains(&id) {
            "durable material placed at this conversation"
        } else {
            "durable material placed on the whole Brain"
        };
        let mut row = dict([
            ("id", Py::str(&entry.id)),
            ("kind", Py::str(&entry.kind)),
            ("title", Py::str(&summary)),
            ("summary", Py::str(&summary)),
            ("why", Py::str(why)),
            (
                "trailer",
                dict([
                    ("why", Py::None),
                    ("supports", Py::List(Vec::new())),
                    ("basis", Py::List(Vec::new())),
                    ("outcomes", Py::List(Vec::new())),
                    ("challenges", Py::List(Vec::new())),
                ]),
            ),
        ]);
        if full {
            row.set("text", Py::str(words));
        }
        rows.push(row);
    }
    Ok((rows, omitted, withheld))
}

impl ReadOp for Recall {
    type Args = RecallArgs;
    type Row = Prepared<Py>;

    const NAME: &'static str = "recall";
    const BUDGET: Budget = Budget { statements: 25 };

    fn read(
        &self,
        scope: &mut dyn ReadScope,
        request: &ReadRequest<Self::Args>,
    ) -> Result<ReadAnswer<Self::Row>, OpError> {
        let args = &request.args;
        let mut exists = false;
        scope.query(
            CONVERSATION,
            &[Param::Text(&args.conversation)],
            &mut |_| {
                exists = true;
                Ok(Flow::Stop)
            },
        )?;
        if !exists {
            return Err(OpError::NotOwned {
                why: "the Conversation refusal is still Python's".into(),
            });
        }

        let mut contributions = 0usize;
        scope.query(
            CONTRIBUTIONS,
            &[Param::Text(&args.conversation)],
            &mut |row| {
                contributions = match row.value(0)? {
                    Value::Integer(n) => {
                        usize::try_from(n).map_err(|_| mentis_record::RecordError::Sqlite {
                            detail: "negative contribution count".into(),
                        })?
                    }
                    _ => {
                        return Err(mentis_record::RecordError::Sqlite {
                            detail: "contribution count is not an integer".into(),
                        });
                    }
                };
                Ok(Flow::Continue)
            },
        )?;

        let said = said_tokens(&args.work);
        let content = tokens(&args.work);
        let mut candidates = Vec::new();
        if !content.is_empty() {
            let query = content
                .iter()
                .map(|t| quoted(t))
                .collect::<Vec<_>>()
                .join(" OR ");
            scope.query(OVERLAP, &[Param::Text(&query)], &mut |row| {
                candidates.push(text(row, 0)?.unwrap_or_default());
                Ok(Flow::Continue)
            })?;
        }
        let relevant = relevant(scope, &said, &content, &candidates, args.limit, args.full)?;

        let (governing, omitted, mut withheld) =
            governing(scope, &args.conversation, args.limit, args.full)?;
        withheld.extend(relevant.withheld);
        if contributions > 4 {
            withheld.push(dict([
                ("source_kind", Py::str("contribution")),
                ("source_id", Py::None),
                (
                    "why",
                    Py::str(format!(
                        "{} earlier contributions not included in compact orientation",
                        contributions - 4
                    )),
                ),
            ]));
        }
        Ok(ReadAnswer {
            rows: vec![Prepared(answer(
                args,
                governing,
                omitted,
                relevant.adopted,
                relevant.omitted_adopted,
                relevant.experience,
                relevant.omitted_experience,
                relevant.guidance,
                withheld,
            ))],
            as_of: scope.position(),
            more: None,
            not_searched: Vec::new(),
        })
    }
}

pub fn recall(
    record: &dyn RecordReader,
    class: ReadClass,
    args: RecallArgs,
) -> Result<Py, OpError> {
    let request = ReadRequest {
        args,
        cursor: None,
        limit: None,
        deadline: std::time::Instant::now() + READ_SCOPE_LIMIT,
    };
    let mut answer = run(&Recall, record, class, &request)?;
    let Prepared(value) = answer.rows.pop().ok_or_else(|| OpError::NotOwned {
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
    }
}
