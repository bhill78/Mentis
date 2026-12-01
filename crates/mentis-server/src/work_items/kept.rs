//! The server's [`Projector`] for the kept current work (`mentis_ops::current_work::items`): each
//! trunk projected beside the writer (`work_items::project`), with what it read as its dependency
//! set, as Python's `current_work._project` builds it.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;

use mentis_ops::OpError;
use mentis_ops::acts::Act as OpsAct;
use mentis_ops::current_work::items::{Projected, Projector};
use mentis_record::pyjson::Py;
use mentis_record::{Flow, Param, ReadScope};

use super::Ctx;
use super::project::Motion;
use crate::artifacts::{Act, R, Rec, Stop};
use crate::resumption::status::{Observed, descendants};
use crate::work_stage::RESUME_GRACE_S;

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

/// The kept items' projector: this Brain's, for its owner, with no live feed (`RUNTIME`).
pub struct KeptItems {
    root: PathBuf,
}

impl KeptItems {
    pub fn new(root: PathBuf) -> Arc<KeptItems> {
        Arc::new(KeptItems { root })
    }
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

impl KeptItems {
    fn one(&self, scope: &mut dyn ReadScope, trunk: &OpsAct, viewer: Option<&str>, now: f64) -> Projected {
        let mut rec = Rec::reading(scope, &self.root);
        let got = (|| -> R<(Py, Option<f64>)> {
            let Some(act) = rec.act(Some(&trunk.id))? else {
                return crate::artifacts::fwd("a trunk the record doesn't hold");
            };
            let mut ctx = Ctx::default();
            let mut motion = Motion::default();
            let item = ctx.project(&mut rec, &mut motion, &act, viewer, &Observed::none(), 0, now)?;
            read_awaited(&mut rec, &act)?;
            Ok((item.py, item.last_at))
        })();
        let set = rec.read_set();
        let mut under: HashSet<String> = HashSet::new();
        under.insert(trunk.id.clone());
        if let Some(turn) = trunk.turn.clone().filter(|t| !t.is_empty()) {
            under.insert(turn);
        }
        let parents: HashSet<&str> = set.parents.iter().map(String::as_str).collect();
        for p in &set.parents {
            under.insert(p.clone());
        }
        for (id, turn, execution) in &set.acts {
            under.insert(id.clone());
            under.extend(turn.iter().filter(|t| !t.is_empty()).cloned());
            under.extend(execution.iter().filter(|e| !e.is_empty()).cloned());
        }
        for a in set.details.iter().chain(set.by_id.iter()) {
            if a.is("expectation-recorded") && parents.contains(a.id.as_str()) {
                under.extend(a.turn.iter().filter(|t| !t.is_empty()).cloned());
            }
            for key in ["form", "response_set", "picked_up_under", "carried_under"] {
                if let Ok(Some(Py::Str(id))) = a.detail_get(key)
                    && !id.is_empty()
                {
                    under.insert(id.clone());
                }
            }
        }
        for e in &set.entries {
            under.insert(format!("name:{e}"));
        }
        // A RUN NO END NAMES -- open, or closed only by a later run -- is what the run observation
        // is asked about: only such an item can move with it.
        let ended: HashSet<&str> = set
            .details
            .iter()
            .filter(|a| {
                matches!(
                    a.act.as_str(),
                    "result-returned" | "delivery-failed" | "result-recovered"
                )
            })
            .filter_map(|a| a.caused_by.as_deref())
            .collect();
        let moves = set
            .details
            .iter()
            .any(|a| a.is("execution-started") && !ended.contains(a.id.as_str()));
        match got {
            Ok((item, last_at)) => {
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
                }
            }
            Err(stop) => Projected {
                id: trunk.id.clone(),
                item: Err(op_error(stop)),
                under,
                due: None,
                moves,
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
    ) -> Result<Vec<Projected>, OpError> {
        let viewer = mentis_ops::window::classify::owner_of(scope)?;
        Ok(trunks
            .iter()
            .map(|t| self.one(scope, t, viewer.as_deref(), now))
            .collect())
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
