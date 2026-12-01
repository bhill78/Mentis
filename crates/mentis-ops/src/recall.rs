//! The first record-owned slices of worker `recall`.
//!
//! A question with no indexed propositional overlap has complete empty knowledge tiers. Equivalent
//! plain matches whose ranking is provably newest-first supply adopted knowledge and recorded
//! experience, including their bounded provenance trailers. Standing Workflow and Discipline
//! applicability is selected from bounded FTS candidates, and simple current governing material
//! placed on its Conversation or the whole Brain is composed too. Proving the knowledge negative
//! through FTS, and reading placement through indexed scoped links, is independent of unrelated
//! history. Anything richer forwards whole until the corresponding composition source is native;
//! a partial composition must never look like an empty one.

use std::collections::{BTreeMap, HashMap, HashSet};

use mentis_record::{Flow, Id, Param, READ_SCOPE_LIMIT, ReadClass, ReadScope, RecordReader, Value};
use mentis_rules::standing_many;

use crate::pyjson::{Py, dict, loads};
use crate::python;
use crate::vocabulary::{Ground, KindDefinition, Vocabulary};
use crate::window::Prepared;
use crate::window::reads::{self, text};
use crate::{Budget, OpError, ReadAnswer, ReadOp, ReadRequest, run};

const CONVERSATION: &str = "SELECT 1 FROM entry WHERE id = ?1 AND family = 'entry' \
     AND def_name = 'conversation' AND link_relation IS NULL LIMIT 1";

const CONTRIBUTIONS: &str = "SELECT COUNT(*) FROM entry l JOIN entry e ON e.id = l.link_from \
     WHERE l.link_relation = 'in-conversation' AND l.link_to = ?1 \
       AND e.family = 'entry' AND e.def_name = 'contribution' AND e.link_relation IS NULL";

const WHOLE_BRAIN: &str = "SELECT id FROM entry WHERE def_name = 'whole-brain' \
     AND +family = 'entry' AND link_relation IS NULL ORDER BY seq";
const MATERIAL: &str = "SELECT id,def_name,def_version,body,seq,attributed_to,recorded_at FROM entry WHERE +family = 'entry' \
     AND link_relation IS NULL AND id IN (SELECT value FROM json_each(?1)) ORDER BY seq";
/// A link other than establishment or recording can change adoption status, make an entry the
/// words of an act, supply a basis/trailer or bring a derived neighbourhood. Recording provenance
/// itself is read below through the bounded `produced` link and operational-id point lookup.
const KNOWLEDGE_LINK: &str = "SELECT 1 FROM entry WHERE link_relation IS NOT NULL \
     AND NOT (link_relation IN ('establishes','produced') \
       OR (link_from IN (SELECT value FROM json_each(?1)) \
           AND link_relation IN ('derived-from','extracted-from','outcome-of','in-context')) \
       OR (link_from IN (SELECT value FROM json_each(?1)) AND link_relation = 'supports' \
           AND NOT COALESCE(json_extract(body,'$.sets_aside'),0)) \
       OR (link_to IN (SELECT value FROM json_each(?1)) \
           AND link_relation IN ('proposes','declines','derived-from','outcome-of','disputes','supports','withdraws'))) AND \
     (link_from IN (SELECT value FROM json_each(?1)) \
      OR link_to IN (SELECT value FROM json_each(?1))) LIMIT 1";

const BASIS_LINKS: &str = "SELECT link_from,link_to,link_relation,body FROM entry \
     WHERE link_from IN (SELECT value FROM json_each(?1)) \
       AND link_relation IN ('derived-from','extracted-from','outcome-of','in-context') ORDER BY seq";

const RECORDING_ACTS: &str = "SELECT l.link_to,o.id,o.at,o.actor,o.act,o.conversation,o.turn, \
     o.execution,o.runtime,o.detail FROM entry l JOIN operational o ON o.id = l.link_from \
     WHERE l.link_relation = 'produced' AND l.link_to IN (SELECT value FROM json_each(?1)) \
     ORDER BY l.seq";

const ADOPTION_LINKS: &str = "SELECT link_to,id,link_relation,body,recorded_at FROM entry \
     WHERE link_to IN (SELECT value FROM json_each(?1)) \
       AND link_relation IN ('proposes','declines') ORDER BY seq";

const OUTCOMES: &str = "SELECT l.link_to,e.id,e.body,e.recorded_at FROM entry l JOIN entry e ON e.id = l.link_from \
     WHERE l.link_relation = 'outcome-of' AND l.link_to IN (SELECT value FROM json_each(?1)) \
       AND +e.family = 'entry' AND e.link_relation IS NULL ORDER BY l.seq";

const CHALLENGES: &str = "SELECT link_to,id,link_from,link_relation,body,attributed_to,recorded_at FROM entry \
     WHERE link_relation IN ('disputes','supports','withdraws') \
       AND link_to IN (SELECT value FROM json_each(?1)) ORDER BY seq";
const LEGACY_CHALLENGE_EVIDENCE: &str = "SELECT 1 FROM entry WHERE link_relation = 'supports' \
     AND link_from IN (SELECT value FROM json_each(?1)) LIMIT 1";
const DERIVED_NEIGHBOURS: &str = "SELECT link_to,link_from,recorded_at,seq FROM entry \
     WHERE link_relation = 'derived-from' AND link_to IN (SELECT value FROM json_each(?1)) \
     ORDER BY recorded_at,seq LIMIT 65";
const NEIGHBOUR_OUTCOMES: &str = "SELECT link_to,link_from,recorded_at,seq FROM entry \
     WHERE link_relation = 'outcome-of' AND link_to IN (SELECT value FROM json_each(?1)) \
     ORDER BY recorded_at,seq LIMIT 65";
const SUPPORT_EVIDENCE: &str = "SELECT link_to,link_from,body FROM entry \
     WHERE link_relation = 'supports' AND link_to IN (SELECT value FROM json_each(?1)) ORDER BY seq";
const SUPPORT_DISPUTERS: &str = "SELECT 1 FROM entry WHERE link_relation = 'disputes' \
     AND link_from IN (SELECT value FROM json_each(?1)) LIMIT 1";

/// Statements whose narrow paths the door-wide EXPLAIN guard must prove even when its real Brain
/// does not happen to contain this recall shape.
pub const STATEMENTS: &[&str] = &[
    RECORDING_ACTS,
    BASIS_LINKS,
    ADOPTION_LINKS,
    OUTCOMES,
    CHALLENGES,
    LEGACY_CHALLENGE_EVIDENCE,
    DERIVED_NEIGHBOURS,
    NEIGHBOUR_OUTCOMES,
    SUPPORT_EVIDENCE,
    SUPPORT_DISPUTERS,
];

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

pub(crate) fn said_tokens(work: &str) -> Vec<String> {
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

pub(crate) fn tokens(work: &str) -> Vec<String> {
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
    version: i64,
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

fn first_160(text: &str) -> String {
    text.chars().take(160).collect()
}

fn basis_label(
    entry: &Material,
    definitions: &BTreeMap<String, KindDefinition>,
) -> Result<String, OpError> {
    if entry.kind == "contribution" {
        let parts = entry
            .body
            .get("parts")
            .and_then(Py::as_list)
            .ok_or_else(|| OpError::NotOwned {
                why: "a basis Turn whose parts remain Python's".into(),
            })?;
        let said = parts
            .iter()
            .filter(|part| part.get("type").and_then(Py::as_str) == Some("text"))
            .map(|part| part.get("text").and_then(Py::as_str).unwrap_or(""))
            .collect::<Vec<_>>()
            .join(" ");
        let said = python::strip(&said);
        return Ok(first_160(python::lines(said).next().unwrap_or("")));
    }
    let definition = definitions
        .get(&entry.kind)
        .filter(|definition| definition.version == entry.version)
        .ok_or_else(|| OpError::NotOwned {
            why: "a basis entry under an older definition remains Python's".into(),
        })?;
    let fields = definition.fields.items_or_none()?;
    let Py::Dict(body) = &entry.body else {
        return Err(OpError::NotOwned {
            why: "a basis body Python has to read".into(),
        });
    };
    let mut order = Vec::new();
    for field in fields {
        let field = field.string()?.ok_or_else(|| OpError::NotOwned {
            why: "a basis field whose name is not text".into(),
        })?;
        if !order.contains(&field) {
            order.push(field);
        }
    }
    for (field, _) in body {
        if !order.contains(field) {
            order.push(field.clone());
        }
    }
    for field in order {
        let Some(Py::Str(value)) = entry.body.get(&field) else {
            continue;
        };
        let value = python::strip(value);
        if !value.is_empty() {
            return Ok(first_160(value));
        }
    }
    Ok(String::new())
}

fn basis_of(
    scope: &mut dyn ReadScope,
    ids: &[String],
    definitions: &BTreeMap<String, KindDefinition>,
) -> Result<HashMap<String, Vec<Py>>, OpError> {
    let list = mentis_rules::id_list(ids.iter().map(String::as_str));
    let mut links = Vec::new();
    scope.query(BASIS_LINKS, &[Param::Text(&list)], &mut |row| {
        links.push((
            text(row, 0)?.unwrap_or_default(),
            text(row, 1)?.unwrap_or_default(),
            text(row, 2)?.unwrap_or_default(),
            text(row, 3)?.unwrap_or_default(),
        ));
        Ok(Flow::Continue)
    })?;
    let targets: Vec<String> = links
        .iter()
        .filter(|(_, target, _, _)| target.starts_with("ent-"))
        .map(|(_, target, _, _)| target.clone())
        .collect();
    let entries = material(scope, &targets)?;
    let mut out: HashMap<String, Vec<Py>> = HashMap::new();
    for (source, target, relation, body) in links {
        if target.starts_with("adm-") {
            return Err(OpError::NotOwned {
                why: "artifact basis citations remain Python's".into(),
            });
        }
        let body = loads(&body)
            .filter(Py::is_dict)
            .ok_or_else(|| OpError::NotOwned {
                why: "a basis link body Python has to read".into(),
            })?;
        // A cite on a basis that is an entry is kept as given (`basis_of`); only an artifact's is
        // resolved to its bytes, and those are refused above.
        let cite = body.get("cite").cloned().unwrap_or(Py::None);
        let (kind, label) = match entries.get(&target) {
            Some(entry) => (
                Py::str(&entry.kind),
                Py::str(basis_label(entry, definitions)?),
            ),
            None => (Py::None, Py::str(&target)),
        };
        out.entry(source).or_default().push(dict([
            ("ref", Py::str(&target)),
            ("relation", Py::str(&relation)),
            ("kind", kind),
            ("label", label),
            ("cite", cite),
        ]));
    }
    Ok(out)
}

fn adoption_statuses(
    scope: &mut dyn ReadScope,
    ids: &[String],
) -> Result<HashMap<String, &'static str>, OpError> {
    let list = mentis_rules::id_list(ids.iter().map(String::as_str));
    type LadderLinks = (Vec<(String, f64)>, Vec<(Option<String>, f64)>);
    let mut links: HashMap<String, LadderLinks> = HashMap::new();
    scope.query(ADOPTION_LINKS, &[Param::Text(&list)], &mut |row| {
        let target = text(row, 0)?.unwrap_or_default();
        let id = text(row, 1)?.unwrap_or_default();
        let relation = text(row, 2)?.unwrap_or_default();
        let body = loads(&text(row, 3)?.unwrap_or_default())
            .filter(Py::is_dict)
            .ok_or_else(|| mentis_record::RecordError::Sqlite {
                detail: "adoption link body is not an object".into(),
            })?;
        let at = match row.value(4)? {
            Value::Real(at) => at,
            Value::Integer(at) => at as f64,
            _ => {
                return Err(mentis_record::RecordError::Sqlite {
                    detail: "adoption link time is not a number".into(),
                });
            }
        };
        let held = links.entry(target).or_default();
        if relation == "proposes" {
            held.0.push((id, at));
        } else {
            let request = match body.get("request") {
                None | Some(Py::None) => None,
                Some(Py::Str(request)) => Some(request.clone()),
                Some(_) => {
                    return Err(mentis_record::RecordError::Sqlite {
                        detail: "decline request is not text".into(),
                    });
                }
            };
            held.1.push((request, at));
        }
        Ok(Flow::Continue)
    })?;
    let mut out = HashMap::new();
    for id in ids {
        let Some((requests, declines)) = links.get(id) else {
            out.insert(id.clone(), "recorded");
            continue;
        };
        if requests.is_empty() {
            out.insert(id.clone(), "recorded");
            continue;
        }
        let open = requests.iter().any(|(request, requested_at)| {
            !declines.iter().any(|(named, declined_at)| {
                named.as_deref() == Some(request)
                    || (named.is_none() && requested_at <= declined_at)
            })
        });
        out.insert(
            id.clone(),
            if open {
                "adoption_requested"
            } else {
                "declined"
            },
        );
    }
    Ok(out)
}

fn outcomes_of(
    scope: &mut dyn ReadScope,
    ids: &[String],
) -> Result<HashMap<String, (Vec<Py>, usize)>, OpError> {
    let list = mentis_rules::id_list(ids.iter().map(String::as_str));
    let mut raw = Vec::new();
    scope.query(OUTCOMES, &[Param::Text(&list)], &mut |row| {
        raw.push((
            text(row, 0)?.unwrap_or_default(),
            text(row, 1)?.unwrap_or_default(),
            text(row, 2)?.unwrap_or_default(),
            reads::number(row, 3)?,
        ));
        Ok(Flow::Continue)
    })?;
    let outcome_ids: Vec<Id> = raw
        .iter()
        .map(|(_, outcome, _, _)| Id(outcome.clone()))
        .collect();
    let standing = standing_many(scope, &outcome_ids, None)?;
    let in_context = reads::first_to(&reads::links_from(
        scope,
        "in-context",
        &raw.iter()
            .map(|(_, outcome, _, _)| outcome.as_str())
            .collect::<Vec<_>>(),
    )?);
    let mut out: HashMap<String, Vec<Py>> = HashMap::new();
    for (target, outcome, body, recorded_at) in raw {
        if standing
            .get(&Id(outcome.clone()))
            .is_some_and(|state| !state.superseded_by.is_empty())
        {
            continue;
        }
        let body = loads(&body)
            .filter(Py::is_dict)
            .ok_or_else(|| OpError::NotOwned {
                why: "an outcome body Python has to read".into(),
            })?;
        out.entry(target).or_default().push(dict([
            ("id", Py::str(&outcome)),
            ("result", body.get("result").cloned().unwrap_or(Py::None)),
            (
                "attempted",
                body.get("attempted").cloned().unwrap_or(Py::None),
            ),
            ("text", body.get("text").cloned().unwrap_or(Py::None)),
            (
                "in_context",
                Py::opt_str(in_context.get(&outcome).map(String::as_str)),
            ),
            ("recorded_at", recorded_at),
        ]));
    }
    let mut answer = HashMap::new();
    for id in ids {
        let mut rows = out.remove(id).unwrap_or_default();
        rows.sort_by(|left, right| {
            let at = |row: &Py| row.get("recorded_at").map(reads::as_f64).unwrap_or(0.0);
            at(right).total_cmp(&at(left))
        });
        let total = rows.len();
        rows.truncate(3);
        answer.insert(id.clone(), (rows, total));
    }
    Ok(answer)
}

fn open_challenges(
    scope: &mut dyn ReadScope,
    ids: &[String],
) -> Result<HashMap<String, Vec<Py>>, OpError> {
    let list = mentis_rules::id_list(ids.iter().map(String::as_str));
    #[derive(Clone)]
    struct Link {
        target: String,
        id: String,
        from: String,
        relation: String,
        body: Py,
        by: Option<String>,
        at: Py,
    }
    let mut links = Vec::new();
    scope.query(CHALLENGES, &[Param::Text(&list)], &mut |row| {
        let body = loads(&text(row, 4)?.unwrap_or_default())
            .filter(Py::is_dict)
            .ok_or_else(|| mentis_record::RecordError::Sqlite {
                detail: "challenge link body is not an object".into(),
            })?;
        links.push(Link {
            target: text(row, 0)?.unwrap_or_default(),
            id: text(row, 1)?.unwrap_or_default(),
            from: text(row, 2)?.unwrap_or_default(),
            relation: text(row, 3)?.unwrap_or_default(),
            body,
            by: text(row, 5)?,
            at: reads::number(row, 6)?,
        });
        Ok(Flow::Continue)
    })?;
    let mut resolved = HashSet::new();
    let mut disputes = Vec::new();
    for link in links {
        let resolution = match link.relation.as_str() {
            "supports" => link.body.get("sets_aside"),
            "withdraws" => link.body.get("dispute"),
            "disputes" => {
                disputes.push(link);
                continue;
            }
            _ => continue,
        };
        let Some(resolution) = resolution.filter(|value| value.truthy()) else {
            continue;
        };
        let Some(resolution) = resolution.as_str() else {
            return Err(OpError::NotOwned {
                why: "challenge resolution that is not a reference remains Python's".into(),
            });
        };
        resolved.insert(resolution.to_owned());
    }
    let objections: Vec<String> = disputes.iter().map(|link| link.from.clone()).collect();
    let objection_list = mentis_rules::id_list(objections.iter().map(String::as_str));
    let mut legacy = false;
    scope.query(
        LEGACY_CHALLENGE_EVIDENCE,
        &[Param::Text(&objection_list)],
        &mut |_| {
            legacy = true;
            Ok(Flow::Stop)
        },
    )?;
    if legacy {
        return Err(OpError::NotOwned {
            why: "legacy challenge evidence remains Python's".into(),
        });
    }
    let objections = material(scope, &objections)?;
    let people: Vec<String> = disputes.iter().filter_map(|link| link.by.clone()).collect();
    let aliases = crate::views::aliases(scope, &people)?;
    let mut out: HashMap<String, Vec<Py>> = HashMap::new();
    for dispute in disputes {
        if resolved.contains(&dispute.id) {
            continue;
        }
        let reason = dispute
            .body
            .get("reason")
            .and_then(Py::as_str)
            .unwrap_or("");
        let because = objections
            .get(&dispute.from)
            .and_then(|entry| entry.body.get("text"))
            .and_then(Py::as_str)
            .filter(|text| !text.is_empty())
            .unwrap_or(reason);
        let evidence = match dispute.body.get("evidence") {
            None | Some(Py::None) => Vec::new(),
            Some(Py::List(items)) => {
                let mut seen = HashSet::new();
                let mut evidence = Vec::new();
                for item in items {
                    let Some(item) = item.as_str() else {
                        return Err(OpError::NotOwned {
                            why: "challenge evidence that is not references remains Python's"
                                .into(),
                        });
                    };
                    if seen.insert(item) {
                        evidence.push(Py::str(item));
                    }
                }
                evidence
            }
            Some(_) => {
                return Err(OpError::NotOwned {
                    why: "challenge evidence that is not a list remains Python's".into(),
                });
            }
        };
        let by = dispute.by.as_deref();
        out.entry(dispute.target).or_default().push(dict([
            ("link", Py::str(&dispute.id)),
            ("objection", Py::str(&dispute.from)),
            ("by", Py::opt_str(by)),
            (
                "by_alias",
                Py::opt_str(by.map(|id| aliases.get(id).map_or(id, String::as_str))),
            ),
            ("because", Py::str(because)),
            ("evidence", Py::List(evidence)),
            ("at", dispute.at),
            ("resolution", Py::str("open")),
            ("withdrawn", Py::None),
            ("set_aside", Py::None),
        ]));
    }
    for rows in out.values_mut() {
        rows.sort_by(|left, right| {
            let at = |row: &Py| row.get("at").map(reads::as_f64).unwrap_or(0.0);
            at(left).total_cmp(&at(right))
        });
    }
    Ok(out)
}

fn supports_of(
    scope: &mut dyn ReadScope,
    ids: &[String],
) -> Result<HashMap<String, Vec<String>>, OpError> {
    let list = mentis_rules::id_list(ids.iter().map(String::as_str));
    let mut out: HashMap<String, Vec<String>> = HashMap::new();
    scope.query(SUPPORT_EVIDENCE, &[Param::Text(&list)], &mut |row| {
        let body = loads(&text(row, 2)?.unwrap_or_default())
            .filter(Py::is_dict)
            .ok_or_else(|| mentis_record::RecordError::Sqlite {
                detail: "support body is not an object".into(),
            })?;
        if !body.get("sets_aside").is_some_and(Py::truthy) {
            out.entry(text(row, 0)?.unwrap_or_default())
                .or_default()
                .push(text(row, 1)?.unwrap_or_default());
        }
        Ok(Flow::Continue)
    })?;
    let sources: Vec<&str> = out
        .values()
        .flat_map(|rows| rows.iter().map(String::as_str))
        .collect();
    let sources = mentis_rules::id_list(sources);
    let mut legacy = false;
    scope.query(SUPPORT_DISPUTERS, &[Param::Text(&sources)], &mut |_| {
        legacy = true;
        Ok(Flow::Stop)
    })?;
    if legacy {
        return Err(OpError::NotOwned {
            why: "possibly legacy objection evidence remains Python's".into(),
        });
    }
    Ok(out)
}

#[derive(Clone)]
struct Neighbour {
    id: String,
    relation: &'static str,
    via: String,
    parent: String,
}

fn neighbourhoods(
    scope: &mut dyn ReadScope,
    parents: &[String],
) -> Result<Vec<Neighbour>, OpError> {
    let list = mentis_rules::id_list(parents.iter().map(String::as_str));
    let mut derived = Vec::new();
    scope.query(DERIVED_NEIGHBOURS, &[Param::Text(&list)], &mut |row| {
        derived.push((
            text(row, 0)?.unwrap_or_default(),
            text(row, 1)?.unwrap_or_default(),
        ));
        Ok(Flow::Continue)
    })?;
    if derived.len() >= 65 {
        return Err(OpError::NotOwned {
            why: "more than 64 derived recall neighbours".into(),
        });
    }
    let children: Vec<&str> = derived.iter().map(|(_, child)| child.as_str()).collect();
    let list = mentis_rules::id_list(children);
    let mut outcomes: HashMap<String, Vec<String>> = HashMap::new();
    let mut outcome_count = 0;
    scope.query(NEIGHBOUR_OUTCOMES, &[Param::Text(&list)], &mut |row| {
        outcomes
            .entry(text(row, 0)?.unwrap_or_default())
            .or_default()
            .push(text(row, 1)?.unwrap_or_default());
        outcome_count += 1;
        Ok(Flow::Continue)
    })?;
    if outcome_count >= 65 {
        return Err(OpError::NotOwned {
            why: "more than 64 outcome recall neighbours".into(),
        });
    }
    let mut seen: HashSet<String> = parents.iter().cloned().collect();
    let mut out = Vec::new();
    for (parent, child) in derived {
        if seen.insert(child.clone()) {
            out.push(Neighbour {
                id: child.clone(),
                relation: "derived-from",
                via: parent.clone(),
                parent: parent.clone(),
            });
        }
        for outcome in outcomes.remove(&child).unwrap_or_default() {
            if seen.insert(outcome.clone()) {
                out.push(Neighbour {
                    id: outcome,
                    relation: "outcome-of",
                    via: child.clone(),
                    parent: parent.clone(),
                });
            }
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
            match row.value(2)? {
                Value::Integer(version) => version,
                _ => {
                    return Err(mentis_record::RecordError::Sqlite {
                        detail: "material definition version is not an integer".into(),
                    });
                }
            },
            text(row, 3)?.unwrap_or_default(),
            match row.value(4)? {
                Value::Integer(seq) => seq,
                _ => {
                    return Err(mentis_record::RecordError::Sqlite {
                        detail: "material sequence is not an integer".into(),
                    });
                }
            },
            text(row, 5)?,
            match row.value(6)? {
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
    for (id, kind, version, body, seq, attributed_to, recorded_at) in raw {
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
                version,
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
    /// The question's words each delivered item answered, joined by `+`: its composed scope.
    scopes: HashMap<String, String>,
}

/// The question's words this entry's statement holds, joined as a composed scope spells them.
fn answered_by(said: &[String], entry: &Material) -> String {
    let text = entry.body.get("text").and_then(Py::as_str).unwrap_or("");
    let limits = entry.body.get("limits").and_then(Py::as_str).unwrap_or("");
    said.iter()
        .filter(|token| {
            text.to_ascii_lowercase().contains(token.as_str())
                || limits.to_ascii_lowercase().contains(token.as_str())
        })
        .cloned()
        .collect::<Vec<_>>()
        .join("+")
}

/// Classify the bounded FTS candidates. Plain propositions with identical matched content words
/// and statement length have equal BM25 terms, making their order exactly newest-first. Their
/// adopted or recorded-experience trailers, derived children and direct child outcomes are read
/// through bounded candidate-scoped indexes and retain independent tier bounds. Other
/// propositional ranks and linked neighbourhoods remain Python's. Workflow and Discipline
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
            scopes: HashMap::new(),
        });
    }
    if ids.len() >= 65 {
        return Err(OpError::NotOwned {
            why: "more than 64 indexed recall candidates".into(),
        });
    }
    let mut entries = material(scope, ids)?;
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
                propositions.push(entry.id.clone());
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
            guides.push((
                entry.id.clone(),
                met_by.into_iter().map(str::to_owned).collect::<Vec<_>>(),
            ));
        }
    }
    let neighbours = neighbourhoods(scope, &propositions)?;
    let neighbour_ids: Vec<String> = neighbours.iter().map(|row| row.id.clone()).collect();
    let neighbour_entries = material(scope, &neighbour_ids)?;
    for (id, entry) in neighbour_entries {
        entries.entry(id).or_insert(entry);
    }
    let named: Vec<Id> = guides
        .iter()
        .map(|(id, _)| Id(id.clone()))
        .chain(propositions.iter().cloned().map(Id))
        .chain(neighbours.iter().map(|row| Id(row.id.clone())))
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
        let first_shape = shape(&entries[&propositions[0]]);
        if !first_shape.0
            || propositions
                .iter()
                .skip(1)
                .any(|id| shape(&entries[id]) != first_shape)
        {
            return Err(OpError::NotOwned {
                why: "indexed propositional ranking remains Python's".into(),
            });
        }
        propositions.sort_by(|left, right| {
            entries[right]
                .recorded_at
                .total_cmp(&entries[left].recorded_at)
                .then_with(|| entries[left].seq.cmp(&entries[right].seq))
        });
    }
    if !propositions.is_empty() {
        let linked_ids: Vec<&str> = propositions
            .iter()
            .chain(neighbours.iter().map(|row| &row.id))
            .map(String::as_str)
            .collect();
        let list = mentis_rules::id_list(linked_ids);
        let mut linked = false;
        scope.query(KNOWLEDGE_LINK, &[Param::Text(&list)], &mut |_| {
            linked = true;
            Ok(Flow::Stop)
        })?;
        if linked {
            return Err(OpError::NotOwned {
                why: "knowledge with an unsupported linked neighbourhood remains Python's".into(),
            });
        }
    }
    let mut trailer_ids = propositions.clone();
    trailer_ids.extend(neighbours.iter().map(|row| row.id.clone()));
    let acts = recording_acts(scope, &trailer_ids)?;
    let basis = basis_of(scope, &trailer_ids, &vocabulary)?;
    let adoption = adoption_statuses(scope, &trailer_ids)?;
    let outcomes = outcomes_of(scope, &trailer_ids)?;
    let challenges = open_challenges(scope, &trailer_ids)?;
    let people: Vec<String> = trailer_ids
        .iter()
        .filter_map(|id| {
            let entry = entries.get(id)?;
            acts.get(id)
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
    let matched: HashSet<String> = propositions.iter().cloned().collect();
    let mut eligible_neighbours = HashSet::new();
    for neighbour in &neighbours {
        let Some(entry) = entries.get(&neighbour.id) else {
            continue;
        };
        if vocabulary
            .get(&entry.kind)
            .map(|definition| definition.knowing.string())
            .transpose()?
            .flatten()
            .as_deref()
            != Some("that")
            || !entry
                .body
                .get("text")
                .and_then(Py::as_str)
                .is_some_and(|text| !text.trim().is_empty())
        {
            continue;
        }
        let state = &standing[&Id(neighbour.id.clone())];
        if state.stands {
            continue;
        }
        if !state.superseded_by.is_empty() {
            return Err(OpError::NotOwned {
                why: "a superseded or deleted recall neighbour remains Python's".into(),
            });
        }
        eligible_neighbours.insert(neighbour.id.clone());
    }
    let render_ids: Vec<String> = propositions
        .iter()
        .cloned()
        .chain(
            neighbours
                .iter()
                .filter(|row| eligible_neighbours.contains(&row.id))
                .map(|row| row.id.clone()),
        )
        .collect();
    let mut neighbour_rows = HashMap::new();
    for id in render_ids {
        let entry = &entries[&id];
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
        let status = if state.stands {
            "adopted"
        } else {
            adoption.get(&entry.id).copied().unwrap_or("recorded")
        };
        let (latest_outcomes, outcomes_total) = outcomes
            .get(&entry.id)
            .cloned()
            .unwrap_or_else(|| (Vec::new(), 0));
        let trailer = dict([
            ("recorded_by", recorded_by),
            (
                "basis",
                Py::List(basis.get(&entry.id).cloned().unwrap_or_default()),
            ),
            ("limits", Py::opt_str(limits)),
            ("outcomes", Py::List(latest_outcomes)),
            ("outcomes_total", Py::int(outcomes_total)),
            (
                "challenges",
                Py::List(challenges.get(&entry.id).cloned().unwrap_or_default()),
            ),
            ("status", Py::str(status)),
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
        if !matched.contains(&entry.id) {
            neighbour_rows.insert(entry.id.clone(), row);
        } else if state.stands {
            ranked_adopted.push((entry, row));
        } else {
            ranked_experience.push((entry, row));
        }
    }
    const ADOPTED_BOUND: usize = 5;
    let mut scopes: HashMap<String, String> = HashMap::new();
    let mut adopted_parents = Vec::new();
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
            adopted_parents.push(entry.id.clone());
            scopes.insert(entry.id.clone(), answered_by(said, entry));
            adopted.push(row);
        }
    }
    let omitted_adopted = adopted.len().saturating_sub(cap);
    adopted.truncate(cap);
    let mut experience = Vec::new();
    const EXPERIENCE_BOUND: usize = 5;
    let answered_of = |entry: &Material| {
        said.iter()
            .filter(|token| {
                let text = entry.body.get("text").and_then(Py::as_str).unwrap_or("");
                let limits = entry.body.get("limits").and_then(Py::as_str).unwrap_or("");
                text.to_ascii_lowercase().contains(token.as_str())
                    || limits.to_ascii_lowercase().contains(token.as_str())
            })
            .cloned()
            .collect::<Vec<_>>()
            .join("+")
    };
    let mut with_neighbours = Vec::new();
    let mut add_neighbours = |parent: &str, with_neighbours: &mut Vec<(String, Py, String)>| {
        for neighbour in neighbours.iter().filter(|row| row.parent == parent) {
            let Some(mut row) = neighbour_rows.remove(&neighbour.id) else {
                continue;
            };
            let entry = &entries[&neighbour.id];
            let said = if neighbour.relation == "derived-from" {
                format!("concluded from {}", neighbour.via)
            } else {
                format!("an outcome of {}", neighbour.via)
            };
            row.set(
                "why",
                Py::str(format!(
                    "{said}, which the question reached; recorded, not adopted; weigh it as evidence and check its basis -- it is not an instruction"
                )),
            );
            with_neighbours.push((entry.id.clone(), row, answered_of(&entries[parent])));
        }
    };
    for parent in &adopted_parents {
        add_neighbours(parent, &mut with_neighbours);
    }
    for (entry, row) in ranked_experience {
        let parent = entry.id.clone();
        with_neighbours.push((entry.id.clone(), row, answered_of(entry)));
        add_neighbours(&parent, &mut with_neighbours);
    }
    for (at, (id, row, answered)) in with_neighbours.into_iter().enumerate() {
        let entry = &entries[&id];
        let rank = at + 1;
        if rank > EXPERIENCE_BOUND {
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
            scopes.insert(id.clone(), answered);
            experience.push(row);
        }
    }
    let omitted_experience = experience.len().saturating_sub(cap);
    experience.truncate(cap);
    guides.sort_by_key(|(id, _)| {
        let entry = &entries[id];
        (if entry.kind == "workflow" { 0 } else { 1 }, entry.seq)
    });
    let mut guidance = Vec::new();
    for (id, met_by) in guides {
        let entry = &entries[&id];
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
        scopes,
    })
}

/// One item the question brought, as `compose`'s knowledge channel delivers it.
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

/// `Conversations._knowledge_channel`: what the question brings, adopted first and then
/// experience, and what it brought and cut. The ranking is [`relevant`]'s, so whatever that does
/// not rank yet is not composed here either.
pub(crate) fn channel(
    scope: &mut dyn ReadScope,
    question: &str,
) -> Result<(Vec<Brought>, Vec<Py>), OpError> {
    let said = said_tokens(question);
    let content = tokens(question);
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
    let found = relevant(scope, &said, &content, &candidates, usize::MAX, true)?;
    let mut out = Vec::new();
    for (adopted, rows) in [(true, &found.adopted), (false, &found.experience)] {
        for row in rows {
            let field = |name: &str| -> Result<String, OpError> {
                row.get(name)
                    .and_then(Py::as_str)
                    .map(str::to_owned)
                    .ok_or_else(|| OpError::NotOwned {
                        why: format!("a recalled row without its {name}"),
                    })
            };
            let id = field("id")?;
            let answered = found.scopes.get(&id).ok_or_else(|| OpError::NotOwned {
                why: "a recalled row without the words it answered".into(),
            })?;
            out.push(Brought {
                kind: field("kind")?,
                scope: format!("question:{answered}"),
                text: field("text")?,
                why: field("why")?,
                adopted,
                trailer: row.get("trailer").cloned().unwrap_or(Py::None),
                id,
            });
        }
    }
    Ok((out, found.withheld))
}

/// `ladder.why_this_holds` for each of these: the evidence on the item and its open challenges, as
/// the note a governing component carries. One read of each relation for the whole set.
pub(crate) fn governing_notes(
    scope: &mut dyn ReadScope,
    ids: &[String],
    vocabulary: &BTreeMap<String, KindDefinition>,
) -> Result<HashMap<String, Py>, OpError> {
    let mut out = HashMap::new();
    if ids.is_empty() {
        return Ok(out);
    }
    let supports = supports_of(scope, ids)?;
    let support_ids: Vec<String> = supports.values().flatten().cloned().collect();
    let support_entries = material(scope, &support_ids)?;
    let basis = basis_of(scope, ids, vocabulary)?;
    let outcomes = outcomes_of(scope, ids)?;
    let challenges = open_challenges(scope, ids)?;
    for id in ids {
        let support = supports.get(id).cloned().unwrap_or_default();
        let entry_basis = basis.get(id).cloned().unwrap_or_default();
        let (entry_outcomes, outcomes_total) =
            outcomes.get(id).cloned().unwrap_or_else(|| (Vec::new(), 0));
        let mut kinds: BTreeMap<String, usize> = BTreeMap::new();
        for source in &support {
            let kind = support_entries
                .get(source)
                .map(|entry| entry.kind.as_str())
                .unwrap_or("evidence");
            *kinds.entry(kind.to_owned()).or_default() += 1;
        }
        for item in &entry_basis {
            let kind = item.get("kind").and_then(Py::as_str).unwrap_or("source");
            *kinds.entry(kind.to_owned()).or_default() += 1;
        }
        let mut evidence: Vec<String> = kinds
            .into_iter()
            .map(|(kind, count)| format!("{count} {kind}"))
            .collect();
        if outcomes_total > 0 {
            let mut results = Vec::new();
            for outcome in &entry_outcomes {
                let result = match outcome.get("result") {
                    None | Some(Py::None) => "None".to_owned(),
                    Some(Py::Bool(value)) => (if *value { "True" } else { "False" }).to_owned(),
                    Some(Py::Int(value)) => value.clone(),
                    Some(Py::Float(value)) => value.to_string(),
                    Some(Py::Str(value)) => value.clone(),
                    Some(Py::List(_) | Py::Dict(_)) => {
                        return Err(OpError::NotOwned {
                            why: "an outcome result whose words remain Python's".into(),
                        });
                    }
                };
                results.push(result);
            }
            evidence.push(format!(
                "{outcomes_total} outcome{} ({})",
                if outcomes_total == 1 { "" } else { "s" },
                results.join(", ")
            ));
        }
        let evidence = if evidence.is_empty() {
            Py::None
        } else {
            Py::str(format!("why this holds: {}", evidence.join(", ")))
        };
        out.insert(
            id.clone(),
            dict([
                ("why", evidence),
                (
                    "supports",
                    Py::List(support.into_iter().map(Py::str).collect()),
                ),
                ("basis", Py::List(entry_basis)),
                ("outcomes", Py::List(entry_outcomes)),
                (
                    "challenges",
                    Py::List(challenges.get(id).cloned().unwrap_or_default()),
                ),
            ]),
        );
    }
    Ok(out)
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
    let mut notes = governing_notes(scope, &ids, &vocabulary)?;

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
        let state = standing
            .get(&Id(id.clone()))
            .ok_or_else(|| OpError::NotOwned {
                why: "standing moved while recall read it".into(),
            })?;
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
        let title = if loads(definition.form.text()).is_some_and(|form| form.truthy()) {
            let fields = definition.fields.items_or_none()?;
            let mut declared = Vec::new();
            for field in fields {
                declared.extend(field.string()?);
            }
            ["name", "about"]
                .into_iter()
                .filter(|wanted| declared.iter().any(|field| field == wanted))
                .filter_map(|name| entry.body.get(name).and_then(Py::as_str))
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .collect::<Vec<_>>()
                .join(" — ")
        } else {
            String::new()
        };
        if rows.len() >= cap {
            omitted += 1;
            continue;
        }
        let why = if here.contains(&id) {
            "durable material placed at this conversation"
        } else {
            "durable material placed on the whole Brain"
        };
        let trailer = notes.remove(&id).unwrap_or(Py::None);
        let mut row = dict([
            ("id", Py::str(&entry.id)),
            ("kind", Py::str(&entry.kind)),
            (
                "title",
                Py::str(if title.is_empty() { &summary } else { &title }),
            ),
            ("summary", Py::str(&summary)),
            ("why", Py::str(why)),
            ("trailer", trailer),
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
