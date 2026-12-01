//! Which delivery records named each item (`ladder.delivered_to`, `web/ladder.py`'s `_Reads`).
//!
//! The record holds no index from a delivered item to its delivery, and Python decodes every
//! delivery record for each answer. This keeps that index beside the reader: built once, then
//! brought forward by the records written since, by `delivery.seq`. A delivery's
//! `behavioural_sources` are never rewritten (erasure replaces `material` alone), so what is kept
//! stays true. It holds no authority and no words.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use mentis_record::{Flow, Param, ReadScope, Value};
use serde::Deserialize;

use crate::OpError;
use crate::pyjson::{Py, loads};
use crate::stored::python_says;
use crate::window::reads::{number, text};

/// The next records after a position, a page at a time, so each scope keeps what it read.
const SINCE: &str = "SELECT seq, execution, participant, runtime, conversation, at, \
     behavioural_sources FROM delivery WHERE seq > ?1 ORDER BY seq LIMIT 500";

pub const STATEMENTS: &[&str] = &[SINCE];

/// One delivery record, as far as the reads name it.
#[derive(Debug)]
pub struct Delivery {
    pub seq: i64,
    pub execution: Option<String>,
    pub participant: Option<String>,
    pub runtime: Option<String>,
    pub conversation: Option<String>,
    /// `at`, as Python hands it on.
    pub at: Py,
}

/// One delivery of one item: the record and the tier its first source naming the item gave it.
#[derive(Clone, Debug)]
pub struct Named {
    pub delivery: Arc<Delivery>,
    pub tier: Option<Arc<str>>,
    /// A tier that isn't text, which Python would show as it is.
    pub odd: bool,
}

#[derive(Default)]
struct Held {
    through: i64,
    by: HashMap<String, Vec<Named>>,
}

/// The kept index of one Brain.
#[derive(Default)]
pub struct Index {
    held: Mutex<Held>,
}

#[derive(Deserialize)]
struct Source {
    #[serde(default)]
    source_id: Option<serde_json::Value>,
    #[serde(default)]
    tier: Option<serde_json::Value>,
    #[serde(default)]
    scope: Option<serde_json::Value>,
    #[serde(default)]
    supplied_as: Option<serde_json::Value>,
}

/// `_tier_of_source`.
fn tier_of(source: &Source) -> (Option<Arc<str>>, bool) {
    if let Some(tier) = &source.tier {
        match tier {
            serde_json::Value::String(tier) if !tier.is_empty() => {
                return (Some(tier.as_str().into()), false);
            }
            serde_json::Value::Null | serde_json::Value::Bool(false) => {}
            serde_json::Value::String(_) => {}
            _ => return (None, true),
        }
    }
    let scope = match &source.scope {
        Some(serde_json::Value::String(scope)) => scope.as_str(),
        Some(serde_json::Value::Null | serde_json::Value::Bool(false)) | None => "",
        Some(_) => return (None, true),
    };
    if scope.starts_with("question:") {
        return (Some("adopted".into()), false);
    }
    if source.supplied_as.as_ref().and_then(|v| v.as_str()) == Some("governance") {
        return (Some("governing".into()), false);
    }
    (None, false)
}

impl Index {
    /// The deliveries naming each of `ids`, oldest record first, as of `read`.
    pub fn naming(
        &self,
        read: &mut dyn ReadScope,
        ids: &[String],
    ) -> Result<HashMap<String, Vec<Named>>, OpError> {
        let now = i64::try_from(read.position().delivery).unwrap_or(i64::MAX);
        let mut held = self
            .held
            .lock()
            .map_err(|_| python_says("the delivery index is unusable"))?;
        while held.through < now {
            let mut page = Vec::new();
            read.query(SINCE, &[Param::Integer(held.through)], &mut |row| {
                let seq = match row.value(0)? {
                    Value::Integer(seq) => seq,
                    _ => 0,
                };
                page.push((
                    Delivery {
                        seq,
                        execution: text(row, 1)?,
                        participant: text(row, 2)?,
                        runtime: text(row, 3)?,
                        conversation: text(row, 4)?,
                        at: number(row, 5)?,
                    },
                    text(row, 6)?,
                ));
                Ok(Flow::Continue)
            })?;
            if page.is_empty() {
                break;
            }
            // Parsed whole before any of it is kept, so a page is kept entirely or not at all.
            let mut parsed = Vec::with_capacity(page.len());
            for (delivery, sources) in page {
                let sources = sources.unwrap_or_default();
                let sources: Vec<Source> = match serde_json::from_str::<Option<Vec<Source>>>(
                    &sources,
                ) {
                    Ok(sources) => sources.unwrap_or_default(),
                    // `{}` and `""` hold no source; anything else Python reads its own way.
                    Err(_) if loads(&sources).is_some_and(|value| !value.truthy()) => Vec::new(),
                    Err(_) => return Err(python_says("delivery sources this can't read")),
                };
                parsed.push((Arc::new(delivery), sources));
            }
            for (delivery, sources) in parsed {
                held.through = delivery.seq;
                let mut seen = HashSet::new();
                for source in &sources {
                    let Some(serde_json::Value::String(id)) = &source.source_id else {
                        continue;
                    };
                    if id.is_empty() || !seen.insert(id.as_str()) {
                        continue;
                    }
                    let (tier, odd) = tier_of(source);
                    held.by.entry(id.clone()).or_default().push(Named {
                        delivery: delivery.clone(),
                        tier,
                        odd,
                    });
                }
            }
        }
        // A scope older than what is held reads only what it could see.
        Ok(ids
            .iter()
            .map(|id| {
                let found = held.by.get(id).map_or_else(Vec::new, |named| {
                    named
                        .iter()
                        .take_while(|one| one.delivery.seq <= now)
                        .cloned()
                        .collect()
                });
                (id.clone(), found)
            })
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn source(text: &str) -> Source {
        serde_json::from_str(text).unwrap()
    }

    #[test]
    fn a_tier_is_the_recorded_one_or_what_the_composition_could_have_meant() {
        let tier = |text: &str| tier_of(&source(text)).0.map(|tier| tier.to_string());
        assert_eq!(tier(r#"{"tier":"experience"}"#).as_deref(), Some("experience"));
        assert_eq!(tier(r#"{"tier":null,"scope":"question:x"}"#).as_deref(), Some("adopted"));
        assert_eq!(tier(r#"{"scope":"here","supplied_as":"governance"}"#).as_deref(), Some("governing"));
        assert_eq!(tier(r#"{"scope":"here"}"#), None);
        assert!(tier_of(&source(r#"{"tier":3}"#)).1);
    }
}
