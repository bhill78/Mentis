//! WHICH WORK CARRIES WHICH, BY DETAIL (`result_destinations._relationships`): the pick-ups
//! (`expectation-assigned` with `picked_up_under`) and the carried completions (`expectation-met`
//! with `carried_under`). Python reads every such act once per projection; the record has no index
//! on those detail fields, so they are kept here, read once from `idx_operational_act` at a build
//! and brought up from the tail as they are written.

use std::collections::HashMap;

use mentis_record::{Flow, ReadScope};

use crate::OpError;
use crate::acts::Act;
use crate::stored::python_says;

use super::tail::Tail;

/// Every assignment, completion and discovery, in write order, by `idx_operational_act`.
const ASSIGNED_OR_MET: &str = concat!(
    "SELECT seq, ",
    crate::act_columns!(),
    " FROM operational WHERE act IN ",
    "('expectation-assigned', 'expectation-met', 'work-discovered') ORDER BY seq"
);

/// One edge: the act that makes it, and the request on its far side (its `caused_by`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Edge {
    pub act: String,
    pub request: Option<String>,
}

/// The pick-ups and carried completions.
#[derive(Clone, Debug, Default)]
pub struct Relations {
    /// `picked`: each request's newest pick-up, `(under, the pick-up)`.
    picked: HashMap<Option<String>, (String, Edge)>,
    /// When each request was first picked up (a `dict` keeps its first place).
    first: HashMap<Option<String>, u64>,
    next: u64,
    /// The requests picked up under each work, by their newest pick-up.
    by_parent: HashMap<String, Vec<Option<String>>>,
    /// `carried`: completions by the work they were carried under, in write order.
    carried: HashMap<String, Vec<Edge>>,
    /// `found` (`_found_ids`): every expectation kept as discovered work.
    found: std::collections::HashSet<String>,
}

/// A detail field that names work: `Some` when truthy text, `None` when absent or falsy.
fn named(act: &Act, key: &str) -> Result<Option<String>, OpError> {
    let Some(v) = act.detail_object()?.get(key).cloned() else {
        return Ok(None);
    };
    match v.string()? {
        Some(s) if !s.is_empty() => Ok(Some(s)),
        Some(_) => Ok(None),
        None if v.truthy() == Some(false) => Ok(None),
        None => Err(python_says("a work reference that isn't text")),
    }
}

impl Relations {
    pub fn build(scope: &mut dyn ReadScope) -> Result<Relations, OpError> {
        let mut acts = Vec::new();
        scope.query(ASSIGNED_OR_MET, &[], &mut |row| {
            acts.push(Act::read(row, 1)?);
            Ok(Flow::Continue)
        })?;
        let mut out = Relations::default();
        for a in &acts {
            out.apply(a)?;
        }
        Ok(out)
    }

    /// One act, in write order.
    pub fn apply(&mut self, a: &Act) -> Result<(), OpError> {
        if a.is("expectation-assigned") {
            if let Some(under) = named(a, "picked_up_under")? {
                let key = a.caused_by.clone();
                if !self.first.contains_key(&key) {
                    self.first.insert(key.clone(), self.next);
                    self.next += 1;
                }
                let edge = Edge {
                    act: a.id.clone(),
                    request: a.caused_by.clone(),
                };
                if let Some((old, _)) = self.picked.get(&key)
                    && let Some(held) = self.by_parent.get_mut(old)
                {
                    held.retain(|k| *k != key);
                }
                let held = self.by_parent.entry(under.clone()).or_default();
                if !held.contains(&key) {
                    held.push(key.clone());
                }
                self.picked.insert(key, (under, edge));
            }
        } else if a.is("work-discovered") {
            for x in a.about_items()? {
                if let Some(id) = x.string()? {
                    self.found.insert(id);
                }
            }
        } else if a.is("expectation-met")
            && let Some(parent) = named(a, "carried_under")?
        {
            let held = self.carried.entry(parent).or_default();
            // an act read again (a build reads beyond its cursor) is held once
            if !held.iter().any(|edge| edge.act == a.id) {
                held.push(Edge {
                    act: a.id.clone(),
                    request: a.caused_by.clone(),
                });
            }
        }
        Ok(())
    }

    /// What a tail wrote, in write order.
    pub fn after(&mut self, tail: &Tail) -> Result<(), OpError> {
        let mut acts: Vec<&(i64, Act)> = tail
            .acts
            .iter()
            .filter(|(_, a)| {
                a.is("expectation-assigned") || a.is("expectation-met") || a.is("work-discovered")
            })
            .collect();
        acts.sort_by_key(|(seq, _)| *seq);
        for (_, a) in acts {
            self.apply(a)?;
        }
        Ok(())
    }

    /// `picked.get(request)`: where it was newest picked up, and by which act.
    pub fn picked_under(&self, request: &str) -> Option<&(String, Edge)> {
        self.picked.get(&Some(request.to_owned()))
    }

    /// `_pickups_by_parent(...)[parent]`: the newest pick-ups under `parent`, in the order their
    /// requests were first picked up.
    pub fn pickups_under(&self, parent: &str) -> Vec<&Edge> {
        let mut got: Vec<(&u64, &Edge)> = self
            .by_parent
            .get(parent)
            .map(Vec::as_slice)
            .unwrap_or_default()
            .iter()
            .map(|k| (&self.first[k], &self.picked[k].1))
            .collect();
        got.sort_by_key(|(n, _)| **n);
        got.into_iter().map(|(_, e)| e).collect()
    }

    /// `x in found`: kept as discovered work.
    pub fn found(&self, id: &str) -> bool {
        self.found.contains(id)
    }

    /// `carried[parent]`, in write order.
    pub fn carried_under(&self, parent: &str) -> &[Edge] {
        self.carried.get(parent).map(Vec::as_slice).unwrap_or_default()
    }
}
