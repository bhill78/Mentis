//! `find`: `Surface.find`, `worker.py:1800`. Locate things by identity, by coordinate, or by name. The
//! one read behind worker `find` and `GET /api/references?q=`, so the picker and the workers can't
//! disagree about what exists.
//!
//! **Its identity and text work is here, and its acquired material isn't.** R5.2 owns the source scan
//! `find`'s content hits come from, so **a Brain with a source declared forwards the whole request**
//! ([`acquired`] is the seam: what R5.2 replaces). There is no second scan and no half-answer.
//!
//! [`OpError::NotOwned`], beside that, so Python answers:
//!
//! - **A matching Turn with a fillable block, asked without a Window:** its `block` hits ask the render
//!   engine what it takes ([`find_in`] reads them, `Surface._fill_blocks`/`_form_hits`).
//! - **Whatever `resolve` keeps** (a held artifact, an Anchor, a form), asked by its identity.
//! - **What Python raises on:** a Participant, Conversation or Topic with no name that reads as text.
//! - **A bare number in other digits,** which `int` reads and `isdigit` doesn't always.
//!
//! **A step to a scope.** FTS supplies a bounded candidate set; current-version and Conversation-local
//! validation use scopes of their own. Unrelated history is never read.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::time::Instant;

use mentis_record::{Flow, Id, Param, READ_SCOPE_LIMIT, ReadClass, ReadScope, RecordReader};
use mentis_rules::{
    Reading, alias_reads, now_reads, now_reads_walking_only_what_changed, standing_many,
};

use crate::pyjson::{self, Py, dict};
use crate::resolve::{Resolve, ResolveArgs, Resolved, Shape};
use crate::stored::Stored;
use crate::turn_line::turn_line;
use crate::window::{Window, python_says};
use crate::window::reads::{CONVERSATION, as_f64, links_from, links_to, number, text};
use crate::{Budget, OpError, ReadAnswer, ReadOp, ReadRequest, python};

/// `search.PHRASE_CHARS`: a longer phrase is refused by the scan, and `not_searched` says none ran.
const PHRASE_CHARS: usize = 500;
/// How much a hit shows of its Turn.
const SAID_MAX: usize = 160;
const PARTICIPANT: &str = "participant";
const IN_CONVERSATION_SQL: &str = "SELECT e.id, e.recorded_at FROM entry e \
     WHERE e.id IN (SELECT l.link_from FROM entry l \
                    WHERE l.link_relation = 'in-conversation' AND l.link_to = ?1) \
       AND +e.family = 'entry' AND +e.def_name = 'contribution' ORDER BY e.seq";

/// Whether any Source is declared: where `find` has acquired material to add (see [`acquired`]).
pub fn any_declared(record: &dyn RecordReader, class: ReadClass) -> Result<bool, OpError> {
    step(record, class, |scope| {
        let mut any = false;
        scope.query(ANY_DECLARED, &[], &mut |_| {
            any = true;
            Ok(Flow::Stop)
        })?;
        Ok(any)
    })
}

/// `corpus.operational(act=DECLARED)`, `sources/__init__.py:113`: is any source declared at all.
const ANY_DECLARED: &str =
    "SELECT 1 FROM operational WHERE act = 'source-collection-declared' LIMIT 1";

/// `entries_of_kind`.
const OF_KIND: &str = "SELECT id FROM entry \
     WHERE def_name = ?1 AND +family = 'entry' AND link_relation IS NULL ORDER BY seq";

/// `corpus.superseding_relation()`.
const SUPERSEDING: &str = "SELECT json_extract(body, '$.relation') FROM entry \
     WHERE family = 'definition' AND json_extract(body, '$.substrate_role') = 'supersedes' \
     ORDER BY seq LIMIT 1";

/// `corpus.links(relation=needle)`. A link's definition name is its Relation (`seam.write`), which
/// is what the index holds: a needle that names no Relation costs a look, not a walk of the record.
const LINKS_OF: &str = "SELECT id, link_from, link_to FROM entry \
     WHERE def_name = ?1 AND link_relation IS NOT NULL AND link_relation = ?1 ORDER BY seq";

/// FTS first, current-view validation second. The virtual-table lookup returns only matching rows;
/// the two correlated tests use the append-time indexes and never walk unrelated history.
const FTS_CANDIDATES: &str = "WITH RECURSIVE superseding(relation) AS ( \
       SELECT json_extract(body, '$.relation') FROM entry \
        WHERE family = 'definition' AND json_extract(body, '$.substrate_role') = 'supersedes' \
        ORDER BY seq LIMIT 1), \
     hits(rowid, source, kind, conversation) AS ( \
       SELECT f.rowid, f.ref, f.kind, f.conversation \
        FROM entry_fts f WHERE entry_fts MATCH ?1 AND f.family = 'entry' \
          AND f.kind IN ('participant','conversation','topic','contribution')), \
     line(rowid, source, ref, kind, conversation, depth) AS ( \
       SELECT rowid, source, source, kind, conversation, 0 FROM hits \
       UNION ALL \
       SELECT n.rowid, n.source, l.link_to, n.kind, n.conversation, n.depth + 1 \
        FROM line n JOIN entry l ON l.link_from = n.ref JOIN superseding s \
          ON l.link_relation = s.relation WHERE n.depth < 64), \
     roots(rowid, ref, kind, conversation) AS ( \
       SELECT n.rowid, n.ref, n.kind, n.conversation FROM line n \
        WHERE NOT EXISTS (SELECT 1 FROM entry l, superseding s \
          WHERE l.link_from = n.ref AND l.link_relation = s.relation)) \
     SELECT h.ref, h.kind, COALESCE(h.conversation, root.conversation), \
            (SELECT seq FROM entry WHERE id = h.ref), \
            COALESCE((SELECT seq FROM entry WHERE id = COALESCE(h.conversation, \
                      root.conversation)), \
                     CASE WHEN h.kind = 'conversation' THEN \
                          (SELECT seq FROM entry WHERE id = h.ref) END, \
                     9223372036854775807) \
      FROM roots h LEFT JOIN entry_fts root \
        ON root.rowid = (SELECT seq FROM entry WHERE id = h.ref) \
      ORDER BY COALESCE((SELECT seq FROM entry WHERE id = COALESCE(h.conversation, \
                         root.conversation)), \
                        CASE WHEN h.kind = 'conversation' THEN \
                             (SELECT seq FROM entry WHERE id = h.ref) END, \
                        9223372036854775807), \
               h.kind <> 'conversation', \
               COALESCE((SELECT seq FROM entry WHERE id = h.ref), h.rowid), h.rowid LIMIT ?2";

const FTS_TRIGRAM_CANDIDATES: &str = "WITH RECURSIVE superseding(relation) AS ( \
       SELECT json_extract(body, '$.relation') FROM entry \
        WHERE family = 'definition' AND json_extract(body, '$.substrate_role') = 'supersedes' \
        ORDER BY seq LIMIT 1), \
     hits(rowid, source, kind, conversation) AS ( \
       SELECT f.rowid, f.ref, f.kind, f.conversation \
        FROM entry_fts_trigram f WHERE entry_fts_trigram MATCH ?1 AND f.family = 'entry' \
          AND f.kind IN ('participant','conversation','topic','contribution')), \
     line(rowid, source, ref, kind, conversation, depth) AS ( \
       SELECT rowid, source, source, kind, conversation, 0 FROM hits \
       UNION ALL \
       SELECT n.rowid, n.source, l.link_to, n.kind, n.conversation, n.depth + 1 \
        FROM line n JOIN entry l ON l.link_from = n.ref JOIN superseding s \
          ON l.link_relation = s.relation WHERE n.depth < 64), \
     roots(rowid, ref, kind, conversation) AS ( \
       SELECT n.rowid, n.ref, n.kind, n.conversation FROM line n \
        WHERE NOT EXISTS (SELECT 1 FROM entry l, superseding s \
          WHERE l.link_from = n.ref AND l.link_relation = s.relation)) \
     SELECT h.ref, h.kind, COALESCE(h.conversation, root.conversation), \
            (SELECT seq FROM entry WHERE id = h.ref), \
            COALESCE((SELECT seq FROM entry WHERE id = COALESCE(h.conversation, \
                      root.conversation)), \
                     CASE WHEN h.kind = 'conversation' THEN \
                          (SELECT seq FROM entry WHERE id = h.ref) END, \
                     9223372036854775807) \
      FROM roots h LEFT JOIN entry_fts_trigram root \
        ON root.rowid = (SELECT seq FROM entry WHERE id = h.ref) \
      ORDER BY COALESCE((SELECT seq FROM entry WHERE id = COALESCE(h.conversation, \
                         root.conversation)), \
                        CASE WHEN h.kind = 'conversation' THEN \
                             (SELECT seq FROM entry WHERE id = h.ref) END, \
                        9223372036854775807), \
               h.kind <> 'conversation', \
               COALESCE((SELECT seq FROM entry WHERE id = h.ref), h.rowid), h.rowid LIMIT ?2";

/// The one- and two-character form of [`FTS_TRIGRAM_CANDIDATES`]: the trigram tokenizer has no posting
/// for so short a substring, so migration `0008-find-grams` keeps the distinct 1- and 2-grams of each
/// searchable entry (`title` = 1 where the gram is in the title). A gram is looked up by its primary key
/// and joined to its index row by rowid; what follows the join is the same walk as above. `?3`..`?10`
/// are the spellings of the needle (see [`gram_variants`]), the first repeated to fill them.
const GRAM_CANDIDATES: &str = "WITH RECURSIVE superseding(relation) AS ( \
       SELECT json_extract(body, '$.relation') FROM entry \
        WHERE family = 'definition' AND json_extract(body, '$.substrate_role') = 'supersedes' \
        ORDER BY seq LIMIT 1), \
     hits(rowid, source, kind, conversation) AS ( \
       SELECT DISTINCT f.rowid, f.ref, f.kind, f.conversation \
        FROM entry_gram g JOIN entry_fts_trigram f ON f.rowid = g.seq \
        WHERE g.gram IN (?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10) AND g.title >= ?1 AND f.family = 'entry' \
          AND f.kind IN ('participant','conversation','topic','contribution')), \
     line(rowid, source, ref, kind, conversation, depth) AS ( \
       SELECT rowid, source, source, kind, conversation, 0 FROM hits \
       UNION ALL \
       SELECT n.rowid, n.source, l.link_to, n.kind, n.conversation, n.depth + 1 \
        FROM line n JOIN entry l ON l.link_from = n.ref JOIN superseding s \
          ON l.link_relation = s.relation WHERE n.depth < 64), \
     roots(rowid, ref, kind, conversation) AS ( \
       SELECT n.rowid, n.ref, n.kind, n.conversation FROM line n \
        WHERE NOT EXISTS (SELECT 1 FROM entry l, superseding s \
          WHERE l.link_from = n.ref AND l.link_relation = s.relation)) \
     SELECT h.ref, h.kind, COALESCE(h.conversation, root.conversation), \
            (SELECT seq FROM entry WHERE id = h.ref), \
            COALESCE((SELECT seq FROM entry WHERE id = COALESCE(h.conversation, \
                      root.conversation)), \
                     CASE WHEN h.kind = 'conversation' THEN \
                          (SELECT seq FROM entry WHERE id = h.ref) END, \
                     9223372036854775807) \
      FROM roots h LEFT JOIN entry_fts_trigram root \
        ON root.rowid = (SELECT seq FROM entry WHERE id = h.ref) \
      ORDER BY COALESCE((SELECT seq FROM entry WHERE id = COALESCE(h.conversation, \
                         root.conversation)), \
                        CASE WHEN h.kind = 'conversation' THEN \
                             (SELECT seq FROM entry WHERE id = h.ref) END, \
                        9223372036854775807), \
               h.kind <> 'conversation', \
               COALESCE((SELECT seq FROM entry WHERE id = h.ref), h.rowid), h.rowid LIMIT ?2";

/// THE ENTRIES A WITHDRAWN SUPERSESSION RESTORED, for every needle: the index's rows hold each
/// version's text where its successor put it (`entry_fts_supersede`), so a post whose first edit was
/// withdrawn (a supersedes link that supersedes a supersedes link) reads as text no row holds. Python
/// reads every post and finds it; here each such entry is a candidate like any hit, walked to its
/// root, and the current reading confirms the needle as for every other. Found from the supersedes
/// links by their Relation (`def_name`, indexed), each withdrawal by its target's id: the cost is the
/// Brain's supersessions (its edits), never its unrelated Turns, and no row is copied anywhere.
const RESTORED_CANDIDATES: &str = "WITH RECURSIVE superseding(relation) AS ( \
       SELECT json_extract(body, '$.relation') FROM entry \
        WHERE family = 'definition' AND json_extract(body, '$.substrate_role') = 'supersedes' \
        ORDER BY seq LIMIT 1), \
     hits(rowid, source, kind, conversation) AS ( \
       SELECT DISTINCT f.rowid, f.ref, f.kind, f.conversation \
        FROM superseding s JOIN entry r ON r.def_name = s.relation \
          AND r.link_relation = s.relation \
         JOIN entry l ON l.id = r.link_to AND l.link_relation = s.relation \
         JOIN entry t ON t.id = l.link_to \
         JOIN entry_fts_trigram f ON f.rowid = t.seq \
        WHERE f.family = 'entry' \
          AND f.kind IN ('participant','conversation','topic','contribution')), \
     line(rowid, source, ref, kind, conversation, depth) AS ( \
       SELECT rowid, source, source, kind, conversation, 0 FROM hits \
       UNION ALL \
       SELECT n.rowid, n.source, l.link_to, n.kind, n.conversation, n.depth + 1 \
        FROM line n JOIN entry l ON l.link_from = n.ref JOIN superseding s \
          ON l.link_relation = s.relation WHERE n.depth < 64), \
     roots(rowid, ref, kind, conversation) AS ( \
       SELECT n.rowid, n.ref, n.kind, n.conversation FROM line n \
        WHERE NOT EXISTS (SELECT 1 FROM entry l, superseding s \
          WHERE l.link_from = n.ref AND l.link_relation = s.relation)) \
     SELECT h.ref, h.kind, COALESCE(h.conversation, root.conversation), \
            (SELECT seq FROM entry WHERE id = h.ref), \
            COALESCE((SELECT seq FROM entry WHERE id = COALESCE(h.conversation, \
                      root.conversation)), \
                     CASE WHEN h.kind = 'conversation' THEN \
                          (SELECT seq FROM entry WHERE id = h.ref) END, \
                     9223372036854775807) \
      FROM roots h LEFT JOIN entry_fts_trigram root \
        ON root.rowid = (SELECT seq FROM entry WHERE id = h.ref) \
      ORDER BY COALESCE((SELECT seq FROM entry WHERE id = COALESCE(h.conversation, \
                         root.conversation)), \
                        CASE WHEN h.kind = 'conversation' THEN \
                             (SELECT seq FROM entry WHERE id = h.ref) END, \
                        9223372036854775807), \
               h.kind <> 'conversation', \
               COALESCE((SELECT seq FROM entry WHERE id = h.ref), h.rowid), h.rowid LIMIT ?1";

/// Most spellings of a short needle asked for at once; a needle with more is Python's.
const GRAM_VARIANTS_MOST: usize = 8;

/// Every character whose Python `lower()` is this one, by the single-character lowering, built once.
fn lowered_from() -> &'static HashMap<char, Vec<char>> {
    static MAP: std::sync::OnceLock<HashMap<char, Vec<char>>> = std::sync::OnceLock::new();
    MAP.get_or_init(|| {
        let mut map: HashMap<char, Vec<char>> = HashMap::new();
        for code in 0..=0x10FFFFu32 {
            let Some(c) = char::from_u32(code) else { continue };
            let mut lower = c.to_lowercase();
            if let (Some(one), None) = (lower.next(), lower.next())
                && one != c
            {
                map.entry(one).or_default().push(c);
            }
        }
        // `Σ` lowers to `ς` at the end of a word and to `σ` elsewhere.
        for sigma in ['σ', 'ς'] {
            let spellings = map.entry(sigma).or_default();
            if !spellings.contains(&'Σ') {
                spellings.push('Σ');
            }
        }
        map
    })
}

/// The spellings the index may hold of a one- or two-character needle (the index holds each text
/// lowered per character by SQLite, which folds ASCII only). `None` where this cannot answer: a
/// combining dot (what U+0130 lowers into, which the index holds apart), or too many spellings.
fn gram_variants(needle: &str) -> Option<Vec<String>> {
    if needle.contains('\u{307}') {
        return None;
    }
    let mut spellings: Vec<String> = vec![String::new()];
    for c in needle.chars() {
        let mut here: Vec<char> = vec![c];
        if let Some(from) = lowered_from().get(&c) {
            for &other in from {
                // ASCII is folded by SQLite itself; the sign for K and the dotted İ are replaced first.
                if !other.is_ascii() && other != '\u{130}' && other != '\u{212A}' {
                    here.push(other);
                }
            }
        }
        if c == 'σ' || c == 'ς' {
            here.extend(['σ', 'ς']);
        }
        here.sort_unstable();
        here.dedup();
        let mut next = Vec::with_capacity(spellings.len() * here.len());
        for head in &spellings {
            for &ch in &here {
                let mut spelled = head.clone();
                spelled.push(ch);
                next.push(spelled);
            }
        }
        if next.len() > GRAM_VARIANTS_MOST {
            return None;
        }
        spellings = next;
    }
    Some(spellings)
}

#[derive(Clone, Debug)]
struct Candidate {
    id: String,
    kind: String,
    conversation: Option<String>,
    /// The entry's place in the record, and its Conversation's (its own, for a Conversation): the
    /// order `all_participants` and `all_conversations` walk them in, which the answer follows.
    seq: i64,
    group: i64,
}

fn quoted(term: &str) -> String {
    format!("\"{}\"", term.replace('"', "\"\""))
}

/// Progressive expansion: exact words in titles, substring titles, then substring prose. The
/// second stage is what preserves Python's correct title hits (`plan` -> `Planning`); keeping it
/// ahead of prose also preserves Python's useful names-before-Turns ranking.
fn fts_queries(needle: &str) -> [(bool, String); 3] {
    let title = format!("title : {}", quoted(needle));
    [
        (false, title.clone()),
        (true, title),
        (true, quoted(needle)),
    ]
}

/// A position in the record, or the end of it where there is none.
fn place(row: &dyn mentis_record::Row, column: usize) -> Result<i64, mentis_record::RecordError> {
    Ok(match row.value(column)? {
        mentis_record::Value::Integer(at) => at,
        _ => i64::MAX,
    })
}

fn indexed_candidates(
    record: &dyn RecordReader,
    class: ReadClass,
    needle: &str,
    _wanted: usize,
) -> Result<Vec<Candidate>, OpError> {
    const CAP: i64 = 2000;
    let short = needle.chars().count() < 3;
    // A number of one or two digits is asked for as a coordinate; its words, too, are in what
    // Python reads of a Turn (a rendered reference's digits) and not in the index.
    if short && needle.chars().all(char::is_numeric) {
        return Err(python_says("a short number's text hits"));
    }
    let grams = if short {
        Some(gram_variants(needle).ok_or_else(|| python_says("a short substring this index can't spell"))?)
    } else {
        None
    };
    if short {
        let held: bool = step(record, class, |scope| {
            let mut held = false;
            scope.query(
                "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'entry_gram'",
                &[],
                &mut |_| {
                    held = true;
                    Ok(Flow::Continue)
                },
            )?;
            Ok(held)
        })?;
        if !held {
            return Err(python_says("a short substring in a Brain without the gram index"));
        }
    }
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for (stage, (trigram, query)) in fts_queries(needle).into_iter().enumerate() {
        let stage_rows = step(record, class, |scope| {
            let mut rows = Vec::new();
            let mut read = |row: &dyn mentis_record::Row| {
                rows.push(Candidate {
                    id: text(row, 0)?.unwrap_or_default(),
                    kind: text(row, 1)?.unwrap_or_default(),
                    conversation: text(row, 2)?,
                    seq: place(row, 3)?,
                    group: place(row, 4)?,
                });
                Ok(Flow::Continue)
            };
            if let Some(spellings) = &grams
                && trigram
            {
                // the second stage asks the title's substrings (title = 1), the third every one
                let mut params = vec![Param::Integer(i64::from(stage == 1)), Param::Integer(CAP)];
                params.extend((0..GRAM_VARIANTS_MOST).map(|n| Param::Text(&spellings[n.min(spellings.len() - 1)])));
                scope.query(GRAM_CANDIDATES, &params, &mut read)?;
            } else {
                scope.query(
                    if trigram {
                        FTS_TRIGRAM_CANDIDATES
                    } else {
                        FTS_CANDIDATES
                    },
                    &[Param::Text(&query), Param::Integer(CAP)],
                    &mut read,
                )?;
            }
            Ok(rows)
        })?;
        for row in stage_rows {
            if seen.insert(row.id.clone()) {
                out.push(row);
            }
        }
    }
    // And what a withdrawn supersession restored, whatever the needle: no index row holds its text.
    let restored = step(record, class, |scope| {
        let mut rows = Vec::new();
        scope.query(RESTORED_CANDIDATES, &[Param::Integer(CAP)], &mut |row| {
            rows.push(Candidate {
                id: text(row, 0)?.unwrap_or_default(),
                kind: text(row, 1)?.unwrap_or_default(),
                conversation: text(row, 2)?,
                seq: place(row, 3)?,
                group: place(row, 4)?,
            });
            Ok(Flow::Continue)
        })?;
        Ok(rows)
    })?;
    for row in restored {
        if seen.insert(row.id.clone()) {
            out.push(row);
        }
    }
    Ok(out)
}

fn progressive_match(lowered: &str, needle: &str) -> bool {
    lowered.contains(needle)
}

/// What `find` asks.
#[derive(Clone, Debug)]
pub struct FindAsk {
    pub q: String,
    pub limit: usize,
    /// `here`: decides a coordinate, and what's offered first. Never a filter.
    pub here: Option<String>,
}

/// One step of the walk, in a scope of its own.
struct Step<F>(F);

impl<T, F> ReadOp for Step<F>
where
    T: Send,
    F: Fn(&mut dyn ReadScope) -> Result<T, OpError> + Send + Sync,
{
    type Args = ();
    type Row = crate::window::Prepared<T>;

    const NAME: &'static str = "find";
    /// The worst step: every Participant and every Conversation, each of [`all_of_kind`]'s five
    /// statements and the walk of those renamed.
    const BUDGET: Budget = Budget {
        statements: 2 * (5 + mentis_rules::STATEMENTS),
    };

    fn read(
        &self,
        scope: &mut dyn ReadScope,
        _request: &ReadRequest<()>,
    ) -> Result<ReadAnswer<Self::Row>, OpError> {
        let at = scope.position();
        Ok(ReadAnswer {
            rows: vec![crate::window::Prepared((self.0)(scope)?)],
            as_of: at,
            more: None,
            not_searched: Vec::new(),
        })
    }
}

fn step<T: Send>(
    record: &dyn RecordReader,
    class: ReadClass,
    read: impl Fn(&mut dyn ReadScope) -> Result<T, OpError> + Send + Sync,
) -> Result<T, OpError> {
    let request = ReadRequest {
        args: (),
        cursor: None,
        limit: None,
        deadline: Instant::now() + READ_SCOPE_LIMIT,
    };
    let mut got = crate::run(&Step(read), record, class, &request)?;
    let crate::window::Prepared(row) = got
        .rows
        .pop()
        .ok_or_else(|| python_says("a step with no answer"))?;
    Ok(row)
}

/// Each entry of a Kind that isn't a later version of another, as it now reads: `all_conversations` and
/// `all_participants`, with their quirk. Only what something supersedes is read through `presented`, and
/// not even that where nothing of the Kind is a later version.
fn all_of_kind(scope: &mut dyn ReadScope, kind: &str) -> Result<Vec<(String, Py)>, OpError> {
    let mut ids: Vec<String> = Vec::new();
    scope.query(OF_KIND, &[Param::Text(kind)], &mut |row| {
        ids.push(text(row, 0)?.unwrap_or_default());
        Ok(Flow::Continue)
    })?;
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let mut relation = None;
    scope.query(SUPERSEDING, &[], &mut |row| {
        relation = text(row, 0)?;
        Ok(Flow::Stop)
    })?;
    let relation = relation.unwrap_or_default();
    let named: Vec<&str> = ids.iter().map(String::as_str).collect();
    let later: HashSet<String> = links_from(scope, &relation, &named)?
        .into_iter()
        .map(|link| link.from)
        .collect();
    let renamed: HashSet<String> = if later.is_empty() {
        HashSet::new()
    } else {
        links_to(scope, &relation, &named)?
            .into_iter()
            .map(|link| link.to)
            .collect()
    };
    let keeping: Vec<Id> = ids
        .iter()
        .filter(|id| !later.contains(*id))
        .map(|id| Id(id.clone()))
        .collect();
    let walking: Vec<Id> = keeping
        .iter()
        .filter(|id| renamed.contains(&id.0))
        .cloned()
        .collect();
    let seen = now_reads(scope, &walking)?;
    let raw = raw_bodies(scope, &keeping)?;
    let mut out = Vec::with_capacity(keeping.len());
    for id in keeping {
        let body = if renamed.contains(&id.0) {
            let reading = seen
                .get(&id)
                .ok_or_else(|| python_says("an entry that went between two reads"))?;
            if reading.python_says {
                return Err(python_says("an entry Python has to read"));
            }
            pyjson::loads(&reading.body_json)
        } else {
            raw.get(&id.0).and_then(|body| pyjson::loads(body))
        };
        out.push((
            id.0,
            body.ok_or_else(|| python_says("a body this can't read"))?,
        ));
    }
    Ok(out)
}

const BODIES_OF: &str = "SELECT id, body FROM entry WHERE id IN (SELECT value FROM json_each(?1))";

fn raw_bodies(scope: &mut dyn ReadScope, ids: &[Id]) -> Result<HashMap<String, String>, OpError> {
    let list = mentis_rules::id_list(ids.iter().map(|id| id.0.as_str()));
    let mut out = HashMap::with_capacity(ids.len());
    scope.query(BODIES_OF, &[Param::Text(&list)], &mut |row| {
        out.insert(
            text(row, 0)?.unwrap_or_default(),
            text(row, 1)?.unwrap_or_default(),
        );
        Ok(Flow::Continue)
    })?;
    Ok(out)
}

/// `body[name]` as text, and `.lower()` of it: what Python raises on, a missing or a mistyped name, is
/// Python's to say.
fn name_of<'a>(body: &'a Py, field: &str) -> Result<(&'a str, String), OpError> {
    let name = body
        .get(field)
        .and_then(Py::as_str)
        .ok_or_else(|| python_says("a name that isn't text"))?;
    let lowered =
        python::lower(name).ok_or_else(|| python_says("a name in letters newer than Python's"))?;
    Ok((name, lowered))
}

/// One Conversation's Turns, in `contributions`' order, with the time they're numbered by.
fn turns_of(scope: &mut dyn ReadScope, conversation: &str) -> Result<Vec<(String, f64)>, OpError> {
    let mut rows = Vec::new();
    scope.query(
        IN_CONVERSATION_SQL,
        &[Param::Text(conversation)],
        &mut |row| {
            rows.push((text(row, 0)?.unwrap_or_default(), as_f64(&number(row, 1)?)));
            Ok(Flow::Continue)
        },
    )?;
    Ok(rows)
}

/// `Conversations.turns`' numbering: by time, stably, from 1.
fn numbered(turns: &[(String, f64)]) -> Vec<&str> {
    let mut ordered: Vec<&(String, f64)> = turns.iter().collect();
    ordered.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(Ordering::Equal));
    ordered.into_iter().map(|(id, _)| id.as_str()).collect()
}

fn first_chars(text: &str, most: usize) -> String {
    text.chars().take(most).collect()
}

fn stored_py(value: &Stored) -> Result<Py, OpError> {
    pyjson::loads(value.text()).ok_or_else(|| python_says("a stored value this can't read"))
}

/// The row an identity's `resolve` becomes: `got.get("name") or got.get("alias")`, its number and where.
fn identity_row(needle: &str, got: &Resolved) -> Result<Py, OpError> {
    let mut name = Py::None;
    let mut number = Py::None;
    let mut conversation = Py::None;
    let mut said = Py::None;
    match &got.shape {
        Shape::Turn {
            conversation: home,
            number: at,
            said: words,
            ..
        } => {
            conversation = Py::opt_str(home.as_deref());
            number = at.map_or(Py::None, Py::int);
            said = Py::str(words.as_str());
        }
        Shape::Conversation { name: named, .. } => {
            let named = stored_py(named)?;
            if named.truthy() {
                name = named;
            }
        }
        Shape::Participant { alias, .. } => name = Py::opt_str(alias.as_deref()),
        Shape::Topic {
            name: named,
            conversation: home,
            ..
        } => {
            let named = stored_py(named)?;
            if named.truthy() {
                name = named;
            }
            conversation = Py::opt_str(home.as_deref());
        }
        Shape::Reaction { .. } | Shape::Other { .. } => {}
        // What these add to a row is what the door reads beside `resolve`: a held artifact's
        // deleted marking, an observation's label, an anchor's Conversation.
        Shape::Artifact {} | Shape::Observation {} | Shape::Anchor {} | Shape::ResponseSet {} => {
            return Err(python_says("an identity whose row the door's reads complete"));
        }
    }
    let what = got
        .kind
        .as_deref()
        .filter(|kind| !kind.is_empty())
        .unwrap_or("entry");
    Ok(dict([
        ("what", Py::str(what)),
        ("ref", Py::str(needle)),
        ("exact", Py::str("identity")),
        ("name", name),
        ("number", number),
        ("conversation", conversation),
        ("said", said),
    ]))
}

/// `ENTRY_REF`, of what's already lower case.
fn is_entry_ref(needle: &str) -> bool {
    let Some(hex) = ["ent-", "opr-", "adm-"]
        .iter()
        .find_map(|prefix| needle.strip_prefix(prefix))
    else {
        return false;
    };
    !hex.is_empty() && hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// What `_acquired_hits` and `_content_hits` add, for a Brain with nothing declared: no hits, and the
/// `not_searched` of a scan of nothing, or of no scan at all past the phrase's limit.
///
/// **The seam R5.2 replaces.** A Brain with a source declared forwards, which is `find`'s whole request.
fn acquired(scope: &mut dyn ReadScope) -> Result<(), OpError> {
    let mut any = false;
    scope.query(ANY_DECLARED, &[], &mut |_| {
        any = true;
        Ok(Flow::Stop)
    })?;
    if any {
        return Err(python_says(
            "acquired material: R5.2's source scan answers it",
        ));
    }
    Ok(())
}

fn nothing_scanned(raw: &str) -> Py {
    let phrase = raw.trim_start_matches(['@', '#']);
    if python::strip(phrase).chars().count() > PHRASE_CHARS {
        return Py::None;
    }
    dict([
        ("non_text", Py::int(0)),
        ("by_type", Py::Dict(Vec::new())),
        ("extraction", Py::Dict(Vec::new())),
        ("extraction_files", Py::List(Vec::new())),
        ("unreadable", Py::int(0)),
        ("unreadable_files", Py::List(Vec::new())),
        ("over_budget", Py::int(0)),
    ])
}

fn resolve_identity(
    record: &dyn RecordReader,
    class: ReadClass,
    needle: &str,
) -> Result<Option<Py>, OpError> {
    let request = ReadRequest {
        args: ResolveArgs {
            reference: needle.to_owned(),
            ..Default::default()
        },
        cursor: None,
        limit: None,
        deadline: Instant::now() + READ_SCOPE_LIMIT,
    };
    match crate::run(&Resolve, record, class, &request) {
        Ok(mut got) => {
            let row = got
                .rows
                .pop()
                .ok_or_else(|| python_says("resolve answered nothing"))?;
            Ok(Some(identity_row(needle, &row)?))
        }
        Err(OpError::NotFound { .. }) => Ok(None),
        Err(other) => Err(other),
    }
}

/// `self._entry(ref)`'s body's `name`, or nothing if the record doesn't hold it. Past that, whatever
/// the name is, as stored.
fn conversation_name_now(
    readings: &HashMap<Id, Reading>,
    conversation: &str,
) -> Result<Py, OpError> {
    let Some(reading) = readings.get(&Id(conversation.to_owned())) else {
        return Ok(Py::None);
    };
    if reading.python_says {
        return Err(python_says("a Conversation Python has to read"));
    }
    let body =
        pyjson::loads(&reading.body_json).ok_or_else(|| python_says("a body this can't read"))?;
    if !body.is_dict() {
        return Err(python_says("a body that isn't an object"));
    }
    Ok(body.get("name").cloned().unwrap_or(Py::None))
}

/// The coordinate grammar: the Turn at this number in each Conversation in scope.
fn coordinate(
    record: &dyn RecordReader,
    class: ReadClass,
    number: i128,
    scope_ids: &[String],
) -> Result<Vec<Py>, OpError> {
    let mut exact = Vec::new();
    for cid in scope_ids {
        let found = step(record, class, |scope| {
            let turns = turns_of(scope, cid)?;
            let ordered = numbered(&turns);
            let Some(tid) = usize::try_from(number)
                .ok()
                .and_then(|at| at.checked_sub(1))
                .and_then(|at| ordered.get(at))
            else {
                return Ok(None);
            };
            let tid = Id((*tid).to_owned());
            let asked = [tid.clone(), Id(cid.clone())];
            let readings = now_reads_walking_only_what_changed(scope, &asked)?;
            let reading = readings
                .get(&tid)
                .ok_or_else(|| python_says("a Turn that went between two reads"))?;
            if reading.python_says {
                return Err(python_says("a Turn Python has to read"));
            }
            Ok(Some((
                tid.0.clone(),
                conversation_name_now(&readings, cid)?,
                first_chars(&turn_line(reading)?, SAID_MAX),
            )))
        })?;
        if let Some((tid, name, said)) = found {
            exact.push(dict([
                ("what", Py::str("turn")),
                ("ref", Py::Str(tid)),
                ("exact", Py::str("coordinate")),
                ("conversation", Py::str(cid.as_str())),
                ("conversation_name", name),
                ("number", Py::int(number)),
                ("said", Py::Str(said)),
            ]));
        }
    }
    Ok(exact)
}

/// One link of the relation asked about, read for its row.
struct LinkHit {
    id: String,
    from: String,
    to: String,
}

/// `LINKS OF A NAMED RELATION`: a Link's relation is its name.
fn link_rows(scope: &mut dyn ReadScope, relation: &str) -> Result<Vec<Py>, OpError> {
    let mut hits: Vec<LinkHit> = Vec::new();
    scope.query(LINKS_OF, &[Param::Text(relation)], &mut |row| {
        hits.push(LinkHit {
            id: text(row, 0)?.unwrap_or_default(),
            from: text(row, 1)?.unwrap_or_default(),
            to: text(row, 2)?.unwrap_or_default(),
        });
        Ok(Flow::Continue)
    })?;
    if hits.is_empty() {
        return Ok(Vec::new());
    }
    let ids: Vec<Id> = hits.iter().map(|hit| Id(hit.id.clone())).collect();
    let standing = standing_many(scope, &ids, None)?;
    let froms: Vec<Id> = {
        let mut froms: Vec<Id> = hits.iter().map(|hit| Id(hit.from.clone())).collect();
        froms.sort();
        froms.dedup();
        froms
    };
    let aliases = alias_reads(scope, &froms)?;
    let mut out = Vec::with_capacity(hits.len());
    for hit in hits {
        let stands = standing
            .get(&Id(hit.id.clone()))
            .ok_or_else(|| python_says("no standing"))?
            .stands;
        let alias = aliases
            .get(&Id(hit.from.clone()))
            .ok_or_else(|| python_says("no alias"))?
            .as_ref()
            .ok_or_else(|| python_says("an alias this can't read"))?
            .clone()
            .unwrap_or_else(|| hit.from.clone());
        out.push(dict([
            ("what", Py::str("link")),
            ("ref", Py::Str(hit.id)),
            ("relation", Py::str(relation)),
            ("links_from", Py::Str(hit.from)),
            ("links_to", Py::Str(hit.to)),
            ("stands", Py::Bool(stands)),
            ("name", Py::Str(format!("{relation}: {alias}"))),
        ]));
    }
    Ok(out)
}

/// `Surface.find`: what's answered here for a Brain with no source declared, and `NotOwned` otherwise.
/// Blocking.
pub fn find(record: &dyn RecordReader, class: ReadClass, ask: &FindAsk) -> Result<Py, OpError> {
    find_in(record, class, ask, None)
}

/// [`find`], with the Window whose render engine reads a matching Turn's fillable blocks (`block`
/// hits). Without one, such a Turn is Python's.
pub fn find_in(
    record: &dyn RecordReader,
    class: ReadClass,
    ask: &FindAsk,
    window: Option<&Window>,
) -> Result<Py, OpError> {
    let raw = python::strip(&ask.q);
    let lowered = python::lower(raw).ok_or_else(|| python_says("a question in newer letters"))?;
    if !lowered.trim_start_matches(['@', '#']).is_empty() {
        step(record, class, acquired)?;
    }
    record_hits_in(record, class, ask, window)
}

/// `find`'s identity and text work: exact, block and record hits, and what a scan of nothing says. What
/// R5.2's acquired hits go after. Blocking.
pub fn record_hits(
    record: &dyn RecordReader,
    class: ReadClass,
    ask: &FindAsk,
) -> Result<Py, OpError> {
    record_hits_in(record, class, ask, None)
}

/// [`record_hits`], with the Window that reads fillable blocks (see [`find_in`]).
pub fn record_hits_in(
    record: &dyn RecordReader,
    class: ReadClass,
    ask: &FindAsk,
    window: Option<&Window>,
) -> Result<Py, OpError> {
    Ok(match record_rows_in(record, class, ask, window)? {
        Rows::Nothing(answer) => answer,
        Rows::Found { rows, exact } => answered(
            rows,
            exact,
            ask.limit,
            nothing_scanned(python::strip(&ask.q)),
            no_pending(),
        ),
    })
}

/// What `find`'s record work found, before acquired material is added after it.
pub enum Rows {
    /// Nothing to search for: the whole answer.
    Nothing(Py),
    /// Every record hit in the order Python offers them (exact, block, then the rest), untruncated,
    /// and how many of them are exact.
    Found { rows: Vec<Py>, exact: usize },
}

/// `_pending(None)`: nothing being made.
pub fn no_pending() -> Py {
    dict([
        ("extractions", Py::int(0)),
        ("by_type", Py::Dict(Vec::new())),
    ])
}

/// `find`'s answer over every row, record and acquired, in order: the page of `limit`, the counts,
/// and what the content scan didn't read (`not_searched`, `pending`).
pub fn answered(rows: Vec<Py>, exact: usize, limit: usize, not_searched: Py, pending: Py) -> Py {
    let mut rows = rows;
    let matched = rows.len();
    rows.truncate(limit);
    dict([
        ("found", Py::List(rows)),
        ("matched", Py::int(matched)),
        ("exact", Py::int(exact)),
        ("ambiguous", Py::Bool(exact > 1)),
        ("not_returned", Py::int(matched.saturating_sub(limit))),
        ("not_searched", not_searched),
        ("pending", pending),
    ])
}

/// `find`'s needle: the question stripped, lowered and without its leading `@`/`#`. `None` where
/// the lowering is Python's to do.
pub fn needle_of(q: &str) -> Option<String> {
    let lowered = python::lower(python::strip(q))?;
    Some(lowered.trim_start_matches(['@', '#']).to_owned())
}

/// `find`'s record work: exact, block and record hits, all of them, for [`answered`].
pub fn record_rows_in(
    record: &dyn RecordReader,
    class: ReadClass,
    ask: &FindAsk,
    window: Option<&Window>,
) -> Result<Rows, OpError> {
    let raw = python::strip(&ask.q);
    let lowered = python::lower(raw).ok_or_else(|| python_says("a question in newer letters"))?;
    let needle = lowered.trim_start_matches(['@', '#']);
    if needle.is_empty() {
        return Ok(Rows::Nothing(dict([
            ("found", Py::List(Vec::new())),
            ("matched", Py::int(0)),
            ("why_not", Py::str("nothing to search for")),
        ])));
    }
    // A deleted Turn reads `[deleted]` (`_turn_line`), which Python searches like any words and no
    // index holds: a needle inside it is Python's, at every length.
    if "[deleted]".contains(needle) {
        return Err(python_says("a needle inside what a deleted Turn reads"));
    }
    // FTS5's trigram tokenizer has no posting for one- and two-character substrings: those are
    // asked of migration 0008's gram index (see [`GRAM_CANDIDATES`]); a Brain without it, or a
    // needle it can't spell, is Python's.

    let mut exact: Vec<Py> = Vec::new();
    if is_entry_ref(needle)
        && let Some(row) = resolve_identity(record, class, needle)?
    {
        exact.push(row);
    }
    // `needle.isdigit()`: past ASCII, `int` reads what it reads and raises on some.
    if !needle.is_ascii() && needle.chars().all(char::is_numeric) {
        return Err(python_says("a number in other digits"));
    }
    if needle.bytes().all(|b| b.is_ascii_digit()) {
        // A Brain-wide coordinate intentionally asks every Conversation. This is an indexed Kind
        // read, not broad text retrieval; `here` narrows it to one Conversation.
        let at = match python::int(needle) {
            python::PythonInt::Value(at) => at,
            _ => return Err(python_says("a number past what `int` reads")),
        };
        let scope_ids: Vec<String> = match &ask.here {
            Some(here) if !here.is_empty() => vec![here.clone()],
            _ => step(record, class, |scope| all_of_kind(scope, CONVERSATION))?
                .into_iter()
                .map(|(id, _)| id)
                .collect(),
        };
        exact.extend(coordinate(record, class, at, &scope_ids)?);
    }

    let candidates = indexed_candidates(record, class, needle, ask.limit.saturating_mul(3))?;
    let ids: Vec<Id> = candidates.iter().map(|row| Id(row.id.clone())).collect();
    let readings = if ids.is_empty() {
        HashMap::new()
    } else {
        step(record, class, |scope| {
            now_reads_walking_only_what_changed(scope, &ids).map_err(OpError::from)
        })?
    };
    let mut participants = Vec::new();
    let mut named = Vec::new();
    let mut turn_candidates = Vec::new();
    // Progressive expansion finds a name by its words before its substrings; Python lists
    // Participants as they were added and each Conversation before its own Topics.
    let mut candidates = candidates;
    candidates.sort_by_key(|candidate| {
        (
            candidate.kind != PARTICIPANT,
            candidate.group,
            candidate.kind != CONVERSATION,
            candidate.seq,
        )
    });
    for candidate in candidates {
        let Some(reading) = readings.get(&Id(candidate.id.clone())) else {
            continue;
        };
        if reading.python_says {
            return Err(python_says("an indexed entry Python has to read"));
        }
        let body = pyjson::loads(&reading.body_json)
            .ok_or_else(|| python_says("a body this can't read"))?;
        match candidate.kind.as_str() {
            PARTICIPANT => {
                let (alias, lowered) = name_of(&body, "alias")?;
                if progressive_match(&lowered, needle) {
                    participants.push(dict([
                        ("what", Py::str(PARTICIPANT)),
                        ("ref", Py::Str(candidate.id)),
                        ("name", Py::str(alias)),
                    ]));
                }
            }
            CONVERSATION => {
                let (name, lowered) = name_of(&body, "name")?;
                if progressive_match(&lowered, needle) {
                    named.push(dict([
                        ("what", Py::str(CONVERSATION)),
                        ("ref", Py::Str(candidate.id)),
                        ("name", Py::str(name)),
                    ]));
                }
            }
            "topic" => {
                let (name, lowered) = name_of(&body, "name")?;
                if progressive_match(&lowered, needle) {
                    named.push(dict([
                        ("what", Py::str("topic")),
                        ("ref", Py::Str(candidate.id)),
                        ("name", Py::str(name)),
                        (
                            "conversation",
                            candidate.conversation.map_or(Py::None, Py::Str),
                        ),
                    ]));
                }
            }
            "contribution" => {
                let said = turn_line(reading)?;
                let lowered =
                    python::lower(&said).ok_or_else(|| python_says("words in newer letters"))?;
                if progressive_match(&lowered, needle) {
                    let parts = body.get("parts").cloned().unwrap_or(Py::None);
                    turn_candidates.push((candidate, said, parts));
                }
            }
            _ => {}
        }
    }

    let mut found = participants;
    found.extend(named);
    if needle.contains('-') {
        found.extend(step(record, class, |scope| link_rows(scope, needle))?);
    }

    let seen: HashSet<String> = exact
        .iter()
        .filter_map(|row| row.get("ref").and_then(Py::as_str))
        .map(str::to_owned)
        .collect();
    let homes: Vec<Id> = {
        let mut homes: Vec<Id> = turn_candidates
            .iter()
            .filter_map(|(candidate, _, _)| candidate.conversation.clone().map(Id))
            .collect();
        homes.sort();
        homes.dedup();
        homes
    };
    let home_readings = if homes.is_empty() {
        HashMap::new()
    } else {
        step(record, class, |scope| {
            now_reads_walking_only_what_changed(scope, &homes).map_err(OpError::from)
        })?
    };
    let mut numbering: HashMap<String, HashMap<String, usize>> = HashMap::new();
    for home in &homes {
        let turns = step(record, class, |scope| turns_of(scope, &home.0))?;
        numbering.insert(
            home.0.clone(),
            numbered(&turns)
                .into_iter()
                .enumerate()
                .map(|(at, id)| (id.to_owned(), at + 1))
                .collect(),
        );
    }
    let turn_cap = ask.limit.saturating_mul(3);
    let mut turn_home: Option<String> = None;
    let mut home_at_cap = false;
    let mut home_only_first = false;
    let mut forms: Vec<Py> = Vec::new();
    for (candidate, said, parts) in turn_candidates {
        if seen.contains(&candidate.id) {
            continue;
        }
        let Some(home) = candidate.conversation else {
            return Err(python_says("an indexed Turn with no Conversation"));
        };
        if turn_home.as_deref() != Some(&home) {
            turn_home = Some(home.clone());
            home_at_cap = false;
            home_only_first = found.len() >= turn_cap;
        }
        if home_at_cap {
            continue;
        }
        let conversation_name = conversation_name_now(&home_readings, &home)?;
        let number = numbering
            .get(&home)
            .and_then(|numbers| numbers.get(&candidate.id))
            .map_or(Py::None, |number| Py::int(*number));
        // Once Python has reached its cap, each later Conversation reads exactly its first Turn
        // and stops. An indexed candidate past #1 proves that first Turn did not match.
        if home_only_first {
            home_at_cap = true;
            if number != Py::int(1) {
                continue;
            }
        }
        // A matching Turn holding a fillable block is also a `block` hit for each title and
        // field label that matches, offered before every other text hit.
        if fill_fence(&said)? {
            let Some(window) = window else {
                return Err(python_says("a matching Turn with a fillable block: the render engine"));
            };
            forms.extend(form_hits(
                record,
                class,
                window,
                &candidate.id,
                &parts,
                needle,
                &home,
                &conversation_name,
                &number,
            )?);
        }
        found.push(dict([
            ("what", Py::str("turn")),
            ("ref", Py::Str(candidate.id)),
            ("conversation", Py::Str(home)),
            ("conversation_name", conversation_name),
            ("number", number),
            ("said", Py::Str(first_chars(&said, SAID_MAX))),
        ]));
        home_at_cap = found.len() >= turn_cap;
    }

    // `here` doesn't filter: it only decides what is offered first.
    if let Some(here) = ask.here.as_deref().filter(|here| !here.is_empty()) {
        found.sort_by_key(|row| {
            i32::from(row.get("conversation").and_then(Py::as_str) != Some(here))
        });
    }

    if let Some(here) = ask.here.as_deref().filter(|here| !here.is_empty()) {
        forms.sort_by_key(|row| {
            i32::from(row.get("conversation").and_then(Py::as_str) != Some(here))
        });
    }
    let exact_count = exact.len();
    let mut rows = exact;
    rows.extend(forms);
    rows.extend(found);
    Ok(Rows::Found {
        rows,
        exact: exact_count,
    })
}

// -- fillable blocks (forms build, P6) -------------------------------------------------------------

/// `_FILL_TYPES`: the block types that take answers.
const FILL_TYPES: [&str; 4] = ["form", "checklist", "table", "pad"];
/// `FIELDS_MAX`: the most fields a block lists; only these are searched.
const FIELDS_MAX: usize = 100;

/// `_FILL_FENCE.search(said)`, exactly: `^[ \t]*(?:`{3,}|~{3,})[ \t]*(?:form|checklist|table|pad|panel)\b`
/// with `re.M`. A word followed by a letter past ASCII is Python's `\w` to decide.
fn fill_fence(said: &str) -> Result<bool, OpError> {
    for line in said.split('\n') {
        let line = line.trim_start_matches([' ', '\t']);
        let Some(mark) = line.chars().next().filter(|c| matches!(c, '`' | '~')) else {
            continue;
        };
        let run = line.chars().take_while(|c| *c == mark).count();
        if run < 3 {
            continue;
        }
        let info = line[run..].trim_start_matches([' ', '\t']);
        for word in ["form", "checklist", "table", "pad", "panel"] {
            let Some(after) = info.strip_prefix(word) else {
                continue;
            };
            match after.chars().next() {
                None => return Ok(true),
                Some(c) if !c.is_ascii() => {
                    return Err(python_says("a fence word followed by a letter `\\w` decides"));
                }
                Some(c) if c.is_ascii_alphanumeric() || c == '_' => {}
                Some(_) => return Ok(true),
            }
        }
    }
    Ok(false)
}

/// `(x or "").lower()` of a title or a label.
fn lowered_or_empty(v: Option<&Py>) -> Result<String, OpError> {
    match v {
        None | Some(Py::None) => Ok(String::new()),
        Some(Py::Str(t)) => python::lower(t).ok_or_else(|| python_says("words in newer letters")),
        Some(v) if !v.truthy() => Ok(String::new()),
        Some(_) => Err(python_says("a title or label that isn't text")),
    }
}

/// `{k: f.get(k) for k in ("id", "label", "kind", "required")}` of each field, the first
/// `FIELDS_MAX`.
fn listed_fields(check: &Py) -> Result<Vec<Py>, OpError> {
    let Some(fields) = check.get("fields").and_then(Py::as_list) else {
        return Err(python_says("a fill check without its fields"));
    };
    Ok(fields
        .iter()
        .take(FIELDS_MAX)
        .map(|f| {
            dict(["id", "label", "kind", "required"].map(|k| (k, f.get(k).cloned().unwrap_or(Py::None))))
        })
        .collect())
}

fn engine<T>(got: crate::fill::Got<T>) -> Result<T, OpError> {
    got.map_err(|stop| match stop {
        crate::fill::Stop::Op(e) => e,
        _ => python_says("a fill check only Python's engine words"),
    })
}

/// One fillable block as `Surface._fill_blocks` reads it: (type, name, part, title, saveable,
/// why, fields).
struct FillBlock {
    kind: Py,
    name: Py,
    part: Py,
    title: Py,
    unsaveable_why: Option<Py>,
    fields: Vec<Py>,
}

/// `Surface._fill_blocks(root, parts)`'s blocks: none where the post's objects can't be read (Python
/// catches what `post_objects` raises, and an extraction that didn't run lists nothing).
fn fill_blocks(
    record: &dyn RecordReader,
    class: ReadClass,
    window: &Window,
    root: &str,
    parts: &Py,
) -> Result<Vec<FillBlock>, OpError> {
    use crate::window::Finished;
    use crate::window::objects::{Objects, ObjectsArgs, ObjectsAsk};
    let bundle = window.bundle()?;
    let request = ReadRequest {
        args: ObjectsArgs {
            bundle: bundle.clone(),
            ask: ObjectsAsk::Post {
                root: root.to_owned(),
                version: None,
            },
        },
        cursor: None,
        limit: None,
        deadline: Instant::now() + READ_SCOPE_LIMIT,
    };
    let planned = match crate::run(&Objects { window }, record, class, &request) {
        Ok(mut got) => got.rows.pop().map(|crate::window::Prepared(plan)| plan),
        Err(OpError::BadRequest { .. } | OpError::NotFound { .. }) => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    let Some(plan) = planned else {
        return Err(python_says("objects with no answer"));
    };
    let listing = match plan.finish(window) {
        Ok(Finished::Answer(body)) => body,
        Ok(Finished::Unresolved(_)) | Err(OpError::BadRequest { .. } | OpError::NotFound { .. }) => {
            return Ok(Vec::new());
        }
        Err(e) => return Err(e),
    };
    if !listing.get("extracted").is_some_and(Py::truthy) {
        return Ok(Vec::new());
    }
    let Some(objects) = listing.get("objects").and_then(Py::as_list) else {
        return Err(python_says("an object listing without its objects"));
    };
    let parts = match parts {
        Py::List(items) => items.as_slice(),
        _ => &[],
    };
    let checker = crate::fill::Checker {
        engines: window.engines(),
        bundle: &bundle,
        path: &window.bundle_text(),
    };
    let mut out = Vec::new();
    for o in objects {
        let kind = o.get("type").and_then(Py::as_str);
        if o.get("kind").and_then(Py::as_str) != Some("block")
            || !kind.is_some_and(|k| FILL_TYPES.contains(&k))
        {
            continue;
        }
        let kind = kind.unwrap_or_default();
        let part = o.get("part").cloned().unwrap_or(Py::None);
        let text = match &part {
            Py::Int(d) => d
                .parse::<usize>()
                .ok()
                .and_then(|i| parts.get(i))
                .filter(|p| p.is_dict())
                .and_then(|p| p.get("text").cloned()),
            _ => None,
        };
        let text = match text {
            None | Some(Py::None) => None,
            Some(Py::Str(t)) => Some(t),
            Some(_) => return Err(python_says("a part whose text `str()` would spell")),
        };
        let name = o.get("name").cloned().unwrap_or(Py::None);
        let unnamed = !name.truthy() || text.is_none();
        let read = if kind == "table" || unnamed {
            let block = o.get("block").cloned().unwrap_or(Py::Dict(Vec::new()));
            let said = |k: &str| match block.get(k) {
                None | Some(Py::None) => Ok(String::new()),
                Some(v) if !v.truthy() => Ok(String::new()),
                Some(Py::Str(t)) => Ok(t.clone()),
                Some(_) => Err(python_says("a block field `str()` would spell")),
            };
            let closed = !matches!(block.get("closed"), Some(Py::Bool(false)));
            Some(engine(checker.fill_of(&said("type")?, &said("info")?, &said("body")?, closed))?)
        } else {
            None
        };
        if kind == "table" && read.as_ref().is_some_and(|r| r.get("fillable") == Some(&Py::Bool(false))) {
            continue;
        }
        let title = o.get("title").cloned().unwrap_or(Py::None);
        if unnamed {
            let fields = match &read {
                Some(r) => listed_fields(r)?,
                None => Vec::new(),
            };
            let why = match o.get("duplicate") {
                Some(d) if d.truthy() => {
                    let Py::Str(d) = d else {
                        return Err(python_says("a duplicate name Python formats its own way"));
                    };
                    format!("another block in this post also says name={d}")
                }
                _ => "it has no usable name=".to_owned(),
            };
            out.push(FillBlock {
                kind: Py::str(kind),
                name,
                part,
                title,
                unsaveable_why: Some(Py::List(vec![Py::Str(why)])),
                fields,
            });
            continue;
        }
        let Py::Str(block_name) = &name else {
            return Err(python_says("a block name `str()` would spell"));
        };
        let check = engine(checker.answers(text.as_deref().unwrap_or_default(), block_name, Py::Dict(Vec::new())))?;
        let unsaveable_why = match check.get("saveable") {
            Some(Py::Bool(false)) => Some(check.get("why").cloned().unwrap_or(Py::None)),
            Some(Py::Bool(true)) => None,
            _ => return Err(python_says("a fill check saying nothing of what is saveable")),
        };
        out.push(FillBlock {
            kind: Py::str(kind),
            name,
            part,
            title,
            unsaveable_why,
            fields: listed_fields(&check)?,
        });
    }
    Ok(out)
}

/// `Surface._form_hits(tid, e, needle, conv, number)`: a block whose title matches, and each field
/// whose label does.
#[allow(clippy::too_many_arguments, reason = "the hit's own coordinates")]
fn form_hits(
    record: &dyn RecordReader,
    class: ReadClass,
    window: &Window,
    tid: &str,
    parts: &Py,
    needle: &str,
    home: &str,
    conversation_name: &Py,
    number: &Py,
) -> Result<Vec<Py>, OpError> {
    let mut out = Vec::new();
    for b in fill_blocks(record, class, window, tid, parts)? {
        let mut base = dict([
            ("what", Py::str("block")),
            ("ref", Py::str(tid)),
            ("conversation", Py::str(home)),
            ("conversation_name", conversation_name.clone()),
            ("number", number.clone()),
            ("type", b.kind.clone()),
            ("block", b.name.clone()),
            ("part", b.part.clone()),
            ("title", b.title.clone()),
        ]);
        if let Some(why) = &b.unsaveable_why {
            base.set("saveable", Py::Bool(false));
            base.set("why", why.clone());
        }
        if lowered_or_empty(Some(&b.title))?.contains(needle) {
            let mut hit = base.clone();
            hit.set("matched", Py::str("title"));
            out.push(hit);
        }
        for f in &b.fields {
            if lowered_or_empty(f.get("label"))?.contains(needle) {
                let mut hit = base.clone();
                hit.set("matched", Py::str("field"));
                hit.set("field", f.get("id").cloned().unwrap_or(Py::None));
                hit.set("label", f.get("label").cloned().unwrap_or(Py::None));
                out.push(hit);
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fence_is_as_python_s_fill_fence_reads_it() {
        let yes = |t: &str| assert!(fill_fence(t).unwrap(), "{t:?}");
        let no = |t: &str| assert!(!fill_fence(t).unwrap(), "{t:?}");
        yes("```form name=x");
        yes("words\n \t~~~~ checklist\n");
        yes("```table");
        yes("```  pad");
        yes("````panel\n");
        yes("```form-x");
        no("```formal");
        no("```form_x");
        no("``form");
        no("a ```form");
        no("```chart");
        no("\r```form");
        no("``~form");
        assert!(fill_fence("```formé").is_err(), "a letter past ASCII is Python's \\w to decide");
    }

    #[test]
    fn an_entry_ref_is_lower_case_hex_after_its_prefix() {
        assert!(is_entry_ref("ent-0a"));
        assert!(is_entry_ref("adm-9"));
        assert!(!is_entry_ref("ent-"));
        assert!(!is_entry_ref("ent-xyz"));
        assert!(!is_entry_ref("def-0a"));
    }

    #[test]
    fn a_phrase_past_the_scan_s_limit_has_no_scan_to_report() {
        assert!(matches!(nothing_scanned("#word"), Py::Dict(_)));
        assert_eq!(nothing_scanned(&"x".repeat(501)), Py::None);
        assert!(matches!(nothing_scanned(&"x".repeat(500)), Py::Dict(_)));
    }

    #[test]
    fn numbering_is_by_time_and_stable() {
        let turns = vec![
            ("a".to_owned(), 2.0),
            ("b".to_owned(), 1.0),
            ("c".to_owned(), 2.0),
        ];
        assert_eq!(numbered(&turns), ["b", "a", "c"]);
    }
}
