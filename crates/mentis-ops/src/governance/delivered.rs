//! Which delivery records named each item (`ladder.delivered_to`, `governance.deliveries_naming`).
//!
//! The record holds no index from a delivered item to its delivery, and Python decodes every
//! delivery record for each answer. This keeps that index beside the reader: built once, then
//! brought forward by the records written since, by `delivery.seq`. A delivery's
//! `behavioural_sources` are never rewritten (erasure replaces `material` alone), so what is kept
//! stays true. It holds no authority and none of the delivered words.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};

use mentis_record::{Flow, Param, ReadScope, Value};
use serde::Deserialize;

use crate::OpError;
use crate::pyjson::{Py, loads};
use crate::stored::python_says;
use crate::window::reads::{number, text};

/// The next records after a position, a page at a time, so each scope keeps what it read.
const SINCE: &str = "SELECT seq, id, execution, participant, runtime, conversation, mechanism, at, \
     behavioural_sources FROM delivery WHERE seq > ?1 ORDER BY seq LIMIT 500";

pub const STATEMENTS: &[&str] = &[SINCE];

const PERSONA_SCOPE: &str = "invocation:persona";
const NAMED_SCOPE: &str = "invocation:named";

/// One delivery record, as far as the reads name it.
#[derive(Debug)]
pub struct Delivery {
    pub seq: i64,
    pub id: Option<String>,
    pub execution: Option<String>,
    pub participant: Option<String>,
    pub runtime: Option<String>,
    pub conversation: Option<String>,
    pub mechanism: Option<String>,
    /// `at`, as Python hands it on.
    pub at: Py,
    /// How many sources it lists.
    pub sources: usize,
    /// The first Persona a source says the run was selected as.
    pub persona: Option<Py>,
    /// The items it records as the Persona (`true`) or named for the invocation (`false`).
    pub chosen: Vec<(Arc<str>, bool)>,
    /// One of those was named by what isn't an id.
    pub odd: bool,
}

/// One source of a delivery that names an item.
#[derive(Clone, Debug)]
pub struct Way {
    /// Its place among the record's sources.
    pub index: usize,
    /// `scope` and `source_kind`: text or `None`; anything else sets [`Way::odd`].
    pub scope: Py,
    pub source_kind: Py,
    pub odd: bool,
}

impl Way {
    /// `value or ""` of one of this source's words.
    pub fn word<'a>(&self, value: &'a Py) -> Result<&'a str, OpError> {
        if self.odd {
            return Err(python_says("a delivery source this can't read"));
        }
        Ok(value.as_str().unwrap_or_default())
    }
}

/// One delivery of one item: the record, the tier its first source naming the item gave it, and
/// every source that names it.
#[derive(Clone, Debug)]
pub struct Named {
    pub delivery: Arc<Delivery>,
    pub tier: Option<Arc<str>>,
    /// A tier that isn't text, which Python would show as it is.
    pub odd: bool,
    pub ways: Arc<Vec<Way>>,
}

#[derive(Default)]
struct Held {
    through: i64,
    all: Vec<Arc<Delivery>>,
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
    source_kind: Option<serde_json::Value>,
    #[serde(default)]
    tier: Option<serde_json::Value>,
    #[serde(default)]
    scope: Option<serde_json::Value>,
    #[serde(default)]
    supplied_as: Option<serde_json::Value>,
}

/// `_tier_of_source`.
fn tier_of(source: &Source) -> (Option<Arc<str>>, bool) {
    match &source.tier {
        Some(serde_json::Value::String(tier)) if !tier.is_empty() => {
            return (Some(tier.as_str().into()), false);
        }
        None
        | Some(serde_json::Value::Null | serde_json::Value::Bool(false))
        | Some(serde_json::Value::String(_)) => {}
        Some(_) => return (None, true),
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

/// Text or `None`, as `Py`; `false` for anything else.
fn words(value: &Option<serde_json::Value>) -> (Py, bool) {
    match value {
        None | Some(serde_json::Value::Null) => (Py::None, false),
        Some(serde_json::Value::String(text)) => (Py::str(text.as_str()), false),
        Some(_) => (Py::None, true),
    }
}

/// One record and what its sources say of each item.
fn kept(mut delivery: Delivery, sources: Vec<Source>) -> (Arc<Delivery>, Vec<(String, Named)>) {
    delivery.sources = sources.len();
    #[allow(clippy::type_complexity)]
    let mut named: Vec<(String, Option<Arc<str>>, bool, Vec<Way>)> = Vec::new();
    let mut at: HashMap<&str, usize> = HashMap::new();
    for (index, source) in sources.iter().enumerate() {
        let (scope, odd_scope) = words(&source.scope);
        let (source_kind, odd_kind) = words(&source.source_kind);
        let chosen = match scope.as_str() {
            Some(PERSONA_SCOPE) => Some(true),
            Some(NAMED_SCOPE) => Some(false),
            _ => None,
        };
        let id = match &source.source_id {
            Some(serde_json::Value::String(id)) if !id.is_empty() => Some(id.as_str()),
            None
            | Some(serde_json::Value::Null | serde_json::Value::Bool(false))
            | Some(serde_json::Value::String(_)) => None,
            Some(_) => {
                delivery.odd |= chosen.is_some();
                None
            }
        };
        let Some(id) = id else {
            continue;
        };
        if let Some(persona) = chosen {
            if persona && delivery.persona.is_none() {
                delivery.persona = Some(Py::str(id));
            }
            delivery.chosen.push((id.into(), persona));
        }
        let held = *at.entry(id).or_insert_with(|| {
            let (tier, odd) = tier_of(source);
            named.push((id.to_owned(), tier, odd, Vec::new()));
            named.len() - 1
        });
        named[held].3.push(Way {
            index,
            scope,
            source_kind,
            odd: odd_scope || odd_kind,
        });
    }
    let delivery = Arc::new(delivery);
    let named = named
        .into_iter()
        .map(|(id, tier, odd, ways)| {
            (
                id,
                Named {
                    delivery: delivery.clone(),
                    tier,
                    odd,
                    ways: Arc::new(ways),
                },
            )
        })
        .collect();
    (delivery, named)
}

impl Index {
    /// The index brought up to `read`'s position, and that position.
    fn current(&self, read: &mut dyn ReadScope) -> Result<(MutexGuard<'_, Held>, i64), OpError> {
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
                        id: text(row, 1)?,
                        execution: text(row, 2)?,
                        participant: text(row, 3)?,
                        runtime: text(row, 4)?,
                        conversation: text(row, 5)?,
                        mechanism: text(row, 6)?,
                        at: number(row, 7)?,
                        sources: 0,
                        persona: None,
                        chosen: Vec::new(),
                        odd: false,
                    },
                    text(row, 8)?,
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
                let sources: Vec<Source> =
                    match serde_json::from_str::<Option<Vec<Source>>>(&sources) {
                        Ok(sources) => sources.unwrap_or_default(),
                        // `{}` and `""` hold no source; anything else Python reads its own way.
                        Err(_) if loads(&sources).is_some_and(|value| !value.truthy()) => {
                            Vec::new()
                        }
                        Err(_) => return Err(python_says("delivery sources this can't read")),
                    };
                parsed.push(kept(delivery, sources));
            }
            for (delivery, named) in parsed {
                held.through = delivery.seq;
                held.all.push(delivery);
                for (id, one) in named {
                    held.by.entry(id).or_default().push(one);
                }
            }
        }
        Ok((held, now))
    }

    /// The deliveries naming each of `ids`, oldest record first, as of `read`.
    pub fn naming(
        &self,
        read: &mut dyn ReadScope,
        ids: &[String],
    ) -> Result<HashMap<String, Vec<Named>>, OpError> {
        let (held, now) = self.current(read)?;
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

    /// How many delivery records name each of `ids`, as of `read`.
    pub fn counts(
        &self,
        read: &mut dyn ReadScope,
        ids: &[String],
    ) -> Result<HashMap<String, usize>, OpError> {
        let (held, now) = self.current(read)?;
        Ok(ids
            .iter()
            .map(|id| {
                let count = held.by.get(id).map_or(0, |named| {
                    named.partition_point(|one| one.delivery.seq <= now)
                });
                (id.clone(), count)
            })
            .collect())
    }

    /// Every delivery record, oldest first, as of `read`.
    pub fn records(&self, read: &mut dyn ReadScope) -> Result<Vec<Arc<Delivery>>, OpError> {
        let (held, now) = self.current(read)?;
        Ok(held
            .all
            .iter()
            .take_while(|delivery| delivery.seq <= now)
            .cloned()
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
        assert_eq!(
            tier(r#"{"tier":"experience"}"#).as_deref(),
            Some("experience")
        );
        assert_eq!(
            tier(r#"{"tier":null,"scope":"question:x"}"#).as_deref(),
            Some("adopted")
        );
        assert_eq!(
            tier(r#"{"scope":"here","supplied_as":"governance"}"#).as_deref(),
            Some("governing")
        );
        assert_eq!(tier(r#"{"scope":"here"}"#), None);
        assert!(tier_of(&source(r#"{"tier":3}"#)).1);
    }
}
