//! OBLIGATIONS, KEPT (`current_work.CurrentWork`'s `states`/`sdeps`): `expectation_state` of every
//! expectation in the record, in write order, with an index of what each read, placed and updated
//! from the record's tail. What is owed is the ones nobody has answered (`_Model.owed`).
//!
//! **What a state reads, and so what reaches it.** `expectation_state` reads the expectation's own
//! acts (`_own_acts`: its runs, assignments, answers, withdrawals, its being met, a form's
//! attachments), the reply links to its Turn, its form's post, and an input's response set. So a
//! state is evaluated again when a written act or entry names one of these: its id, its Turn, its
//! form, its response set, the Turn it is shown on, an act under it, or a reply that answered it.
//! An act written under an expectation names its parent (`caused_by`), which is either the
//! expectation or one of its own acts; a reply link names the Turn; a response set's membership
//! link names the set. Nothing else is read, so nothing else is placed against it.
//!
//! **Narrower than Python's whole-model rebuilds, and the same answer.** Python's model rebuilds on
//! every write of a kind its *work items* read (`REBUILDS`: people, Personas, forms and their
//! answers ...). None of those is read by a state except through the links above, which are placed;
//! so here only a gap past [`super::tail::CAP`] and a permanent deletion rebuild the obligations.
//! Equivalence with a full build after every transition is what `tests/current_work.rs` checks.
//!
//! **A state Python words and this does not** (an expectation with no Turn whose carrier may have
//! replied anywhere; an act whose stored JSON does not decode) is held as [`Held::Python`]: an
//! answer that would need it says so and the route forwards.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use mentis_record::{Flow, Position, ReadScope, RecordError};

use crate::OpError;
use crate::acts::{Act, text};
use crate::expectation_states::{ExpectationState, states_and_under};
use crate::forms;

use super::tail::Tail;

/// How many expectations one batch evaluates.
pub const BATCH: usize = 256;

/// Every expectation, in write order (`_expectation_acts(None)`), by `idx_operational_act`.
const EXPECTATIONS: &str = "SELECT seq, id, at, conversation, turn FROM operational \
     WHERE act = 'expectation-recorded' ORDER BY seq";

/// One expectation's state as the record stands, or why it is Python's to word.
#[derive(Clone, Debug)]
#[allow(clippy::large_enum_variant)]
pub enum Held {
    State(ExpectationState),
    Python(String),
}

/// One expectation, kept.
#[derive(Clone, Debug)]
pub struct Obligation {
    pub id: String,
    /// Its `expectation-recorded` act's `operational.seq`: write order.
    pub seq: i64,
    /// Its act's `at` (`owed_by`'s `at`).
    pub at: f64,
    pub conversation: Option<String>,
    /// Its own Turn.
    pub turn: Option<String>,
    pub held: Held,
    /// Every id whose write reaches this state.
    under: HashSet<String>,
}

impl Obligation {
    /// What evaluating it again is asked with.
    pub fn asked(&self) -> Asked {
        Asked {
            id: self.id.clone(),
            seq: self.seq,
            at: self.at,
            conversation: self.conversation.clone(),
            turn: self.turn.clone(),
        }
    }

    pub fn state(&self) -> Option<&ExpectationState> {
        match &self.held {
            Held::State(state) => Some(state),
            Held::Python(_) => None,
        }
    }
}

/// An expectation to evaluate: its id, seq, `at` and Conversation.
#[derive(Clone, Debug)]
pub struct Asked {
    pub id: String,
    pub seq: i64,
    pub at: f64,
    pub conversation: Option<String>,
    /// Its own Turn (`act.get("turn")`).
    pub turn: Option<String>,
}

impl Asked {
    pub fn of(seq: i64, act: &Act) -> Asked {
        Asked {
            id: act.id.clone(),
            seq,
            at: act.at,
            conversation: act.conversation.clone(),
            turn: act.turn.clone(),
        }
    }
}

/// Every expectation's state, in write order, and what reaches each.
#[derive(Clone, Debug, Default)]
pub struct Obligations {
    order: BTreeMap<i64, String>,
    held: HashMap<String, Arc<Obligation>>,
    reach: HashMap<String, HashSet<String>>,
}

/// What a tail reaches of the kept obligations.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Reached {
    /// Why they must be read whole again, if they must.
    pub rebuild: Option<String>,
    /// Kept expectations to evaluate again.
    pub again: HashSet<String>,
    /// Expectations recorded in the tail, in write order.
    pub new: Vec<(i64, String)>,
}

impl Obligations {
    pub fn len(&self) -> usize {
        self.held.len()
    }

    pub fn is_empty(&self) -> bool {
        self.held.is_empty()
    }

    pub fn get(&self, id: &str) -> Option<&Arc<Obligation>> {
        self.held.get(id)
    }

    /// Every kept expectation, in write order.
    pub fn in_order(&self) -> impl Iterator<Item = &Arc<Obligation>> {
        self.order.values().filter_map(|id| self.held.get(id))
    }

    /// `_Model.owed`: the expectations nobody has answered, in write order, carried by
    /// `participant` and recorded in `conversation`, where given. `Err` names one whose state is
    /// Python's to word and that could be among them.
    pub fn owed(
        &self,
        participant: Option<&str>,
        conversation: Option<&str>,
    ) -> Result<Vec<Arc<Obligation>>, String> {
        let mut out = Vec::new();
        for kept in self.in_order() {
            if conversation.is_some() && kept.conversation.as_deref() != conversation {
                continue;
            }
            match &kept.held {
                Held::Python(why) => return Err(format!("{}: {why}", kept.id)),
                Held::State(state) => {
                    if !state.response_present
                        && (participant.is_none() || state.expected_of.as_deref() == participant)
                    {
                        out.push(kept.clone());
                    }
                }
            }
        }
        Ok(out)
    }

    /// What `tail` reaches: every kept state that read something a written act or entry names, and
    /// every expectation it records. A permanent deletion erased rows in place, which nothing
    /// appended says the reach of: everything is read again.
    pub fn reached(&self, tail: &Tail) -> Result<Reached, OpError> {
        let mut out = Reached::default();
        let mut place = |reference: Option<&str>| {
            if let Some(reached) = reference.and_then(|r| self.reach.get(r)) {
                out.again.extend(reached.iter().cloned());
            }
        };
        for entry in &tail.entries {
            place(Some(entry.id.as_str()));
            place(entry.from.as_deref());
            place(entry.to.as_deref());
        }
        for (seq, act) in &tail.acts {
            if act.is("conversation-deleted") {
                out.rebuild = Some("conversation-deleted".into());
                return Ok(out);
            }
            place(act.caused_by.as_deref());
            place(Some(act.id.as_str()));
            place(act.turn.as_deref());
            place(act.execution.as_deref());
            if let Some(about) = act.about().ok().and_then(|about| about.items()) {
                for item in about {
                    place(item.string().ok().flatten().as_deref());
                }
            }
            if act.is("expectation-recorded") {
                out.new.push((*seq, act.id.clone()));
            }
        }
        Ok(out)
    }

    /// Put these, freshly evaluated, in place of what was held of them.
    pub fn apply(&mut self, fresh: Vec<Obligation>) {
        for kept in fresh {
            let id = kept.id.clone();
            if let Some(old) = self.held.get(&id) {
                for reference in old.under.difference(&kept.under) {
                    if let Some(held) = self.reach.get_mut(reference) {
                        held.remove(&id);
                        if held.is_empty() {
                            self.reach.remove(reference);
                        }
                    }
                }
            }
            for reference in &kept.under {
                self.reach
                    .entry(reference.clone())
                    .or_default()
                    .insert(id.clone());
            }
            self.order.insert(kept.seq, id.clone());
            self.held.insert(id, Arc::new(kept));
        }
    }

    /// The same expectations and states as `other`, said as the ids that differ
    /// (`CurrentWork.reconcile`'s `owed:<expectation>`).
    pub fn differences(&self, other: &Obligations) -> Vec<String> {
        let mut ids: Vec<&String> = self.held.keys().chain(other.held.keys()).collect();
        ids.sort();
        ids.dedup();
        let mut out = Vec::new();
        for id in ids {
            let same = match (self.held.get(id), other.held.get(id)) {
                (Some(a), Some(b)) => {
                    a.seq == b.seq
                        && a.under == b.under
                        && format!("{:?}", a.held) == format!("{:?}", b.held)
                }
                _ => false,
            };
            if !same {
                out.push(format!("owed:{id}"));
            }
        }
        if self.order.values().collect::<Vec<_>>() != other.order.values().collect::<Vec<_>>()
            && out.is_empty()
        {
            out.push("owed:<order>".into());
        }
        out
    }
}

/// Every expectation in the record, in write order, at `scope`'s position.
pub fn every_expectation(scope: &mut dyn ReadScope) -> Result<Vec<Asked>, OpError> {
    let mut out = Vec::new();
    scope.query(EXPECTATIONS, &[], &mut |row| {
        out.push(Asked {
            seq: row.value(0)?.integer().unwrap_or_default(),
            id: text(row, 1)?.unwrap_or_default(),
            at: crate::acts::real(row, 2)?,
            conversation: text(row, 3)?,
            turn: text(row, 4)?,
        });
        Ok(Flow::Continue)
    })?;
    Ok(out)
}

/// `_obligation` of each of these (all `expectation-recorded`), at `scope`'s position: its state
/// and what it read. One batch; an expectation the batch cannot word is evaluated alone, so one
/// that is Python's never takes the others with it.
pub fn evaluate(scope: &mut dyn ReadScope, asked: &[Asked]) -> Result<Vec<Obligation>, OpError> {
    if asked.is_empty() {
        return Ok(Vec::new());
    }
    let ids: Vec<String> = asked.iter().map(|a| a.id.clone()).collect();
    match states_and_under(scope, &ids) {
        Ok((states, under)) => Ok(kept(asked, states, &under)),
        Err(OpError::NotOwned { why }) if asked.len() == 1 => Ok(vec![Obligation {
            id: asked[0].id.clone(),
            seq: asked[0].seq,
            at: asked[0].at,
            conversation: asked[0].conversation.clone(),
            turn: asked[0].turn.clone(),
            held: Held::Python(why),
            under: HashSet::from([asked[0].id.clone()]),
        }]),
        Err(OpError::NotOwned { .. }) => {
            let mut out = Vec::with_capacity(asked.len());
            for one in asked {
                out.extend(evaluate(scope, std::slice::from_ref(one))?);
            }
            Ok(out)
        }
        Err(other) => Err(other),
    }
}

/// A batch evaluated in a scope of its own, halved where the scope runs out before it answers:
/// a loaded machine slows a reading, and one slow batch must not end the whole pass. One
/// expectation alone that cannot be read in a scope is the read's failure.
pub fn evaluate_apart(
    more: &mut dyn FnMut() -> Result<Box<dyn ReadScope>, OpError>,
    asked: &[Asked],
) -> Result<Vec<Obligation>, OpError> {
    if asked.is_empty() {
        return Ok(Vec::new());
    }
    let got = {
        let mut scope = more()?;
        evaluate(scope.as_mut(), asked)
    };
    match got {
        Err(OpError::Record(RecordError::ScopeExpired)) if asked.len() > 1 => {
            let (some, rest) = asked.split_at(asked.len() / 2);
            let mut out = evaluate_apart(more, some)?;
            out.extend(evaluate_apart(more, rest)?);
            Ok(out)
        }
        other => other,
    }
}

fn kept(asked: &[Asked], states: Vec<ExpectationState>, under: &[Act]) -> Vec<Obligation> {
    let mut children: HashMap<&str, Vec<&Act>> = HashMap::new();
    for act in under {
        if let Some(cause) = act.caused_by.as_deref() {
            children.entry(cause).or_default().push(act);
        }
    }
    let by_id: HashMap<&str, &Asked> = asked.iter().map(|a| (a.id.as_str(), a)).collect();
    let mut out = Vec::with_capacity(states.len());
    for state in states {
        let Some(one) = by_id.get(state.expectation.as_str()) else {
            continue;
        };
        let mut reads: HashSet<String> = HashSet::from([one.id.clone()]);
        for act in forms::own_acts(&one.id, &children) {
            reads.insert(act.id.clone());
        }
        // its own Turn, the Turn it is shown on, its form, its response set and the replies that
        // answered it (`_obligation`, and the set `_input_given` reads members of)
        if let Some(turn) = &one.turn {
            reads.insert(turn.clone());
        }
        if let Some(turn) = &state.turn {
            reads.insert(turn.clone());
        }
        if let Some(form) = state.form.as_ref().and_then(|f| f.string().ok().flatten()) {
            reads.insert(form);
        }
        if let Some(input) = &state.input
            && let Ok(Some(set)) = input.set.string()
        {
            reads.insert(set);
        }
        for reply in &state.replies_from_expected {
            if let Ok(Some(reply)) = reply.string() {
                reads.insert(reply);
            }
        }
        out.push(Obligation {
            id: one.id.clone(),
            seq: one.seq,
            at: one.at,
            conversation: one.conversation.clone(),
            turn: one.turn.clone(),
            held: Held::State(state),
            under: reads,
        });
    }
    out
}

/// The record's position a build or update read at: a [`Position`] with its expectations.
pub fn build(
    first: &mut dyn ReadScope,
    more: &mut dyn FnMut() -> Result<Box<dyn ReadScope>, OpError>,
) -> Result<(Position, Obligations), OpError> {
    let at = first.position();
    let every = every_expectation(first)?;
    let mut held = Obligations::default();
    // none in `first`, whose time the whole listing took: what a later scope reads beyond
    // `at` the next update reads again from there
    for chunk in every.chunks(BATCH) {
        held.apply(evaluate_apart(more, chunk)?);
    }
    Ok((at, held))
}
