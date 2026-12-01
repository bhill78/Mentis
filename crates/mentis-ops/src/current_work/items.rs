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
    /// Every id whose write reaches this item.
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

/// How often what items asked git is asked again (s).
pub const GIT_S: f64 = 60.0;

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

    /// Of these items, which asked git a question it now answers otherwise: those are projected
    /// again. A projector that cannot ask again names them all.
    fn git_moved(&self, asked: &[Arc<Projected>]) -> Vec<String> {
        asked.iter().map(|p| p.id.clone()).collect()
    }

    /// The first entry of `id`'s supersession line: what a name is kept under (`_root_of`).
    fn root_of(&self, scope: &mut dyn ReadScope, id: &str) -> Result<String, OpError>;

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

/// The kept items, and what reaches each.
#[derive(Clone, Debug, Default)]
pub struct Items {
    held: HashMap<String, Arc<Projected>>,
    reach: HashMap<String, HashSet<String>>,
}

impl Items {
    pub fn len(&self) -> usize {
        self.held.len()
    }

    pub fn is_empty(&self) -> bool {
        self.held.is_empty()
    }

    pub fn get(&self, id: &str) -> Option<&Arc<Projected>> {
        self.held.get(id)
    }

    /// Every item held (a measurement).
    pub fn iter(&self) -> impl Iterator<Item = (&String, &Arc<Projected>)> {
        self.held.iter()
    }

    /// The items `refs` reach.
    pub fn reached<'a>(&self, refs: impl Iterator<Item = &'a str>) -> HashSet<String> {
        let mut out = HashSet::new();
        for r in refs {
            if let Some(held) = self.reach.get(r) {
                out.extend(held.iter().cloned());
            }
        }
        out
    }

    /// The items a run no end names can move (`rt`).
    pub fn moving(&self) -> Vec<String> {
        self.held
            .values()
            .filter(|p| p.moves)
            .map(|p| p.id.clone())
            .collect()
    }

    /// The items whose stage asked git.
    pub fn git(&self) -> Vec<Arc<Projected>> {
        self.held
            .values()
            .filter(|p| !p.git.is_empty())
            .cloned()
            .collect()
    }

    /// The items whose time window has passed by `now`.
    pub fn due(&self, now: f64) -> Vec<String> {
        self.held
            .values()
            .filter(|p| p.due.is_some_and(|until| now >= until))
            .map(|p| p.id.clone())
            .collect()
    }

    /// Put these in place of what was held of them.
    pub fn apply(&mut self, fresh: Vec<Projected>) {
        for p in fresh {
            self.forget(&p.id);
            for r in &p.under {
                self.reach.entry(r.clone()).or_default().insert(p.id.clone());
            }
            self.held.insert(p.id.clone(), Arc::new(p));
        }
    }

    /// No longer a trunk.
    pub fn forget(&mut self, id: &str) {
        if let Some(old) = self.held.remove(id) {
            for r in &old.under {
                if let Some(held) = self.reach.get_mut(r) {
                    held.remove(id);
                    if held.is_empty() {
                        self.reach.remove(r);
                    }
                }
            }
        }
    }

    /// The ids that differ from `other`'s, item by item (`reconcile`).
    pub fn differences(&self, other: &Items) -> Vec<String> {
        let mut ids: Vec<&String> = self.held.keys().chain(other.held.keys()).collect();
        ids.sort();
        ids.dedup();
        ids.into_iter()
            .filter(|id| {
                let a = self.held.get(*id).map(|p| match &p.item {
                    Ok(py) => py.dumps(),
                    Err(why) => format!("python: {why}"),
                });
                let b = other.held.get(*id).map(|p| match &p.item {
                    Ok(py) => py.dumps(),
                    Err(why) => format!("python: {why}"),
                });
                a != b
            })
            .cloned()
            .collect()
    }
}
