//! The first record-owned slices of worker `recall`.
//!
//! A question with no indexed overlap has complete empty knowledge tiers. Simple current governing
//! material placed on its Conversation or the whole Brain is composed too. Proving the knowledge
//! negative through FTS, and reading placement through indexed scoped links, is independent of
//! unrelated history. Anything richer forwards whole until the corresponding composition source
//! is native; a partial composition must never look like an empty one.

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
const MATERIAL: &str = "SELECT id,def_name,body FROM entry WHERE family = 'entry' \
     AND link_relation IS NULL AND id IN (SELECT value FROM json_each(?1)) ORDER BY seq";
/// Evidence makes the governing trailer non-empty. It is a complete-composition forward until the
/// trailer reader moves; `scoped-to` itself is the placement already being composed.
const OTHER_OUTGOING: &str = "SELECT 1 FROM entry WHERE link_from IN \
     (SELECT value FROM json_each(?1)) AND link_relation IS NOT NULL \
     AND link_relation IN ('derived-from','extracted-from','outcome-of','in-context') LIMIT 1";

/// Trigram FTS proves that none of the question's content tokens occurs as a substring anywhere in
/// an indexed body. Composition itself narrows those hits by Kind/field/standing; forwarding on a
/// broader hit is conservative. A negative proves both knowledge and applicability are empty.
const OVERLAP: &str = "SELECT ref FROM entry_fts_trigram WHERE entry_fts_trigram MATCH ?1 LIMIT 1";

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

fn tokens(work: &str) -> Vec<String> {
    let mut out = Vec::new();
    for token in work
        .to_ascii_lowercase()
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|token| token.len() >= 3 && !FUNCTION_WORDS.contains(token))
    {
        if !out.iter().any(|seen| seen == token) {
            out.push(token.to_owned());
        }
    }
    out
}

fn quoted(token: &str) -> String {
    format!("\"{}\"", token.replace('"', "\"\""))
}

fn answer(
    args: &RecallArgs,
    governing: Vec<Py>,
    omitted_governing: usize,
    withheld: Vec<Py>,
) -> Py {
    let tiers = dict([
        ("governing", Py::List(governing)),
        ("adopted", Py::List(Vec::new())),
        ("experience", Py::List(Vec::new())),
    ]);
    let omitted = dict([
        ("governing", Py::int(omitted_governing)),
        ("adopted", Py::int(0)),
        ("experience", Py::int(0)),
    ]);
    dict([
        ("work", Py::str(&args.work)),
        ("conversation", Py::str(&args.conversation)),
        ("full_text", Py::Bool(args.full)),
        ("limit_per_tier", Py::int(args.limit)),
        ("tiers", tiers),
        ("omitted", omitted),
        ("guidance", Py::List(Vec::new())),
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
        ));
        Ok(Flow::Continue)
    })?;
    let mut out = HashMap::new();
    for (id, kind, body) in raw {
        let body = loads(&body)
            .filter(Py::is_dict)
            .ok_or_else(|| OpError::NotOwned {
                why: "procedural material Python has to read".into(),
            })?;
        out.insert(id.clone(), Material { id, kind, body });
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
    const BUDGET: Budget = Budget { statements: 20 };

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

        let content = tokens(&args.work);
        if !content.is_empty() {
            let query = content
                .iter()
                .map(|t| quoted(t))
                .collect::<Vec<_>>()
                .join(" OR ");
            let mut overlap = false;
            scope.query(OVERLAP, &[Param::Text(&query)], &mut |row| {
                // Reading the value keeps erasure detection honest even though only existence matters.
                let _ = text(row, 0)?;
                overlap = true;
                Ok(Flow::Stop)
            })?;
            if overlap {
                return Err(OpError::NotOwned {
                    why: "indexed material may contribute to composition".into(),
                });
            }
        }

        let (governing, omitted, mut withheld) =
            governing(scope, &args.conversation, args.limit, args.full)?;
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
            rows: vec![Prepared(answer(args, governing, omitted, withheld))],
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
    }
}
