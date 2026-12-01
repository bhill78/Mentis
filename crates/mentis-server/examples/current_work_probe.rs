//! MEASUREMENT ONLY: what keeping the current work costs on a Brain, opened read-only: the
//! start-up build, then passes with nothing written -- those that fall due for git included --
//! with each item's projection timed.
//!
//!     cargo run --release -p mentis-server --example current_work_probe -- <brain dir> [commit]
//!
//! `commit`: what the server runs (`stage.deployed_commit()`); none said without it.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use mentis_ops::OpError;
use mentis_ops::acts::Act;
use mentis_ops::current_work::CurrentWork;
use mentis_ops::current_work::items::{Projected, Projector};
use mentis_ops::current_work::relations::Relations;
use mentis_record::{Brain, BrainOpener, ReadScope, RecordError, RecordReader};
use mentis_server::work_items::KeptItems;

/// The kept projector, each trunk timed.
struct Timed {
    inner: Arc<KeptItems>,
    took: Mutex<Vec<(Duration, String, usize, bool)>>,
}

impl Projector for Timed {
    fn project(
        &self,
        scope: &mut dyn ReadScope,
        trunks: &[Arc<Act>],
        now: f64,
        relations: &Arc<Relations>,
    ) -> Result<Vec<Projected>, OpError> {
        let mut out = Vec::new();
        for at in 0..trunks.len() {
            let started = Instant::now();
            // each call asks the owner first, so a batch's scope can run out between two: that
            // item is then read alone by the keeper, as one that ran out within is
            let got = match self.inner.project(scope, &trunks[at..=at], now, relations) {
                Ok(got) => got,
                Err(_) => vec![Projected {
                    id: trunks[at].id.clone(),
                    item: Err(RecordError::ScopeExpired.to_string()),
                    under: Default::default(),
                    due: None,
                    moves: false,
                    git: Vec::new(),
                    scope: Vec::new(),
                }],
            };
            let took = started.elapsed();
            let mut held = self.took.lock().unwrap();
            for p in &got {
                held.push((took, p.id.clone(), p.git.len(), p.item.is_ok()));
            }
            out.extend(got);
        }
        Ok(out)
    }

    fn thread_above(&self, scope: &mut dyn ReadScope, turn: &str) -> Result<Vec<String>, OpError> {
        self.inner.thread_above(scope, turn)
    }

    fn root_of(&self, scope: &mut dyn ReadScope, id: &str) -> Result<String, OpError> {
        self.inner.root_of(scope, id)
    }

    fn git_moved(&self, asked: &[Arc<Projected>]) -> Vec<String> {
        let started = Instant::now();
        let moved = self.inner.git_moved(asked);
        println!(
            "    asked git again for {} items in {:?}: {} moved",
            asked.len(),
            started.elapsed(),
            moved.len()
        );
        moved
    }
}

fn say(what: &str, started: Instant, timed: &Timed) {
    let wall = started.elapsed();
    let mut took = std::mem::take(&mut *timed.took.lock().unwrap());
    let total: Duration = took.iter().map(|t| t.0).sum();
    let git: Vec<_> = took.iter().filter(|t| t.2 > 0).collect();
    let questions: usize = git.iter().map(|t| t.2).sum();
    let git_total: Duration = git.iter().map(|t| t.0).sum();
    println!(
        "{what}: {wall:?}; {} items projected in {total:?} ({} asked git {questions} questions, {git_total:?}); {} Python's",
        took.len(),
        git.len(),
        took.iter().filter(|t| !t.3).count()
    );
    took.sort_by(|a, b| b.0.cmp(&a.0));
    for (t, id, git, ok) in took.iter().take(8) {
        println!("    {t:?} {id} git={git} native={ok}");
    }
    println!("    git so far: {:?}", mentis_server::git_read::counts());
}

fn main() {
    let mut args = std::env::args().skip(1);
    let root = std::path::PathBuf::from(args.next().expect("a Brain directory"));
    let commit = args.next();
    let reader: Arc<dyn RecordReader> = Arc::new(Brain::open(&root).unwrap());
    let inner = KeptItems::new(root.clone());
    if let Some(commit) = commit {
        inner.set_deployed((Some(commit), None));
    }
    let timed = Arc::new(Timed {
        inner,
        took: Mutex::default(),
    });
    let kept = CurrentWork::new();
    kept.set_projector(timed.clone());
    let started = Instant::now();
    kept.refresh(reader.as_ref()).unwrap();
    say("build", started, &timed);
    for pass in 1..=3 {
        kept.git_overdue();
        let started = Instant::now();
        kept.refresh(reader.as_ref()).unwrap();
        say(&format!("pass {pass}, git due"), started, &timed);
    }
    kept.with(|m| {
        let items = &m.expect("built").items;
        let (mut under, mut tree, mut said, mut questions) = (0, 0, 0, 0);
        for (_, p) in items.iter() {
            under += p.under.len();
            tree += p.scope.len();
            said += p.item.as_ref().map_or(0, |i| i.dumps().len());
            questions += p.git.len();
        }
        println!(
            "held: {} items, {under} dependency ids, {tree} tree acts, {said} bytes of item words, {questions} git answers",
            items.len()
        );
    });
    println!("built; sleeping 20 s so the process's memory can be read");
    std::thread::sleep(Duration::from_secs(20));
}
