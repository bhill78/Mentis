//! `knowledge._matching`: which propositional material a question's words reach, and in what order.
//!
//! Python reads every entry of every propositional Kind for each question, counts how many hold
//! each word and takes the median statement length, then orders what matched by BM25 with
//! presence-only term frequency. The same numbers are kept here by migration `0007-recall-index`,
//! so nothing unmatched is read: how many hold a word is how many index rows it reaches, and the
//! count and median come from the length histogram. The cost of a question is the material its
//! words reach, never the record's history.

use std::collections::{BTreeMap, HashMap};

use mentis_record::{Flow, Param, ReadScope, Value};

use crate::pyjson::{Py, loads};
use crate::vocabulary::KindDefinition;
use crate::window::reads::text;
use crate::{OpError, python::strip};

const K1: f64 = 1.2;
const B: f64 = 0.75;
const REAL_OVERLAP: usize = 2;
const ORDINARY_CHARS: f64 = 600.0;
const MIN_SHARE: f64 = 0.5;

/// Bodies SQL can't judge (not strict JSON, or holding a NUL) are read whole; past this many the
/// question is Python's.
const UNMEASURED_MOST: usize = 64;

const INDEXED: &str = "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'recall_words'";
/// Each word's postings, with each posting's Kind and length. `?1` is the words, each quoted as an
/// FTS5 string; `?2` the propositional Kinds.
const CANDIDATES: &str = "SELECT j.key, e.seq, e.length FROM json_each(?1) AS j \
     CROSS JOIN recall_words CROSS JOIN recall_entry AS e \
     WHERE recall_words.words MATCH j.value AND e.seq = recall_words.rowid \
       AND e.kind IN (SELECT value FROM json_each(?2))";
const HISTOGRAM: &str = "SELECT length, entries FROM recall_length \
     WHERE kind IN (SELECT value FROM json_each(?1))";
const UNMEASURED: &str = "SELECT seq FROM recall_entry \
     WHERE length IS NULL AND kind IN (SELECT value FROM json_each(?1)) LIMIT 65";
const UNMEASURED_BODIES: &str =
    "SELECT seq, body FROM entry WHERE seq IN (SELECT value FROM json_each(?1))";

pub(super) const STATEMENTS: &[&str] = &[CANDIDATES, HISTOGRAM, UNMEASURED, UNMEASURED_BODIES];

/// One entry the question's words reach enough of, before anything about its standing is asked.
#[derive(Clone, Debug)]
pub(super) struct Candidate {
    pub seq: i64,
    /// Indexes into the wanted words, in their order.
    pub content: Vec<usize>,
    /// Python's `_weight`.
    pub weight: f64,
}

/// `(text + " " + (limits or "")).lower()` of a body that states something, as `_matching` reads
/// it: `None` where it doesn't.
pub(super) fn statement(body: &Py) -> Result<Option<String>, OpError> {
    let body = match body {
        Py::Dict(_) => body,
        other if !other.truthy() => return Ok(None),
        _ => {
            return Err(OpError::NotOwned {
                why: "recall: a body that isn't an object".into(),
            });
        }
    };
    let Some(Py::Str(said)) = body.get("text") else {
        return Ok(None);
    };
    if strip(said).is_empty() {
        return Ok(None);
    }
    let limits = match body.get("limits") {
        Some(Py::Str(limits)) if !strip(limits).is_empty() => limits.as_str(),
        _ => "",
    };
    Ok(Some(format!("{said} {limits}").to_lowercase()))
}

/// `round(value, 9)`.
fn round9(value: f64) -> f64 {
    format!("{value:.9}").parse().unwrap_or(value)
}

fn norm_at(length: f64, against: f64) -> f64 {
    let against = if against == 0.0 { 1.0 } else { against };
    let ratio = (length / against).round_ties_even().max(1.0);
    (K1 + 1.0) / (1.0 + K1 * (1.0 - B + B * ratio))
}

/// CPython 3.12's `sum` of floats: the first as it is, then Neumaier's compensated summation.
fn sum(values: impl Iterator<Item = f64>) -> f64 {
    let mut values = values;
    let Some(mut total) = values.next() else {
        return 0.0;
    };
    let mut lost = 0.0f64;
    for value in values {
        let next = total + value;
        if total.abs() >= value.abs() {
            lost += (total - next) + value;
        } else {
            lost += (value - next) + total;
        }
        total = next;
    }
    if lost != 0.0 && lost.is_finite() {
        total += lost;
    }
    total
}

/// What the ranking needs of every propositional statement: how long each is.
#[derive(Default)]
struct Lengths {
    held: BTreeMap<i64, i64>,
    entries: i64,
}

impl Lengths {
    fn add(&mut self, length: i64, entries: i64) {
        *self.held.entry(length).or_default() += entries;
        self.entries += entries;
    }

    /// `float(lens[len(lens) // 2]) if lens else 1.0`.
    fn median(&self) -> f64 {
        let mut left = self.entries / 2;
        for (length, entries) in &self.held {
            if left < *entries {
                return *length as f64;
            }
            left -= *entries;
        }
        1.0
    }
}

fn integer(value: Value<'_>) -> Result<i64, mentis_record::RecordError> {
    match value {
        Value::Integer(value) => Ok(value),
        _ => Err(mentis_record::RecordError::Sqlite {
            detail: "the recall index holds something that isn't an integer".into(),
        }),
    }
}

/// Every propositional entry that holds enough of `wanted` for its length, with its weight. Not
/// yet in order: the order's last keys are the entry's time and place, read with its words.
pub(super) fn matching(
    scope: &mut dyn ReadScope,
    wanted: &[String],
    kinds: &BTreeMap<String, KindDefinition>,
) -> Result<Vec<Candidate>, OpError> {
    if wanted.is_empty() {
        return Ok(Vec::new());
    }
    let mut indexed = false;
    scope.query(INDEXED, &[], &mut |_| {
        indexed = true;
        Ok(Flow::Stop)
    })?;
    if !indexed {
        return Err(OpError::NotOwned {
            why: "recall: this Brain has no recall index (0007-recall-index is not applied)".into(),
        });
    }
    let mut propositional = Vec::new();
    for (name, definition) in kinds {
        if definition.knowing.string()?.as_deref() == Some("that") {
            propositional.push(name.as_str());
        }
    }
    if propositional.is_empty() {
        return Ok(Vec::new());
    }
    let propositional = mentis_rules::id_list(propositional);

    // The words are ASCII letters and digits (`tokens_of`), so each is a plain FTS5 string.
    let quoted: Vec<String> = wanted.iter().map(|word| format!("\"{word}\"")).collect();
    let quoted = mentis_rules::id_list(quoted.iter().map(String::as_str));
    let mut holding = vec![0i64; wanted.len()];
    // seq -> (length, words held)
    let mut reached: HashMap<i64, (i64, Vec<usize>)> = HashMap::new();
    scope.query(
        CANDIDATES,
        &[Param::Text(&quoted), Param::Text(&propositional)],
        &mut |row| {
            let word = usize::try_from(integer(row.value(0)?)?).unwrap_or(usize::MAX);
            let seq = integer(row.value(1)?)?;
            let length = integer(row.value(2)?)?;
            if let Some(count) = holding.get_mut(word) {
                *count += 1;
                reached
                    .entry(seq)
                    .or_insert_with(|| (length, Vec::new()))
                    .1
                    .push(word);
            }
            Ok(Flow::Continue)
        },
    )?;

    let mut lengths = Lengths::default();
    scope.query(HISTOGRAM, &[Param::Text(&propositional)], &mut |row| {
        lengths.add(integer(row.value(0)?)?, integer(row.value(1)?)?);
        Ok(Flow::Continue)
    })?;

    let mut unmeasured = Vec::new();
    scope.query(UNMEASURED, &[Param::Text(&propositional)], &mut |row| {
        unmeasured.push(integer(row.value(0)?)?);
        Ok(Flow::Continue)
    })?;
    if unmeasured.len() > UNMEASURED_MOST {
        return Err(OpError::NotOwned {
            why: "recall: more bodies the index can't judge than are read for one question".into(),
        });
    }
    if !unmeasured.is_empty() {
        let list = serde_json::to_string(&unmeasured).expect("integers are JSON");
        let mut bodies = Vec::new();
        scope.query(UNMEASURED_BODIES, &[Param::Text(&list)], &mut |row| {
            bodies.push((integer(row.value(0)?)?, text(row, 1)?));
            Ok(Flow::Continue)
        })?;
        for (seq, body) in bodies {
            let body = match body {
                None => Py::None,
                Some(body) => loads(&body).ok_or_else(|| OpError::NotOwned {
                    why: "recall: a body Python has to read".into(),
                })?,
            };
            let Some(lowered) = statement(&body)? else {
                continue;
            };
            let length = i64::try_from(lowered.chars().count()).unwrap_or(i64::MAX);
            lengths.add(length, 1);
            for (at, word) in wanted.iter().enumerate() {
                if lowered.contains(word.as_str()) {
                    holding[at] += 1;
                    reached
                        .entry(seq)
                        .or_insert_with(|| (length, Vec::new()))
                        .1
                        .push(at);
                }
            }
        }
    }

    let read = lengths.entries as f64;
    let median = lengths.median();
    let rarity: Vec<f64> = holding
        .iter()
        .map(|seen| ((read + 1.0) / (*seen as f64 + 1.0)).ln())
        .collect();
    let need = if wanted.len() > REAL_OVERLAP {
        REAL_OVERLAP
    } else {
        1
    };
    let mut found = Vec::new();
    for (seq, (length, mut content)) in reached {
        content.sort_unstable();
        if content.len() < need {
            continue;
        }
        let length = length as f64;
        // Enough of it, for its length.
        if content.len() != wanted.len()
            && norm_at(length, ORDINARY_CHARS) * (content.len() as f64) < MIN_SHARE * need as f64
        {
            continue;
        }
        let weight = round9(norm_at(length, median) * sum(content.iter().map(|at| rarity[*at])));
        found.push(Candidate {
            seq,
            content,
            weight,
        });
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_median_is_the_upper_middle_of_the_lengths_with_their_counts() {
        let mut lengths = Lengths::default();
        assert_eq!(lengths.median(), 1.0);
        for (length, entries) in [(30, 1), (10, 2), (20, 1)] {
            lengths.add(length, entries);
        }
        // 10 10 20 30 -> index 2
        assert_eq!(lengths.median(), 20.0);
    }

    #[test]
    fn rounding_and_summation_are_python_s() {
        assert_eq!(round9(0.123_456_789_5), 0.123_456_789);
        assert_eq!(round9(2.5e-9), 0.000_000_003);
        // `sum([0.1] * 10) == 1.0` from Python 3.12.
        assert_eq!(sum(std::iter::repeat_n(0.1, 10)), 1.0);
        assert_eq!(norm_at(100.0, 600.0), (1.2 + 1.0) / (1.0 + 1.2 * 1.0));
    }
}
