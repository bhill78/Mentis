//! WHICH REQUESTS ARE WORK OF THEIR OWN (`work_overview._trunks`, `work.is_trunk`), kept.
//!
//! A trunk is a request recorded in a Conversation that is not asked of somebody under a piece of
//! work (a decision or an input) and was not handed down as somebody else's delegated child --
//! unless it has delegated work of its own, which makes it work in its own right. Listed in the
//! order the record wrote them.
//!
//! Kept from one read of the record's delegations (`handed`: who delegated which request), as
//! Python's whole read is, and brought up from the tail as `_trunks_after` is: only the
//! expectations a tail's acts can change are looked at again -- each one recorded, and both ends of
//! each delegation. Where an older request becomes a trunk, its place is its own write position,
//! which is read with it: nothing else is read again.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use mentis_record::{Flow, ReadScope};

use crate::OpError;
use crate::acts::{Act, text};

use super::tail::Tail;

/// The kinds asked of somebody under a piece of work (`ASKED_UNDER_WORK`).
pub const ASKED_UNDER_WORK: [&str; 2] = ["decision", "input"];

/// Every request recorded in a Conversation, in write order, by `idx_operational_act`.
const REQUESTS: &str = concat!(
    "SELECT seq, ",
    crate::act_columns!(),
    " FROM operational WHERE act = 'expectation-recorded' ORDER BY seq"
);
/// Every delegation, by `idx_operational_act`: who handed on which request.
const DELEGATIONS: &str = "SELECT caused_by, about FROM operational \
     WHERE act = 'work-delegated' ORDER BY seq";
/// Some acts by id, with their write positions.
const BY_ID: &str = concat!(
    "SELECT seq, ",
    crate::act_columns!(),
    " FROM operational WHERE id IN (SELECT value FROM json_each(?1)) ORDER BY seq"
);

/// What a tail's trunks are decided by (`Trunks::fetch`).
#[derive(Clone, Debug, Default)]
pub struct Fetched {
    /// The expectations a tail's acts can change, in the order they were named.
    pub touched: Vec<String>,
    acts: HashMap<String, (i64, Arc<Act>)>,
}

impl Fetched {
    pub fn touched(&self) -> &[String] {
        &self.touched
    }
}

/// The trunks, in write order, and who handed on what.
#[derive(Clone, Debug, Default)]
pub struct Trunks {
    order: BTreeMap<i64, String>,
    held: HashMap<String, (i64, Arc<Act>)>,
    handed: HashMap<String, HashSet<String>>,
}

/// `about[0]` as an id, where it is one.
fn first_about(act: &Act) -> Option<String> {
    act.about()
        .ok()
        .and_then(|about| about.items())
        .and_then(|items| items.into_iter().next())
        .and_then(|first| first.string().ok().flatten())
}

impl Trunks {
    pub fn len(&self) -> usize {
        self.held.len()
    }

    pub fn is_empty(&self) -> bool {
        self.held.is_empty()
    }

    pub fn contains(&self, id: &str) -> bool {
        self.held.contains_key(id)
    }

    pub fn get(&self, id: &str) -> Option<&Arc<Act>> {
        self.held.get(id).map(|(_, act)| act)
    }

    /// Every trunk, in write order.
    pub fn in_order(&self) -> impl Iterator<Item = &Arc<Act>> {
        self.order
            .values()
            .filter_map(|id| self.held.get(id).map(|(_, act)| act))
    }

    /// The ids, in write order.
    pub fn ids(&self) -> Vec<String> {
        self.order.values().cloned().collect()
    }

    fn hand(&mut self, act: &Act) {
        if let (Some(by), Some(child)) = (act.caused_by.as_deref(), first_about(act))
            && !by.is_empty()
        {
            self.handed.entry(by.to_owned()).or_default().insert(child);
        }
    }

    /// `_trunks`'s `trunk(a)`, from what was handed: `None` where Python lists it whatever it is
    /// (its detail can't be read, and so whether it is one can't be).
    fn is_trunk(&self, act: &Act) -> bool {
        if !act.is("expectation-recorded") || act.conversation.as_deref().unwrap_or("").is_empty() {
            return false;
        }
        let Ok(detail) = act.detail_object() else {
            return true;
        };
        if ASKED_UNDER_WORK
            .iter()
            .any(|kind| detail.says("expects", kind).unwrap_or(false))
        {
            return false;
        }
        let parent = act.caused_by.as_deref().unwrap_or("");
        if !parent.is_empty()
            && self
                .handed
                .get(parent)
                .is_some_and(|children| children.contains(&act.id))
        {
            return self.handed.get(&act.id).is_some_and(|c| !c.is_empty());
        }
        true
    }

    fn place(&mut self, seq: i64, act: Arc<Act>) {
        if self.is_trunk(&act) {
            self.order.insert(seq, act.id.clone());
            self.held.insert(act.id.clone(), (seq, act));
        } else if let Some((seq, _)) = self.held.remove(&act.id) {
            self.order.remove(&seq);
        }
    }

    /// Every trunk at `scope`'s position.
    pub fn build(scope: &mut dyn ReadScope) -> Result<Trunks, OpError> {
        let mut out = Trunks::default();
        let mut delegations: Vec<(Option<String>, Option<String>)> = Vec::new();
        scope.query(DELEGATIONS, &[], &mut |row| {
            delegations.push((text(row, 0)?, text(row, 1)?));
            Ok(Flow::Continue)
        })?;
        for (by, about) in delegations {
            let child = about
                .as_deref()
                .and_then(crate::stored::Stored::parse)
                .and_then(|about| about.items())
                .and_then(|items| items.into_iter().next())
                .and_then(|first| first.string().ok().flatten());
            if let (Some(by), Some(child)) = (by.filter(|b| !b.is_empty()), child) {
                out.handed.entry(by).or_default().insert(child);
            }
        }
        let mut requests = Vec::new();
        scope.query(REQUESTS, &[], &mut |row| {
            let seq = row.value(0)?.integer().unwrap_or_default();
            requests.push((seq, Act::read(row, 1)?));
            Ok(Flow::Continue)
        })?;
        for (seq, act) in requests {
            out.place(seq, Arc::new(act));
        }
        Ok(out)
    }

    /// What `_trunks_after` reads for `tail`: every expectation its acts can change -- each one
    /// recorded, and both ends of each delegation -- with its write position. Read outside the
    /// model's lock; [`Trunks::after`] places them.
    pub fn fetch(scope: &mut dyn ReadScope, tail: &Tail) -> Result<Fetched, OpError> {
        let mut touched: Vec<String> = Vec::new();
        let mut acts: HashMap<String, (i64, Arc<Act>)> = HashMap::new();
        for (seq, act) in &tail.acts {
            if act.is("expectation-recorded") {
                touched.push(act.id.clone());
                acts.insert(act.id.clone(), (*seq, Arc::new(act.clone())));
            } else if act.is("work-delegated")
                && let (Some(by), Some(child)) = (act.caused_by.clone(), first_about(act))
                && !by.is_empty()
            {
                touched.push(child);
                touched.push(by);
            }
        }
        let mut seen = HashSet::new();
        touched.retain(|id| seen.insert(id.clone()));
        let unread: Vec<&str> = touched
            .iter()
            .filter(|id| !acts.contains_key(*id))
            .map(String::as_str)
            .collect();
        if !unread.is_empty() {
            let list = mentis_rules::id_list(unread.iter().copied());
            scope.query(BY_ID, &[mentis_record::Param::Text(&list)], &mut |row| {
                let seq = row.value(0)?.integer().unwrap_or_default();
                let act = Act::read(row, 1)?;
                acts.insert(act.id.clone(), (seq, Arc::new(act)));
                Ok(Flow::Continue)
            })?;
        }
        Ok(Fetched { touched, acts })
    }

    /// `_trunks_after`: the trunks once `tail` is written, from what [`Trunks::fetch`] read of it.
    pub fn after(&mut self, tail: &Tail, fetched: Fetched) {
        for (_, act) in &tail.acts {
            if act.is("work-delegated") {
                self.hand(act);
            }
        }
        for id in &fetched.touched {
            match fetched.acts.get(id) {
                Some((seq, act)) => self.place(*seq, act.clone()),
                None => {
                    if let Some((seq, _)) = self.held.remove(id) {
                        self.order.remove(&seq);
                    }
                }
            }
        }
    }

    /// The same trunks, in the same order, as `other`.
    pub fn same_as(&self, other: &Trunks) -> bool {
        self.ids() == other.ids()
    }
}
