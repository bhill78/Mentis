//! The server's [`Projector`] for the kept current work (`mentis_ops::current_work::items`): each
//! trunk projected beside the writer (`work_items::project`), with what it read as its dependency
//! set, as Python's `current_work._project` builds it.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;

use mentis_ops::OpError;
use mentis_ops::acts::Act as OpsAct;
use mentis_ops::current_work::items::{Below, GitAsked, GitQuestion, Projected, Projector};
use mentis_ops::current_work::relations::Relations;
use mentis_record::pyjson::Py;
use mentis_record::{Flow, Param, ReadScope};

use super::Ctx;
use super::project::Motion;
use crate::artifacts::{Act, R, Rec, Stop};
use crate::resumption::status::{Observed, descendants};
use crate::work_stage::{Deployed, RESUME_GRACE_S, StageGit};

/// The Turn a Turn's newest `replies-to` link names (`_thread_above`'s one read per level).
const REPLIES_UP: &str = "SELECT link_to FROM entry WHERE link_from = ?1 \
     AND link_relation = 'replies-to' ORDER BY seq DESC LIMIT 1";
/// What an entry supersedes, by the record's superseding relation.
const SUPERSEDES: &str = "SELECT link_to FROM entry WHERE link_from = ?1 AND link_relation = \
     (SELECT def_name FROM entry WHERE family = 'definition' \
      AND json_extract(body, '$.substrate_role') = 'supersedes' ORDER BY seq LIMIT 1) \
     ORDER BY seq LIMIT 1";
/// `_thread_above`'s bound.
const THREAD_MOST: usize = 256;

/// What this process observes of runs, asked at each pass (`CurrentWork.observe`).
pub type Observer = Arc<dyn Fn() -> Observed + Send + Sync>;

/// The kept items' projector: this Brain's, for its owner, with what `observe` says of runs --
/// or no live feed (`RUNTIME`) where nothing observes.
pub struct KeptItems {
    root: PathBuf,
    observe: Option<Observer>,
    /// The commit the server runs (`stage.deployed_commit()`), once known: work that recorded
    /// commits is Python's until then.
    deployed: std::sync::RwLock<Option<Deployed>>,
    /// The Turn places the items projected at one position share.
    places: Arc<super::Places>,
}

impl KeptItems {
    /// With no live feed, as a worker's own read projects.
    pub fn new(root: PathBuf) -> Arc<KeptItems> {
        Arc::new(KeptItems {
            root,
            observe: None,
            deployed: std::sync::RwLock::new(None),
            places: Arc::default(),
        })
    }

    /// With what this process observes of runs, as the server's model projects.
    pub fn observing(root: PathBuf, observe: Observer) -> Arc<KeptItems> {
        Arc::new(KeptItems {
            root,
            observe: Some(observe),
            deployed: std::sync::RwLock::new(None),
            places: Arc::default(),
        })
    }

    /// What the server runs (`stage.deployed_commit()`: `code.commit`, `code.commit_why_not`), as
    /// `front::deployed` reads it from the code root at start.
    /// Set before the first build: an item whose stage needed it and didn't have it is not
    /// projected again for its coming.
    pub fn set_deployed(&self, deployed: Deployed) {
        *self.deployed.write().unwrap_or_else(|e| e.into_inner()) = Some(deployed);
    }

    fn deployed(&self) -> Option<Deployed> {
        self.deployed.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn observed(&self) -> Observed {
        self.observe.as_ref().map_or_else(Observed::none, |o| o())
    }
}

/// `_obs_key(obs)`: every member of one observed run a projection reads.
fn obs_key(obs: &Py) -> Py {
    let last = obs.get("last_event").filter(|l| l.truthy());
    Py::List(vec![
        obs.get("ended_at").cloned().unwrap_or(Py::None),
        obs.get("opened_at").cloned().unwrap_or(Py::None),
        obs.get("performing_since").cloned().unwrap_or(Py::None),
        Py::Bool(obs.get("running").is_some_and(Py::truthy)),
        match last {
            Some(l) => Py::List(vec![
                l.get("what").cloned().unwrap_or(Py::None),
                l.get("at").cloned().unwrap_or(Py::None),
            ]),
            None => Py::None,
        },
        Py::Bool(super::runtime_ok_of(Some(obs))),
    ])
}

/// `current_work.signature(runtime, handles)`, as text to compare.
fn signature(o: &Observed) -> String {
    let mut runs: Vec<(&String, Py)> = o
        .runs
        .as_ref()
        .map(|r| r.iter().map(|(k, v)| (k, obs_key(v))).collect())
        .unwrap_or_default();
    runs.sort_by(|a, b| a.0.cmp(b.0));
    let mut instances: Vec<(&String, bool)> = o
        .instances
        .as_ref()
        .map(|i| {
            i.iter()
                .map(|(k, v)| (k, matches!(v.as_str(), "starting" | "alive" | "busy")))
                .collect()
        })
        .unwrap_or_default();
    instances.sort();
    let mut held: Vec<&String> = o.held_for.iter().collect();
    held.sort();
    Py::List(vec![
        o.why_not.clone(),
        match &o.runs {
            None => Py::None,
            Some(_) => Py::List(
                runs.into_iter()
                    .map(|(k, v)| Py::List(vec![Py::str(k), v]))
                    .collect(),
            ),
        },
        match &o.instances {
            None => Py::None,
            Some(_) => Py::List(
                instances
                    .into_iter()
                    .map(|(k, v)| Py::List(vec![Py::str(k), Py::Bool(v)]))
                    .collect(),
            ),
        },
        Py::List(held.into_iter().map(Py::str).collect()),
    ])
    .dumps()
}

fn op_error(stop: Stop) -> String {
    match stop {
        Stop::Forward(why) => why.to_owned(),
        Stop::Write(e) => e.to_string(),
    }
}

/// Every request this work has ever awaited, ended or not, and what that awaits, all the way
/// down, read into `rec` (`_project`'s `awaited`): a wait that ended can open again.
fn read_awaited(rec: &mut Rec<'_, '_>, trunk: &Act) -> R<()> {
    let mut mine: Vec<String> = vec![trunk.id.clone()];
    for a in descendants(rec, &trunk.id)? {
        if a.is("expectation-recorded") {
            mine.push(a.id.clone());
        }
    }
    let mut seen: HashSet<String> = HashSet::new();
    let mut frontier: Vec<String> = Vec::new();
    for e in &mine {
        frontier.extend(awaits(rec, e)?);
    }
    while let Some(w) = frontier.pop() {
        if !seen.insert(w.clone()) || seen.len() > 1000 {
            continue;
        }
        let _ = rec.act(Some(&w))?;
        let mut line = vec![w.clone()];
        for a in descendants(rec, &w)? {
            if a.is("expectation-recorded") {
                line.push(a.id.clone());
            }
        }
        for e in line {
            frontier.extend(awaits(rec, &e)?);
        }
    }
    Ok(())
}

/// `cv.awaits(expectation)`.
fn awaits(rec: &mut Rec<'_, '_>, expectation: &str) -> R<Vec<String>> {
    let mut out = Vec::new();
    for a in rec.children(expectation)? {
        if a.is("work-awaited")
            && let Some(Py::Str(w)) = a.about_first()?
            && !out.contains(w)
        {
            out.push(w.clone());
        }
    }
    Ok(out)
}

/// An act as the `active_since` ledger reads it.
fn below(a: &Act) -> R<Below> {
    let about0 = match a.about_first()? {
        None => None,
        Some(Py::Str(x)) => Some(x.clone()),
        Some(_) => return crate::artifacts::fwd("an act about something that isn't an id"),
    };
    let flag = |key: &str| -> R<bool> { Ok(a.detail_get(key)?.is_some_and(Py::truthy)) };
    Ok(Below {
        id: a.id.clone(),
        act: a.act.clone(),
        at: if a.at.is_nan() { 0.0 } else { a.at },
        caused_by: a.caused_by.clone(),
        about0,
        returns_to: a.is("expectation-recorded") && flag("returns_to")?,
        no_continuation: a.is("outcome-claimed") && flag("no_continuation")?,
    })
}

/// Where projecting spends its time, summed over items (microseconds): the projection, the
/// awaited lineage, the tree, and the dependency set.
static PHASES_US: [std::sync::atomic::AtomicU64; 4] = [
    std::sync::atomic::AtomicU64::new(0),
    std::sync::atomic::AtomicU64::new(0),
    std::sync::atomic::AtomicU64::new(0),
    std::sync::atomic::AtomicU64::new(0),
];

fn phase(at: usize, since: std::time::Instant) -> std::time::Instant {
    PHASES_US[at].fetch_add(
        since.elapsed().as_micros() as u64,
        std::sync::atomic::Ordering::Relaxed,
    );
    std::time::Instant::now()
}

/// What projecting has spent in each of its phases (a measurement).
pub fn phases_us() -> [u64; 4] {
    PHASES_US.each_ref().map(|p| p.load(std::sync::atomic::Ordering::Relaxed))
}

impl KeptItems {
    /// How many times children were taken from what other items read, and read (a measurement).
    pub fn children_asked(&self) -> (u64, u64) {
        self.places.children_asked()
    }

    fn one(
        &self,
        scope: &mut dyn ReadScope,
        trunk: &OpsAct,
        viewer: Option<&str>,
        observed: &Observed,
        now: f64,
        relations: &Arc<Relations>,
    ) -> Projected {
        let mut rec = Rec::reading(scope, &self.root);
        rec.share_places(self.places.clone());
        let mut ctx = Ctx {
            stage_git: StageGit::new(self.deployed()),
            relations: Some(relations.clone()),
            ..Ctx::default()
        };
        let got = (|| -> R<(Py, Option<f64>, Vec<Below>)> {
            let Some(act) = rec.act(Some(&trunk.id))? else {
                return crate::artifacts::fwd("a trunk the record doesn't hold");
            };
            let mut motion = Motion::default();
            let mut at = std::time::Instant::now();
            let item = ctx.project(&mut rec, &mut motion, &act, viewer, observed, 0, now)?;
            at = phase(0, at);
            read_awaited(&mut rec, &act)?;
            at = phase(1, at);
            let mut tree = vec![below(&act)?];
            for a in descendants(&mut rec, &act.id)? {
                tree.push(below(&a)?);
            }
            phase(2, at);
            Ok((item.py, item.last_at, tree))
        })();
        let under_began = std::time::Instant::now();
        // WHETHER A RUN NO END NAMES WAS READ is the record's answer, not only what was read
        // ([`Rec::close_runs`]), for an item worded or not. Where the record can't say just now,
        // the runs stay as read: the item moves with what is observed of runs, never the reverse
        let _ = rec.close_runs();
        let set = rec.read_set();
        let mut under: HashSet<String> = HashSet::new();
        under.insert(trunk.id.clone());
        under.extend(ctx.result_deps.iter().cloned());
        if let Some(turn) = trunk.turn.clone().filter(|t| !t.is_empty()) {
            under.insert(turn);
        }
        // what the reads reached, and what readings done once for many items stand for here
        let mut reads = crate::artifacts::Contribution::of(&set);
        for shared in set.contributions {
            reads.merge(shared);
        }
        let moves = reads.settle();
        under.extend(reads.under);
        phase(3, under_began);
        let mut git = ctx.stage_git.git.take_asked();
        // THE RECORD FAILED A PROJECTION THAT ASKED GIT: it is read again at the next git pass,
        // as Python reads every item that asked git again
        if matches!(got, Err(Stop::Write(_))) && ctx.stage_git.used {
            git.push(GitAsked {
                question: GitQuestion::Tip {
                    repo: String::new(),
                    rev: String::new(),
                },
                said: "".into(),
            });
        }
        let got = match got {
            Ok(_) if moves && observed.faulty => Err(Stop::Forward(
                "a run observation this can't read, which this item's words depend on",
            )),
            other => other,
        };
        match got {
            Ok((item, last_at, tree)) => {
                // `_window`: until when its stage may still move with no write
                let due = last_at
                    .map(|at| at + RESUME_GRACE_S + 1.0)
                    .filter(|until| *until > now);
                Projected {
                    id: trunk.id.clone(),
                    item: Ok(item),
                    under,
                    due,
                    moves,
                    git,
                    scope: tree,
                }
            }
            Err(stop) => Projected {
                id: trunk.id.clone(),
                item: Err(op_error(stop)),
                under,
                due: None,
                moves,
                git,
                scope: Vec::new(),
            },
        }
    }
}

impl Projector for KeptItems {
    fn project(
        &self,
        scope: &mut dyn ReadScope,
        trunks: &[Arc<OpsAct>],
        now: f64,
        relations: &Arc<Relations>,
    ) -> Result<Vec<Projected>, OpError> {
        let viewer = mentis_ops::window::classify::owner_of(scope)?;
        let observed = self.observed();
        Ok(trunks
            .iter()
            .map(|t| self.one(scope, t, viewer.as_deref(), &observed, now, relations))
            .collect())
    }

    fn git_moved(&self, asked: &[Arc<Projected>]) -> Vec<String> {
        self.git_moved_within(asked, std::time::Duration::MAX).0
    }

    fn git_moved_within(
        &self,
        asked: &[Arc<Projected>],
        most: std::time::Duration,
    ) -> (Vec<String>, usize) {
        // ONE PASS ASKS EACH QUESTION ONCE, however many items asked it
        let mut git = crate::git_read::Git::default();
        let began = std::time::Instant::now();
        let mut moved = Vec::new();
        let mut n = 0;
        for p in asked {
            if n > 0 && began.elapsed() >= most {
                break;
            }
            n += 1;
            if !p.git.iter().all(|said| git.still(said)) {
                moved.push(p.id.clone());
            }
        }
        (moved, n)
    }

    fn pass_ended(&self) {
        self.places.release();
    }

    fn runtime_why_not(&self) -> Option<String> {
        self.observed().why_not.as_str().map(str::to_owned)
    }

    fn detail(
        &self,
        scope: &mut dyn ReadScope,
        trunk: &Arc<OpsAct>,
        now: f64,
        relations: &Arc<Relations>,
    ) -> Result<Py, String> {
        let viewer = mentis_ops::window::classify::owner_of(scope).map_err(|e| e.to_string())?;
        let observed = self.observed();
        if observed.faulty {
            return Err("a run observation this can't read".into());
        }
        let mut rec = Rec::reading(scope, &self.root);
        let mut ctx = Ctx {
            stage_git: StageGit::new(self.deployed()),
            relations: Some(relations.clone()),
            full: true,
            owner: viewer.clone(),
            ..Ctx::default()
        };
        let got = (|| -> R<Py> {
            let Some(act) = rec.act(Some(&trunk.id))? else {
                return crate::artifacts::fwd("a trunk the record doesn't hold");
            };
            let mut motion = Motion::default();
            Ok(ctx
                .project(&mut rec, &mut motion, &act, viewer.as_deref(), &observed, 0, now)?
                .py)
        })();
        got.map_err(op_error)
    }

    fn observation(&self) -> Option<(String, HashSet<String>)> {
        self.observe.as_ref()?;
        let observed = self.observed();
        Some((signature(&observed), observed.held_for.clone()))
    }

    fn thread_above(&self, scope: &mut dyn ReadScope, turn: &str) -> Result<Vec<String>, OpError> {
        let mut out = Vec::new();
        let mut seen: HashSet<String> = HashSet::from([turn.to_owned()]);
        let mut cur = turn.to_owned();
        for _ in 0..THREAD_MOST {
            let mut next = None;
            scope.query(REPLIES_UP, &[Param::Text(&cur)], &mut |row| {
                next = mentis_ops::acts::text(row, 0)?;
                Ok(Flow::Stop)
            })?;
            let Some(next) = next.filter(|n| !n.is_empty()) else {
                break;
            };
            if !seen.insert(next.clone()) {
                break;
            }
            out.push(next.clone());
            cur = next;
        }
        Ok(out)
    }

    fn act_refs(&self, scope: &mut dyn ReadScope, act: &OpsAct) -> Result<Vec<String>, OpError> {
        if !act.is("review-verdict") {
            return Ok(Vec::new());
        }
        let mut rec = Rec::reading(scope, &self.root);
        // where the record can't say just now, every work that asks is projected again
        Ok(crate::outcomes::verdict_tags(&mut rec, &act.id)
            .unwrap_or_else(|_| vec!["verdict-for:*".to_owned()]))
    }

    fn root_of(&self, scope: &mut dyn ReadScope, id: &str) -> Result<String, OpError> {
        let mut cur = id.to_owned();
        let mut seen: HashSet<String> = HashSet::from([cur.clone()]);
        for _ in 0..THREAD_MOST {
            let mut next = None;
            scope.query(SUPERSEDES, &[Param::Text(&cur)], &mut |row| {
                next = mentis_ops::acts::text(row, 0)?;
                Ok(Flow::Stop)
            })?;
            let Some(next) = next.filter(|n| !n.is_empty()) else {
                break;
            };
            if !seen.insert(next.clone()) {
                break;
            }
            cur = next;
        }
        Ok(cur)
    }
}

/// What the front holding MARS observes of runs, in `web._runtime_observation`'s shape: each run
/// it holds (`agents_runs`, the rows `/api/working` reads), each instance's liveness, and the
/// requests its live executions name.
pub fn front_observed(runs: &crate::mars::runs::Runs) -> Observed {
    let (active, rows) = runs.observed();
    let mut by_run = std::collections::HashMap::new();
    let mut faulty = false;
    for row in &rows.0 {
        match mentis_ops::working::observation(row) {
            Ok(py) => {
                by_run.insert(row.run.clone(), py);
            }
            Err(_) => faulty = true,
        }
    }
    Observed {
        instances: Some(runs.instances().into_iter().collect()),
        runs: Some(by_run),
        why_not: Py::None,
        held_for: active
            .iter()
            .filter_map(|e| e.for_expectation.clone())
            .collect(),
        faulty,
    }
}
