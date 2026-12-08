//! MEASUREMENT ONLY: what keeping the current work costs on a Brain, opened read-only: the
//! start-up build, then passes with nothing written -- those that fall due for git included --
//! with each item's projection timed.
//!
//!     cargo run --release -p mentis-server --example current_work_probe -- <brain dir> [commit]
//!
//! `commit`: what the server runs (`stage.deployed_commit()`); none said without it.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use mentis_ops::OpError;
use mentis_ops::acts::Act;
use mentis_ops::current_work::CurrentWork;
use mentis_ops::current_work::items::{Projected, Projector};
use mentis_ops::current_work::relations::Relations;
use mentis_record::{
    Brain, BrainOpener, Flow, Param, Position, ReadScope, RecordError, RecordReader, Row,
};
use mentis_server::work_items::KeptItems;

/// Each statement's runs and the time in them, rows handled included.
type Statements = Mutex<HashMap<&'static str, (u64, Duration, u64)>>;

/// A scope whose statements are timed.
struct Counted<'a> {
    inner: &'a mut dyn ReadScope,
    said: &'a Statements,
    parents: &'a Parents,
}

/// Each parent whose children were asked: how often, and the rows each time.
type Parents = Mutex<HashMap<String, (u64, u64)>>;

impl ReadScope for Counted<'_> {
    fn position(&self) -> Position {
        self.inner.position()
    }

    fn query(
        &mut self,
        sql: &'static str,
        params: &[Param<'_>],
        each: &mut dyn FnMut(&dyn Row) -> Result<Flow, RecordError>,
    ) -> Result<(), RecordError> {
        let started = Instant::now();
        let mut rows = 0;
        let got = self.inner.query(sql, params, &mut |row| {
            rows += 1;
            each(row)
        });
        if sql.contains("WHERE caused_by = ?1")
            && let Some(Param::Text(id)) = params.first()
        {
            let mut parents = self.parents.lock().unwrap();
            let held = parents.entry((*id).to_owned()).or_default();
            held.0 += 1;
            held.1 = rows;
        }
        let mut said = self.said.lock().unwrap();
        let held = said.entry(sql).or_default();
        held.0 += 1;
        held.1 += started.elapsed();
        held.2 += rows;
        got
    }

    fn statements(&self) -> u32 {
        self.inner.statements()
    }
}

/// The kept projector, each trunk timed.
struct Timed {
    inner: Arc<KeptItems>,
    took: Mutex<Vec<(Duration, String, usize, bool)>>,
    statements: Statements,
    parents: Parents,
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
            let mut scope = Counted {
                inner: &mut *scope,
                said: &self.statements,
                parents: &self.parents,
            };
            let got = match self.inner.project(&mut scope, &trunks[at..=at], now, relations) {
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
    took.sort_by_key(|a| std::cmp::Reverse(a.0));
    for (t, id, git, ok) in took.iter().take(8) {
        println!("    {t:?} {id} git={git} native={ok}");
    }
    println!("    git so far: {:?}", mentis_server::git_read::counts());
    let said = std::mem::take(&mut *timed.statements.lock().unwrap());
    let mut said: Vec<_> = said.into_iter().collect();
    said.sort_by_key(|a| std::cmp::Reverse(a.1.1));
    let all: Duration = said.iter().map(|s| s.1.1).sum();
    let ran: u64 = said.iter().map(|s| s.1.0).sum();
    if ran > 0 {
        println!("    {ran} statements, {all:?} in them");
    }
    let parents = std::mem::take(&mut *timed.parents.lock().unwrap());
    if !parents.is_empty() {
        let once: u64 = parents.values().map(|p| p.1).sum();
        let all: u64 = parents.values().map(|p| p.0 * p.1).sum();
        println!(
            "    children: {} parents, {once} rows if each were read once, {all} read",
            parents.len()
        );
        let mut parents: Vec<_> = parents.into_iter().collect();
        parents.sort_by_key(|p| std::cmp::Reverse(p.1.0 * p.1.1));
        for (id, (asked, rows)) in parents.iter().take(10) {
            println!("    {id}: asked {asked} times, {rows} rows");
        }
    }
    for (sql, (ran, took, rows)) in said.iter().take(12) {
        let sql: String = sql.split_whitespace().collect::<Vec<_>>().join(" ");
        println!("    {took:?} x{ran} rows {rows}: {:.170}", sql);
    }
}

fn main() {
    let mut args = std::env::args().skip(1);
    let root = std::path::PathBuf::from(args.next().expect("a Brain directory"));
    let commit = args.next();
    let conversation = args.next();
    let reader: Arc<dyn RecordReader> = Arc::new(Brain::open(&root).unwrap());
    let inner = KeptItems::new(root.clone());
    if let Some(commit) = commit {
        inner.set_deployed((Some(commit), None));
    }
    let timed = Arc::new(Timed {
        inner,
        took: Mutex::default(),
        statements: Mutex::default(),
        parents: Mutex::default(),
    });
    let kept = CurrentWork::new();
    kept.set_projector(timed.clone());
    let started = Instant::now();
    let got = kept.refresh_bounded(reader.as_ref());
    say("core published", started, &timed);
    println!("    {got:?} {:?}", kept.stats());
    got.unwrap();
    if let Some(conversation) = conversation.as_deref() {
        kept.prioritize_conversation(Some(conversation));
        let requested = Instant::now();
        while kept.with(|model| model.expect("core").trunks.in_order()
            .filter(|act| act.conversation.as_deref() == Some(conversation))
            .any(|act| model.expect("core").items.get(&act.id).is_none())) {
            kept.refresh_bounded(reader.as_ref()).unwrap();
        }
        say("requested conversation ready", requested, &timed);
    }
    let warming = Instant::now();
    while kept.is_warming() { kept.refresh_bounded(reader.as_ref()).unwrap(); }
    say("full background warm", warming, &timed);
    for pass in 1..=3 {
        kept.git_overdue();
        let started = Instant::now();
        kept.refresh(reader.as_ref()).unwrap();
        say(&format!("pass {pass}, git due"), started, &timed);
    }
    kept.with(|m| {
        let items = &m.expect("built").items;
        let (under, ids) = items.dependencies();
        let (mut tree, mut said, mut questions) = (0, 0, 0);
        for (_, p) in items.iter() {
            tree += p.scope.len();
            said += p.item.as_ref().map_or(0, |i| i.dumps().len());
            questions += p.git.len();
        }
        let mut why: HashMap<&str, u32> = HashMap::new();
        for (_, p) in items.iter() {
            if let Err(w) = &p.item {
                *why.entry(w.as_str()).or_default() += 1;
            }
        }
        println!("Python's, by why: {why:?}");
        // what a change in what is observed of runs projects again, every time (`Items::moving`)
        println!("moving (a run no end names): {} items", items.moving().len());
        println!(
            "held: {} items, {under} dependencies on {ids} ids, {tree} tree acts, {said} bytes of item words, {questions} git answers",
            items.len()
        );
    });
    println!("projecting spent (project, awaited lineage, tree, dependencies) us: {:?}", mentis_server::work_items::phases_us());
    println!("sections us: {:?}", mentis_server::work_items::sections_us());
    println!("children taken from another item's reading, and read: {:?}", timed.inner.children_asked());
    println!("built; sleeping 20 s so the process's memory can be read");
    std::thread::sleep(Duration::from_secs(20));
}
