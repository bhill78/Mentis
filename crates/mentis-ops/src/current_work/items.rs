//! THE WORK ITEMS, KEPT (`current_work._Model.items`): each trunk's item exactly as
//! `work_overview.project` words it, with an index of what each read, placed and updated from the
//! record's tail as the obligations are.
//!
//! The projection itself is the server's ([`Projector`]: it reads beside the writer through the
//! same readers `claim_resumption` uses). What each item read ([`Projected::under`]) is Python's
//! `_project` set: the trunk's own act and Turn, and for every request in its tree and in every
//! chain of work it waits on, that request, its Turn, its form and response set, and every act
//! under it with its Turn and execution; the names it quotes (`name:<id>`). A write that names any
//! of these projects the item again; nothing else does.
//!
//! **Time.** An item whose stage may move with no write (a resumption still inside its grace,
//! `stage.RESUME_GRACE_S`) carries when that ends ([`Projected::due`]); the next pass after it
//! projects the item again, once.
//!
//! **Git.** A merge or a deploy writes nothing to the record. Each item holds what its stage asked
//! git and what git said ([`Projected::git`]); every [`GIT_S`] (`current_work.GIT_S`) those
//! questions are asked again, each once a pass, and an item is projected again only where an
//! answer differs ([`Projector::git_moved`]). Python projects every such item again; with the
//! record and the answers the same, a projection is the same.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use mentis_record::ReadScope;
use mentis_record::pyjson::Py;

use crate::OpError;
use crate::acts::Act;

/// One trunk projected.
#[derive(Clone, Debug)]
pub struct Projected {
    pub id: String,
    /// The WorkItem, with `_seen` and `_awaits`; `Err` names why Python words it.
    pub item: Result<Py, String>,
    /// Every id whose write reaches this item. Empty once kept: [`Items`] holds them.
    pub under: HashSet<String>,
    /// Until when its stage may move with no write, if that is still ahead.
    pub due: Option<f64>,
    /// A run in its tree that no end names (`_project`'s `rt`): what this process observes of runs
    /// can move it with no write.
    pub moves: bool,
    /// What its stage asked git (`ctx.git_used`), each question once, with git's answer.
    pub git: Vec<GitAsked>,
    /// The trunk and every act under it (`[act, *ctx.descendants(act)]`, the model's `below`), as
    /// much of each as a scoped read asks (`_in_scope`, `_left_out_unseen`).
    pub scope: Vec<Below>,
}

/// A question an item's stage asks git of a repository.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum GitQuestion {
    /// Where `rev` points.
    Tip { repo: String, rev: String },
    /// Whether `commit` is in `tip`'s history.
    Contains {
        repo: String,
        tip: String,
        commit: String,
    },
}

/// A question and what git said then. An empty `said` is no answer of git's: the item is
/// projected again at the next pass.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitAsked {
    pub question: GitQuestion,
    pub said: Box<str>,
}

/// One act of a trunk's tree, as the `active_since` ledger reads it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Below {
    pub id: String,
    pub act: String,
    /// `a.get("at") or 0`.
    pub at: f64,
    pub caused_by: Option<String>,
    /// `a["about"][0]` when `about` is a non-empty list of ids.
    pub about0: Option<String>,
    /// A request's `detail.returns_to` is set.
    pub returns_to: bool,
    /// A claim's `detail.no_continuation` is set.
    pub no_continuation: bool,
}

/// How often what items asked git is asked again (s): a round begins at most this often.
pub const GIT_S: f64 = 60.0;

/// The most one pass of the keeper spends asking git again (ops-delegated D3). A round that needs
/// more goes on in the passes after, where it stopped: git's answers never hold the record's
/// writes back from the model for longer than this. TEST, 2026-12-08: update passes that projected
/// nothing took 52-72 s, one after another, while agents ran, and the board read a model 7-48
/// changes behind.
pub const GIT_PASS_MOST: std::time::Duration = std::time::Duration::from_millis(250);

/// What projects the items: the server's, over its own readers.
pub trait Projector: Send + Sync {
    /// Each of `trunks` projected at `scope`'s position, at `now`, with the pick-ups and carried
    /// completions as kept to that position.
    fn project(
        &self,
        scope: &mut dyn ReadScope,
        trunks: &[Arc<Act>],
        now: f64,
        relations: &Arc<super::relations::Relations>,
    ) -> Result<Vec<Projected>, OpError>;

    /// The Turns a reply link to `turn` changes the reply counts of: `turn` and every Turn above
    /// it in its thread (`_thread_above`).
    fn thread_above(&self, scope: &mut dyn ReadScope, turn: &str) -> Result<Vec<String>, OpError>;

    /// One trunk projected in full, for its owner's drawer (`work_overview.project(..., full=True)`):
    /// not kept, projected for this request. `Err` says why Python words it.
    fn detail(
        &self,
        _scope: &mut dyn ReadScope,
        _trunk: &Arc<crate::acts::Act>,
        _now: f64,
        _relations: &Arc<super::relations::Relations>,
    ) -> Result<Py, String> {
        Err("this projector does not word a drawer".into())
    }

    /// Of these items, which asked git a question it now answers otherwise: those are projected
    /// again. A projector that cannot ask again names them all.
    fn git_moved(&self, asked: &[Arc<Projected>]) -> Vec<String> {
        asked.iter().map(|p| p.id.clone()).collect()
    }

    /// [`Projector::git_moved`] for as many of `asked`, in order, as are asked within `most` (at
    /// least one): which moved, and how many were asked. The rest are asked in a later pass.
    fn git_moved_within(
        &self,
        asked: &[Arc<Projected>],
        _most: std::time::Duration,
    ) -> (Vec<String>, usize) {
        (self.git_moved(asked), asked.len())
    }

    /// The first entry of `id`'s supersession line: what a name is kept under (`_root_of`).
    fn root_of(&self, scope: &mut dyn ReadScope, id: &str) -> Result<String, OpError>;

    /// What else an act written after the cursor is placed by, beyond its ids: the projector's
    /// own tags, such as `verdict-for:<work>` for a review verdict (`work_items::kept`).
    fn act_refs(&self, _scope: &mut dyn ReadScope, _act: &Act) -> Result<Vec<String>, OpError> {
        Ok(Vec::new())
    }

    /// A pass of projecting ended: what items read in common is let go.
    fn pass_ended(&self) {}

    /// What this process observes of runs, as far as a projection reads it (`current_work.
    /// signature`), and the requests its held executions name; `None` with no live feed. When it
    /// moves, the items with a run no end names are projected again, and the work a held
    /// execution that came or went names.
    fn observation(&self) -> Option<(String, HashSet<String>)> {
        None
    }

    /// `(runtime or {}).get("why_not")` of the observation the items are projected with.
    fn runtime_why_not(&self) -> Option<String> {
        None
    }
}

/// The kept items, and what reaches each. A large Brain's items depend on millions of (item, id)
/// pairs, most ids shared by many items: each id's words are held once, and the pairs as numbers.
#[derive(Clone, Debug, Default)]
pub struct Items {
    held: HashMap<String, Kept>,
    ids: Ids,
    /// Each item's number: its place here.
    slots: Vec<Option<Arc<str>>>,
    free: Vec<u32>,
}

/// One item as kept: what it was projected as, its number and its dependencies' numbers.
#[derive(Clone, Debug)]
struct Kept {
    item: Arc<Projected>,
    slot: u32,
    under: Box<[u32]>,
}

/// The ids items depend on, numbered, each with the items it reaches (their numbers, ascending).
/// An id no item depends on is let go, and its number used again.
#[derive(Clone, Debug, Default)]
struct Ids {
    numbers: HashMap<Arc<str>, u32>,
    reach: Vec<(Arc<str>, Vec<u32>)>,
    free: Vec<u32>,
}

impl Ids {
    /// `item` depends on `id`: the id's number.
    fn add(&mut self, id: &str, item: u32) -> u32 {
        let number = match self.numbers.get(id) {
            Some(number) => *number,
            None => {
                let name: Arc<str> = id.into();
                let number = match self.free.pop() {
                    Some(number) => {
                        self.reach[number as usize].0 = name.clone();
                        number
                    }
                    None => {
                        self.reach.push((name.clone(), Vec::new()));
                        (self.reach.len() - 1) as u32
                    }
                };
                self.numbers.insert(name, number);
                number
            }
        };
        let items = &mut self.reach[number as usize].1;
        if let Err(at) = items.binary_search(&item) {
            items.insert(at, item);
        }
        number
    }

    /// `item` no longer depends on the id numbered `number`.
    fn remove(&mut self, number: u32, item: u32) {
        let (name, items) = &mut self.reach[number as usize];
        if let Ok(at) = items.binary_search(&item) {
            items.remove(at);
        }
        if items.is_empty() {
            *items = Vec::new();
            self.numbers.remove(name);
            *name = "".into();
            self.free.push(number);
        }
    }
}

impl Items {
    pub fn len(&self) -> usize {
        self.held.len()
    }

    pub fn is_empty(&self) -> bool {
        self.held.is_empty()
    }

    pub fn get(&self, id: &str) -> Option<&Arc<Projected>> {
        self.held.get(id).map(|k| &k.item)
    }

    /// Every item held (a measurement).
    pub fn iter(&self) -> impl Iterator<Item = (&String, &Arc<Projected>)> {
        self.held.iter().map(|(id, k)| (id, &k.item))
    }

    /// How many (item, id) dependencies are held, and over how many ids (a measurement).
    pub fn dependencies(&self) -> (usize, usize) {
        (
            self.held.values().map(|k| k.under.len()).sum(),
            self.ids.numbers.len(),
        )
    }

    /// The items `refs` reach.
    pub fn reached<'a>(&self, refs: impl Iterator<Item = &'a str>) -> HashSet<String> {
        let mut out = HashSet::new();
        for r in refs {
            let Some(number) = self.ids.numbers.get(r) else {
                continue;
            };
            for slot in &self.ids.reach[*number as usize].1 {
                if let Some(id) = &self.slots[*slot as usize] {
                    out.insert(id.to_string());
                }
            }
        }
        out
    }

    /// The items a run no end names can move (`rt`).
    pub fn moving(&self) -> Vec<String> {
        self.held
            .values()
            .filter(|k| k.item.moves)
            .map(|k| k.item.id.clone())
            .collect()
    }

    /// The items whose stage asked git.
    pub fn git(&self) -> Vec<Arc<Projected>> {
        self.held
            .values()
            .filter(|k| !k.item.git.is_empty())
            .map(|k| k.item.clone())
            .collect()
    }

    /// The items whose time window has passed by `now`.
    pub fn due(&self, now: f64) -> Vec<String> {
        self.held
            .values()
            .filter(|k| k.item.due.is_some_and(|until| now >= until))
            .map(|k| k.item.id.clone())
            .collect()
    }

    /// Put these in place of what was held of them.
    pub fn apply(&mut self, fresh: Vec<Projected>) {
        for mut p in fresh {
            self.forget(&p.id);
            let name: Arc<str> = p.id.as_str().into();
            let slot = match self.free.pop() {
                Some(slot) => {
                    self.slots[slot as usize] = Some(name);
                    slot
                }
                None => {
                    self.slots.push(Some(name));
                    (self.slots.len() - 1) as u32
                }
            };
            let under = std::mem::take(&mut p.under);
            let under = under.iter().map(|r| self.ids.add(r, slot)).collect();
            self.held.insert(
                p.id.clone(),
                Kept {
                    item: Arc::new(p),
                    slot,
                    under,
                },
            );
        }
    }

    /// No longer a trunk.
    pub fn forget(&mut self, id: &str) {
        if let Some(old) = self.held.remove(id) {
            for number in &old.under {
                self.ids.remove(*number, old.slot);
            }
            self.slots[old.slot as usize] = None;
            self.free.push(old.slot);
        }
    }

    /// The ids that differ from `other`'s, item by item (`reconcile`).
    pub fn differences(&self, other: &Items) -> Vec<String> {
        let mut ids: Vec<&String> = self.held.keys().chain(other.held.keys()).collect();
        ids.sort();
        ids.dedup();
        let words = |p: &Arc<Projected>| match &p.item {
            Ok(py) => py.dumps(),
            Err(why) => format!("python: {why}"),
        };
        ids.into_iter()
            .filter(|id| self.get(id).map(words) != other.get(id).map(words))
            .cloned()
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(id: &str, under: &[&str]) -> Projected {
        Projected {
            id: id.into(),
            item: Err("a test's".into()),
            under: under.iter().map(|u| (*u).to_owned()).collect(),
            due: None,
            moves: false,
            git: Vec::new(),
            scope: Vec::new(),
        }
    }

    fn reached(items: &Items, r: &str) -> Vec<String> {
        let mut got: Vec<String> = items.reached(std::iter::once(r)).into_iter().collect();
        got.sort();
        got
    }

    #[test]
    fn an_id_reaches_what_depends_on_it_now_and_is_let_go_with_the_last() {
        let mut items = Items::default();
        items.apply(vec![item("a", &["a", "x"]), item("b", &["b", "x", "y"])]);
        assert_eq!(reached(&items, "x"), ["a", "b"]);
        assert_eq!(reached(&items, "y"), ["b"]);
        assert_eq!(items.dependencies(), (5, 4));
        // projected again, it depends on what it read this time
        items.apply(vec![item("b", &["b", "z"])]);
        assert_eq!(reached(&items, "x"), ["a"]);
        assert!(reached(&items, "y").is_empty());
        assert_eq!(reached(&items, "z"), ["b"]);
        assert_eq!(items.dependencies(), (4, 4));
        items.forget("a");
        items.forget("a");
        assert!(reached(&items, "x").is_empty());
        assert_eq!(items.dependencies(), (2, 2));
        // numbers let go are used again, and reach only their new holder
        items.apply(vec![item("c", &["c", "w", "z"])]);
        assert_eq!(reached(&items, "w"), ["c"]);
        assert_eq!(reached(&items, "z"), ["b", "c"]);
        assert!(reached(&items, "a").is_empty());
        assert_eq!(items.dependencies(), (5, 4));
        assert_eq!(items.len(), 2);
    }
}
