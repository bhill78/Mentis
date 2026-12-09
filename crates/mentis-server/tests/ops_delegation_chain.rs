//! A native delegation chain read by Operations at every step (ops-delegated, 2026-12-08: TEST's
//! Caretaker -> Magnet-Caretaker -> Dewey chain). The owner's request is carried by one agent, who
//! delegates to a second and waits; the second delegates to a third and waits; the third runs
//! briefly and returns; each parent is resumed in turn. Every act is written through the record's
//! one writer in the shapes the delegate door writes, every run is held by the front's real run
//! view (`mars::runs::Runs`) that `/api/working` reads, and the kept current-work model observes
//! it as the server does (`work_items::kept_front_observed`). After every transition the board
//! (`/fluid/api/operations/board`), `/api/work` and `/api/work/<id>` are read and asserted:
//!
//! - every request in the chain is a Work item -- the leaf delegated child too, which was in no
//!   list and whose drawer answered 404 -- and opens by its id;
//! - a child whose run is live is Running (`in_flight`), never `started-no-end` / `unknown` while
//!   the front holds its run and reports an event;
//! - the board's cards are the record's state at that step, never the step before.
use mentis_record::pyjson::{self, Py};
use mentis_record::write::{ActRecord, Writer, WriterConfig};
use mentis_record::{Brain, BrainOpener, RecordReader};
use mentis_server::front::{self, snapshot::Snapshots};
use mentis_server::handlers::{self, Ask, Context, Reply};
use mentis_server::mars::runs::{NativeRun, Runs};
use mentis_ops::overlay::ActiveExecution;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::{Arc, atomic::AtomicBool};
use std::time::{SystemTime, UNIX_EPOCH};

const BOARD: &str = "/fluid/api/operations/board";

fn now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs_f64()
}

struct Chain {
    root: PathBuf,
    writer: Option<Writer>,
    task: Option<mentis_record::write::WriterTask>,
    owner: String,
    conversation: String,
    runs: Arc<Runs>,
    ctx: Context,
    at: f64,
    n: usize,
}

fn fresh(name: &str) -> PathBuf {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("ops-chain-{name}-{stamp}"));
    std::fs::create_dir_all(&dir).unwrap();
    dir.join("brain")
}

impl Chain {
    /// `handles`: whether the observation names each run's handle (MARS instance) as live, as
    /// the front holding MARS does; without, only the runs themselves are reported held and
    /// running (a handle whose liveness this process does not hold).
    fn new(name: &str, handles: bool) -> Chain {
        let root = fresh(name);
        Brain::create(&root).unwrap();
        let (owner, conversation) = mentis_install::initialize_new_brain(&root).unwrap();
        let (writer, task) = Writer::open(&root, WriterConfig::default()).unwrap();
        let record: Arc<dyn RecordReader> = Arc::new(Brain::open(&root).unwrap());
        let runs = Arc::new(Runs::new());
        runs.native_drain(None, 0);
        let current = mentis_ops::current_work::CurrentWork::new();
        let held = runs.clone();
        current.set_projector(mentis_server::work_items::KeptItems::observing(
            root.clone(),
            Arc::new(move || {
                let mut observed = mentis_server::work_items::kept_front_observed(&held);
                if !handles {
                    observed.forget_handles();
                }
                observed
            }),
        ));
        let ctx = Context {
            dist: root.join("no-dist"),
            brain: root.clone(),
            brain_key: front::brain::key(&root, &*record),
            record,
            snapshots: Arc::new(Snapshots::held_without_record_for_server_test(runs.clone())),
            window: Arc::new(mentis_ops::window::Window::new(&root, &root)),
            runs: Arc::new(mentis_ops::working_views::Registry::new(1)),
            needs_you: Arc::new(mentis_ops::working_views::Registry::new(1)),
            current_work: current,
        };
        Chain {
            root,
            writer: Some(writer),
            task: Some(task),
            owner,
            conversation,
            runs,
            ctx,
            at: now() - 600.0,
            n: 0,
        }
    }

    fn id(&mut self, kind: &str) -> String {
        self.n += 1;
        format!("{kind}-chain{:04}", self.n)
    }

    fn act(&mut self, record: ActRecord) -> String {
        self.at += 1.0;
        let id = record.id.clone();
        self.writer
            .as_ref()
            .unwrap()
            .append_act(ActRecord {
                at: self.at,
                conversation: Some(self.conversation.clone()),
                ..record
            })
            .unwrap();
        id
    }

    /// A request carried by `carrier`, asked by `by` under `parent` (`None`: the owner's own).
    fn request(&mut self, by: &str, carrier: &str, parent: Option<&str>, words: &str) -> String {
        let id = self.id("opr");
        let turn = self.id("ent-turn");
        self.act(ActRecord {
            id,
            actor: by.into(),
            act: "expectation-recorded".into(),
            turn: Some(turn),
            caused_by: parent.map(str::to_owned),
            about: Some(Py::List(vec![Py::str(carrier)])),
            // a delegated child names who it returns to and that they resume on its return
            detail: Some(
                pyjson::loads(
                    &(match parent {
                        None => json!({"expects": "result", "request": words}),
                        Some(_) => json!({"expects": "result", "request": words,
                                          "returns_to": by, "resume_on_return": true,
                                          "reach": "work"}),
                    })
                    .to_string(),
                )
                .unwrap(),
            ),
            ..ActRecord::default()
        })
    }

    /// `delegate(..., return_to_me, resume_on_return)` by the carrier of `parent`: the child
    /// request and the delegation, as the delegate door writes them.
    fn delegate(&mut self, by: &str, to: &str, parent: &str, run: &(String, String), words: &str) -> String {
        let child = self.request(by, to, Some(parent), words);
        let id = self.id("opr");
        self.act(ActRecord {
            id,
            actor: by.into(),
            act: "work-delegated".into(),
            execution: Some(run.1.clone()),
            runtime: Some("claude".into()),
            caused_by: Some(parent.into()),
            about: Some(Py::List(vec![Py::str(&child)])),
            detail: Some(
                pyjson::loads(
                    &json!({"return_expected": true, "resume_on_return": true,
                            "requires": [], "reach": "work"})
                    .to_string(),
                )
                .unwrap(),
            ),
            ..ActRecord::default()
        });
        child
    }

    /// A run of `expectation` by `carrier`: recorded started, then held by the front and reported
    /// running with an event, as MARS reports it. Returns (run act, instance).
    fn start(&mut self, carrier: &str, expectation: &str) -> (String, String) {
        let run = self.id("opr-run");
        let instance = format!("inst-{run}");
        self.act(ActRecord {
            id: run.clone(),
            actor: carrier.into(),
            act: "execution-started".into(),
            execution: Some(instance.clone()),
            runtime: Some("claude".into()),
            caused_by: Some(expectation.into()),
            ..ActRecord::default()
        });
        self.runs
            .native_started(NativeRun {
                run: run.clone(),
                instance: instance.clone(),
                opened_at: self.at,
                active: ActiveExecution {
                    reference: instance.clone(),
                    participant: carrier.into(),
                    conversation: Some(self.conversation.clone()),
                    runtime: Some("claude".into()),
                    persona: None,
                    for_expectation: Some(expectation.into()),
                },
            })
            .unwrap();
        self.runs.native_performing(&run, self.at).unwrap();
        self.runs.session_asked(&instance);
        let session = format!("sess-{run}");
        self.runs.session_opened(&instance, &session);
        self.runs.update_at(
            &session,
            &json!({"sessionUpdate": "tool_call", "toolCallId": "t1", "title": "Terminal",
                    "status": "pending"}),
            self.at,
        );
        (run, instance)
    }

    /// The run returns: its end recorded, and the front lets it go.
    fn end(&mut self, carrier: &str, run: &(String, String)) {
        let id = self.id("opr");
        self.act(ActRecord {
            id,
            actor: carrier.into(),
            act: "result-returned".into(),
            execution: Some(run.1.clone()),
            runtime: Some("claude".into()),
            caused_by: Some(run.0.clone()),
            ..ActRecord::default()
        });
        self.runs.session_closed(&format!("sess-{}", run.0));
        self.runs.native_ended(&run.0, self.at, None).unwrap();
    }

    fn board(&self) -> Value {
        let ask = Ask {
            gone: Arc::new(AtomicBool::new(false)),
            method: "GET".into(),
            path: BOARD.into(),
            query: String::new(),
            headers: vec![],
        };
        match (handlers::find("ops-board").unwrap().answer)(&self.ctx, &ask) {
            Reply::Answer { status, body, .. } => {
                assert_eq!(status, 200);
                serde_json::from_slice(&body).unwrap()
            }
            other => panic!("the board did not answer: {other:?}"),
        }
    }

    fn work(&self) -> Value {
        let body = mentis_server::handlers::work::work_json(
            &*self.ctx.record,
            &self.ctx.current_work,
            &self.root,
            "",
        )
        .expect("/api/work answered natively");
        serde_json::from_str(&body).unwrap()
    }

    /// What `brief` lists as outstanding work for `participant`'s run of `expectation`.
    fn briefed(&self, participant: &str, expectation: &str) -> Vec<String> {
        let asker = mentis_server::brief_op::Asker {
            participant: Some(participant.into()),
            conversation: Some(self.conversation.clone()),
            expectation: Some(expectation.into()),
        };
        let mut args = serde_json::Map::new();
        args.insert("conversation".into(), json!(self.conversation));
        let got = mentis_server::brief_op::answered(
            &args,
            &*self.ctx.record,
            &self.ctx.current_work,
            &self.root,
            &asker,
        )
        .unwrap_or_else(|e| panic!("brief: {e}"));
        let body: Value = serde_json::from_str(&got.dumps()).unwrap();
        let rows = body
            .pointer("/prepared/ids/outstanding_work")
            .and_then(Value::as_array)
            .unwrap_or_else(|| panic!("a brief with no outstanding_work: {body}"));
        rows.iter().map(|r| r.as_str().unwrap().to_owned()).collect()
    }

    fn detail(&self, id: &str) -> Option<Value> {
        mentis_server::handlers::work::detail_json(
            &*self.ctx.record,
            &self.ctx.current_work,
            &self.root,
            id,
            "",
        )
        .map(|b| serde_json::from_str(&b).unwrap())
    }

    /// Every read at this step: the board current (no lag left to label), and each request in
    /// `want` an item with that state on the board, in `/api/work` and in its own drawer.
    fn expect(&self, step: &str, want: &[(&str, &str, &str)]) {
        let board = self.board();
        assert!(
            board["meta"]["model"]["behind"] != json!(true)
                && board["warnings"].as_array().is_none_or(|w| w.iter().all(|w| {
                    !w.as_str().unwrap_or("").contains("behind")
                })),
            "{step}: the board answered from a model behind the record: {:#}",
            board["meta"]["model"]
        );
        let items = board["mentis"]["items"].as_array().unwrap();
        let work = self.work();
        let listed = work["items"].as_array().unwrap();
        for (id, state, group) in want {
            let on_board = items
                .iter()
                .find(|i| i["expectation"] == *id)
                .unwrap_or_else(|| {
                    panic!(
                        "{step}: {id} is not on the board; it shows {:?}",
                        items.iter().map(|i| (&i["expectation"], &i["state"])).collect::<Vec<_>>()
                    )
                });
            assert_eq!(
                (on_board["state"].as_str(), on_board["group"].as_str()),
                (Some(*state), Some(*group)),
                "{step}: {id} on the board: {}",
                on_board["status_words"]
            );
            assert_eq!(
                on_board["conversation"]["id"].as_str().or(on_board["origin"]["conversation"].as_str()),
                Some(self.conversation.as_str()),
                "{step}: {id} is on the board under its Conversation"
            );
            let in_list = listed
                .iter()
                .find(|i| i["expectation"] == *id)
                .unwrap_or_else(|| panic!("{step}: {id} is not in /api/work"));
            assert_eq!(in_list["state"].as_str(), Some(*state), "{step}: {id} in /api/work");
            if *state == "running" {
                assert!(
                    in_list["executions"]["running"].as_i64() >= Some(1),
                    "{step}: {id}'s live run is counted running: {}",
                    in_list["executions"]
                );
            }
            let drawer = self
                .detail(id)
                .unwrap_or_else(|| panic!("{step}: /api/work/{id} is not answered (404)"));
            assert_eq!(drawer["state"].as_str(), Some(*state), "{step}: /api/work/{id}");
        }
    }
}

impl Drop for Chain {
    fn drop(&mut self) {
        if let (Some(writer), Some(task)) = (self.writer.take(), self.task.take()) {
            drop(writer);
            task.join();
        }
    }
}

#[test]
fn a_two_level_delegation_chain_reads_as_it_moves_at_every_step() {
    chain(Chain::new("two-level", true));
}

/// The same chain where no handle's liveness names the runs, only the front's held runs report
/// them running: a live child is still Running, never "started-no-end".
#[test]
fn a_run_held_and_reported_running_is_running_whatever_its_handle_says() {
    chain(Chain::new("by-run", false));
}

fn chain(mut c: Chain) {
    let owner = c.owner.clone();
    let (caretaker, magnet, dewey) = ("ent-caretaker", "ent-magnet", "ent-dewey");

    // the owner asks; the Caretaker runs
    let root = c.request(&owner, caretaker, None, "Create me a magnet");
    let a = c.start(caretaker, &root);
    c.expect("owner's request running", &[(&root, "running", "in_flight")]);

    // the Caretaker delegates to Magnet-Caretaker and ends its run, waiting on the child
    let mid = c.delegate(caretaker, magnet, &root, &a, "Create the Magnet");
    c.end(caretaker, &a);
    let b = c.start(magnet, &mid);
    c.expect(
        "first-level child running, parent waiting",
        &[(&mid, "running", "in_flight"), (&root, "waiting-on-child", "in_flight")],
    );

    // Magnet-Caretaker delegates to Dewey (the leaf), and its run ends while Dewey runs
    let leaf = c.delegate(magnet, dewey, &mid, &b, "Drive the UI");
    let d = c.start(dewey, &leaf);
    c.expect(
        "leaf delegated child running while its parent's run is still live",
        &[(&leaf, "running", "in_flight"), (&mid, "running", "in_flight")],
    );
    // Magnet-Caretaker's run ends while Dewey runs: it waits on its child. Its own return is what
    // the Caretaker waited for, so the Caretaker is resumed now -- as on TEST, where Caretaker's
    // second run began at 16:50:25 while Dewey still ran until 16:51:14
    c.end(magnet, &b);
    c.expect(
        "leaf running, its parent waiting on it",
        &[(&leaf, "running", "in_flight"), (&mid, "waiting-on-child", "in_flight")],
    );
    let a2 = c.start(caretaker, &root);
    // the resumed parent's brief lists work in its own right (`work.is_trunk`), as before:
    // never the leaf delegated request, an Operations Work item that is its parent's to carry
    // (ops-delegated review B1); Magnet-Caretaker's request delegated work of its own, so it is
    let briefed = c.briefed(caretaker, &root);
    assert_eq!(briefed, vec![root.clone(), mid.clone()], "leaf {leaf}");
    c.expect(
        "the owner's request resumed while the leaf still runs",
        &[
            (&root, "running", "in_flight"),
            (&mid, "waiting-on-child", "in_flight"),
            (&leaf, "running", "in_flight"),
        ],
    );
    c.end(caretaker, &a2);

    // Dewey returns; Magnet-Caretaker is resumed
    c.end(dewey, &d);
    let b2 = c.start(magnet, &mid);
    c.expect(
        "leaf returned, its parent resumed and running",
        &[(&leaf, "returned", "returned"), (&mid, "running", "in_flight")],
    );

    // Magnet-Caretaker returns; the Caretaker is resumed again
    c.end(magnet, &b2);
    let a3 = c.start(caretaker, &root);
    c.expect(
        "first-level child returned, the owner's request running again",
        &[
            (&mid, "returned", "returned"),
            (&root, "running", "in_flight"),
            (&leaf, "returned", "returned"),
        ],
    );
    c.end(caretaker, &a3);
    c.expect("all returned", &[(&root, "returned", "returned")]);
}

/// Repositories that are slow to answer: every item's stage asked git, and asking it again takes
/// `PER_ITEM` an item, as TEST's update passes did (52-72 s each, nothing projected, while agents
/// ran). Everything else is the server's own projector.
struct SlowGit(Arc<dyn mentis_ops::current_work::items::Projector>);

const PER_ITEM: std::time::Duration = std::time::Duration::from_millis(100);

impl mentis_ops::current_work::items::Projector for SlowGit {
    fn project(
        &self,
        scope: &mut dyn mentis_record::ReadScope,
        trunks: &[Arc<mentis_ops::acts::Act>],
        now: f64,
        relations: &Arc<mentis_ops::current_work::relations::Relations>,
    ) -> Result<Vec<mentis_ops::current_work::items::Projected>, mentis_ops::OpError> {
        use mentis_ops::current_work::items::{GitAsked, GitQuestion};
        let mut got = self.0.project(scope, trunks, now, relations)?;
        for p in &mut got {
            p.git = vec![GitAsked {
                question: GitQuestion::Tip { repo: "repo".into(), rev: p.id.clone() },
                said: "abc".into(),
            }];
        }
        Ok(got)
    }
    fn thread_above(
        &self,
        scope: &mut dyn mentis_record::ReadScope,
        turn: &str,
    ) -> Result<Vec<String>, mentis_ops::OpError> {
        self.0.thread_above(scope, turn)
    }
    fn root_of(
        &self,
        scope: &mut dyn mentis_record::ReadScope,
        id: &str,
    ) -> Result<String, mentis_ops::OpError> {
        self.0.root_of(scope, id)
    }
    fn detail(
        &self,
        scope: &mut dyn mentis_record::ReadScope,
        trunk: &Arc<mentis_ops::acts::Act>,
        now: f64,
        relations: &Arc<mentis_ops::current_work::relations::Relations>,
    ) -> Result<Py, String> {
        self.0.detail(scope, trunk, now, relations)
    }
    fn observation(&self) -> Option<(String, std::collections::HashSet<String>)> {
        self.0.observation()
    }
    fn git_moved(&self, asked: &[Arc<mentis_ops::current_work::items::Projected>]) -> Vec<String> {
        std::thread::sleep(PER_ITEM * asked.len() as u32);
        Vec::new()
    }
    fn git_moved_within(
        &self,
        asked: &[Arc<mentis_ops::current_work::items::Projected>],
        most: std::time::Duration,
    ) -> (Vec<String>, usize) {
        let began = std::time::Instant::now();
        let mut n = 0;
        for _ in asked {
            if n > 0 && began.elapsed() >= most {
                break;
            }
            std::thread::sleep(PER_ITEM);
            n += 1;
        }
        (Vec::new(), n)
    }
}

/// While a round asking git again is under way, a request recorded is on the board at once: the
/// pass that reads it asks git for at most `GIT_PASS_MOST`, and the round goes on in the passes
/// after until every item has been asked.
#[test]
fn the_record_is_never_held_behind_a_slow_round_of_git() {
    let mut c = Chain::new("slow-git", true);
    let owner = c.owner.clone();
    let inner = c.ctx.current_work.projector().unwrap();
    c.ctx.current_work.set_projector(Arc::new(SlowGit(inner)));
    let mut asked = Vec::new();
    for i in 0..40 {
        asked.push(c.request(&owner, "ent-caretaker", None, &format!("work {i}")));
    }
    // requests nothing has run for are not on the board's window; /api/work lists them, from
    // the same kept model
    assert_eq!(c.work()["counts"]["all"], 40);
    // a round is due: asking all 40 again takes 4 s
    c.ctx.current_work.git_overdue();
    let late = c.request(&owner, "ent-caretaker", None, "recorded during the round");
    let began = std::time::Instant::now();
    let work = c.work();
    let took = began.elapsed();
    assert!(
        work["items"].as_array().unwrap().iter().any(|i| i["expectation"] == late),
        "the request recorded is listed"
    );
    assert!(
        took < std::time::Duration::from_millis(1500),
        "/api/work waited {took:?} behind git (40 items x {PER_ITEM:?})"
    );
    let board = c.board();
    assert!(board["meta"]["model"]["behind"] != json!(true), "{:#}", board["meta"]["model"]);
    // the round is said where the lag is said, and in the Board's notes (review N4, R2-N1)
    let left = board["meta"]["model"]["git_items_left"].as_u64().unwrap_or(0);
    assert!(left > 0, "{:#}", board["meta"]["model"]);
    let notes = board["meta"]["warnings"].as_array().unwrap();
    assert!(
        notes.iter().any(|w| w.as_str().is_some_and(|w| w.starts_with(&format!(
            "Merges and deploys are still being checked for {left} Work items"
        )))),
        "{notes:?}"
    );
    let stats = c.ctx.current_work.stats();
    assert!(stats.git_left > 0, "the round goes on after the pass: {stats:?}");
    assert!(stats.git_time_max < std::time::Duration::from_millis(600), "{stats:?}");
    // the round finishes over the passes after, and every item is asked
    for _ in 0..40 {
        if c.ctx.current_work.stats().git_left == 0 {
            break;
        }
        c.ctx.current_work.refresh(&*c.ctx.record).unwrap();
    }
    assert_eq!(c.ctx.current_work.stats().git_left, 0, "the round ended");
}

/// One owner decision asked under the leaf of a delegation chain counts once in the board's
/// `needs_you`, and is linked to the Work it was asked under (review N2): the leaf, the request
/// that delegated it and the owner's request each hold it in their trees.
#[test]
fn one_decision_under_a_delegated_request_counts_once() {
    let mut c = Chain::new("one-decision", true);
    let owner = c.owner.clone();
    let (caretaker, magnet, dewey) = ("ent-caretaker", "ent-magnet", "ent-dewey");
    let root = c.request(&owner, caretaker, None, "Create me a magnet");
    let a = c.start(caretaker, &root);
    let mid = c.delegate(caretaker, magnet, &root, &a, "Create the Magnet");
    c.end(caretaker, &a);
    let b = c.start(magnet, &mid);
    let leaf = c.delegate(magnet, dewey, &mid, &b, "Drive the UI");
    c.end(magnet, &b);
    let d = c.start(dewey, &leaf);
    // Dewey asks the owner, under its own request, and its run ends waiting on the answer
    let id = c.id("opr");
    let turn = c.id("ent-turn");
    let decision = c.act(ActRecord {
        id,
        actor: dewey.into(),
        act: "expectation-recorded".into(),
        turn: Some(turn),
        caused_by: Some(leaf.clone()),
        about: Some(Py::List(vec![Py::str(&owner)])),
        detail: Some(
            pyjson::loads(
                &json!({"expects": "decision", "question": "Which URL is the live Mentis?",
                        "request": "Which URL is the live Mentis?"})
                .to_string(),
            )
            .unwrap(),
        ),
        ..ActRecord::default()
    });
    c.end(dewey, &d);
    let board = c.board();
    let items = board["mentis"]["items"].as_array().unwrap();
    let needs: Vec<_> = items
        .iter()
        .filter(|i| i["group"] == "needs_you")
        .map(|i| i["expectation"].as_str().unwrap())
        .collect();
    assert!(needs.contains(&leaf.as_str()), "{needs:?}");
    assert_eq!(
        board["mentis"]["native_counts"]["needs_you"],
        json!(1),
        "one decision ({decision}) under {needs:?}"
    );
    // shown on every card whose tree holds it, each naming the Work it was asked under: the
    // leaf (review R2-N2) -- no card says needs_you without the question
    for id in [&root, &mid, &leaf] {
        let card = items.iter().find(|i| i["expectation"] == *id).unwrap();
        let open: Vec<_> = card["open_decisions"]
            .as_array()
            .unwrap_or_else(|| panic!("{id}: no open_decisions: {card:#}"))
            .iter()
            .filter(|d| d["expectation"] == decision)
            .collect();
        assert_eq!(open.len(), 1, "{id}: {card:#}");
        assert_eq!(open[0]["asked_under"], json!(leaf), "{id}");
        assert!(open[0]["question"].as_str().is_some_and(|q| q.contains("live Mentis")), "{id}");
    }
    // Needs You hygiene links it to the Work it was asked under
    let rows: Vec<&Value> = board["mentis"]["needs_you_hygiene"]["buckets"]
        .as_object()
        .into_iter()
        .flat_map(|b| b.values())
        .flat_map(|rows| rows.as_array().into_iter().flatten())
        .filter(|r| r["key"] == decision || r["expectation"] == decision)
        .collect();
    assert!(!rows.is_empty(), "{:#}", board["mentis"]["needs_you_hygiene"]);
    for r in rows {
        assert_eq!(r["work_expectation"], json!(leaf), "{r:#}");
    }
}

/// The server's own `KeptItems::git_moved_within` (review N7), on this repository: it asks at
/// least one item however small the bound, stops once the bound has passed, asks every item
/// with no bound, and names as moved exactly the items git now answers otherwise.
#[test]
fn the_servers_git_asking_keeps_its_bound_and_its_answers() {
    use mentis_ops::current_work::items::{GitAsked, GitQuestion, Projected, Projector};
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..");
    let repo = repo.to_string_lossy().into_owned();
    // HEAD as the repository's files say it now (no git process)
    let mentis_server::git_read::Answer::Is(head) = mentis_server::git_read::tip(&repo, "HEAD")
    else {
        panic!("this repository's HEAD could not be read");
    };
    let item = |id: &str, said: &str| {
        Arc::new(Projected {
            id: id.into(),
            item: Ok(Py::None),
            under: Default::default(),
            due: None,
            moves: false,
            git: vec![GitAsked {
                question: GitQuestion::Tip { repo: repo.clone(), rev: "HEAD".into() },
                said: said.into(),
            }],
            scope: Vec::new(),
        })
    };
    // what git said, in `git_read`'s words: its answer, debug-printed
    let said = format!("{:?}", mentis_server::git_read::Answer::Is(head.clone()));
    let asked = vec![
        item("still", &said),
        item("moved", r#"Is("0000000000000000000000000000000000000000")"#),
        item("still-2", &said),
    ];
    let kept = mentis_server::work_items::KeptItems::new(fresh("git-bound"));
    let (moved, n) = kept.git_moved_within(&asked, std::time::Duration::MAX);
    assert_eq!((moved, n), (vec!["moved".to_owned()], 3));
    let (moved, n) = kept.git_moved_within(&asked, std::time::Duration::ZERO);
    assert_eq!((moved, n), (Vec::<String>::new(), 1), "one asked, however small the bound");
    assert_eq!(kept.git_moved(&asked), vec!["moved".to_owned()]);
}

/// The agent op `work_overview` lists what the brief lists (`work.is_trunk`), in the Rust door
/// (review R2-B1): a parent's overview does not list the leaves it delegated, and they take no
/// place under its limit; Operations (`/api/work`) lists them as Work items.
#[test]
fn an_agents_work_overview_lists_only_work_of_its_own() {
    let mut c = Chain::new("agent-overview", true);
    let owner = c.owner.clone();
    let root = c.request(&owner, "ent-caretaker", None, "Create me a magnet");
    let a = c.start("ent-caretaker", &root);
    let leaves: Vec<String> = (0..3)
        .map(|n| c.delegate("ent-caretaker", "ent-dewey", &root, &a, &format!("part {n}")))
        .collect();
    let listed: Vec<String> = c.work()["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["expectation"].as_str().unwrap().to_owned())
        .collect();
    assert!(leaves.iter().all(|l| listed.contains(l)), "Operations lists them: {listed:?}");
    let mut args = serde_json::Map::new();
    args.insert("conversation".into(), json!(c.conversation));
    args.insert("limit".into(), json!(1));
    let got = match mentis_server::work_overview_op::read(
        &args,
        &*c.ctx.record,
        &c.ctx.current_work,
        &c.root,
    ) {
        mentis_server::worker_reads::Read::Body(body) => {
            serde_json::from_slice::<Value>(&body).unwrap()
        }
        _ => panic!("work_overview not answered natively"),
    };
    let ids: Vec<&str> = got["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["expectation"].as_str().unwrap())
        .collect();
    assert_eq!(ids, [root.as_str()], "{got:#}");
    assert_eq!((got["omitted"].clone(), got["outstanding_count"].clone()), (json!(0), json!(1)));
    assert_eq!(got["counts"]["all"], json!(1));
    assert_eq!(c.briefed("ent-caretaker", &root), vec![root.clone()]);
}

/// What `/api/work` and the brief name as recorded since a model behind the record
/// (`brief_op::new_requests`, review R2-N4/N5): Operations names a delegated request recorded
/// since, as it will list it; the brief names only work in its own right.
#[test]
fn requests_recorded_since_are_named_by_whom_they_are_listed_for() {
    use mentis_server::brief_op::{Listed, new_requests};
    let mut c = Chain::new("recorded-since", true);
    let owner = c.owner.clone();
    let root = c.request(&owner, "ent-caretaker", None, "Create me a magnet");
    let a = c.start("ent-caretaker", &root);
    c.work();
    let (cursor, trunks, held) = c
        .ctx
        .current_work
        .with(|m| m.map(|m| (m.cursor, m.trunks.clone(), m.trunks.ids())))
        .unwrap();
    // recorded after the model's cursor, not yet read by it
    let other = c.request(&owner, "ent-caretaker", None, "Another ask");
    let child = c.delegate("ent-caretaker", "ent-dewey", &root, &a, "Drive the UI");
    let named = |listed| -> Vec<String> {
        let mut scope = c.ctx.record.read_scope(mentis_record::ReadClass::Foreground).unwrap();
        new_requests(
            scope.as_mut(),
            cursor,
            trunks.clone(),
            &held,
            Some(&c.conversation),
            listed,
        )
        .unwrap()
        .unwrap()
        .into_iter()
        .map(|a| a.id)
        .collect()
    };
    assert_eq!(named(Listed::Operations), vec![other.clone(), child.clone()]);
    assert_eq!(named(Listed::OwnRight), vec![other]);
}

/// The items `refresh` projects again when only what is observed of runs moves (a run's event,
/// nothing written), and the kept model against a rebuild.
fn observed_only_pass(c: &Chain, run: &(String, String), n: u64) -> u64 {
    let kept = &c.ctx.current_work;
    let was = kept.stats().projected;
    c.runs.update_at(
        &format!("sess-{}", run.0),
        &json!({"sessionUpdate": "tool_call", "toolCallId": format!("t-more-{n}"),
                "title": "Terminal", "status": "pending"}),
        c.at + n as f64 / 8.0,
    );
    assert_ne!(
        c.ctx.current_work.with(|m| m.expect("built").observed.clone()),
        kept.projector().and_then(|p| p.observation()),
        "what is observed of runs moved"
    );
    kept.refresh(&*c.ctx.record).unwrap();
    kept.stats().projected - was
}

/// At this step: the items that move with what is observed of runs are exactly `want`, a run
/// event projects again exactly those (no held execution came or went), and what is kept is what
/// a rebuild holds.
fn step(c: &Chain, name: &str, want: &[&String], event: Option<(&(String, String), u64)>) {
    let kept = &c.ctx.current_work;
    kept.refresh(&*c.ctx.record).unwrap();
    let mut got = kept.with(|m| m.expect("built").items.moving());
    got.sort();
    let mut want: Vec<String> = want.iter().map(|w| (*w).clone()).collect();
    want.sort();
    assert_eq!(got, want, "{name}: the items that move with what is observed of runs");
    if let Some((run, n)) = event {
        assert_eq!(
            observed_only_pass(c, run, n),
            want.len() as u64,
            "{name}: a run event projects again exactly the moving items"
        );
    }
    assert_eq!(
        kept.reconcile(&*c.ctx.record).unwrap(),
        Vec::<String>::new(),
        "{name}: what was kept differs from a rebuild"
    );
}

fn claimed_and_met(c: &mut Chain, carrier: &str, work: &str, run: &(String, String)) {
    for act in ["outcome-claimed", "expectation-met"] {
        let id = c.id("opr");
        c.act(ActRecord {
            id,
            actor: carrier.into(),
            act: act.into(),
            execution: Some(run.1.clone()),
            caused_by: Some(work.to_owned()),
            about: Some(Py::List(vec![Py::str(work)])),
            detail: Some(pyjson::dict([("claimed_by", Py::str(&run.1))])),
            ..ActRecord::default()
        });
    }
}

/// ONLY ITEMS WITH A RUN THE RECORD HAS NOT ENDED, IN THEIR OWN TREE, MOVE WITH WHAT IS OBSERVED OF
/// RUNS (ops-model-lag, 2026-12-08). Met work asks the review verdicts' index whether a verdict
/// verifies it; that index reads a delegated review's parent's acts, its runs among them. Those
/// runs once made every met item "moving": half of TEST's items, all projected again at each run
/// event while agents worked (80 s passes, the board 60 changes behind) -- first because the
/// runs' ends were never read, then (review F1) whenever reviewed work ran again. At every step
/// here the moving items are exactly those whose own tree holds an open run, a run event projects
/// exactly those again, and what is kept is what a rebuild holds.
#[test]
fn a_run_event_projects_again_only_the_items_whose_runs_are_open() {
    let mut c = Chain::new("open-runs", true);
    let owner = c.owner.clone();
    let (caretaker, magnet, dewey, reviewer) =
        ("ent-caretaker", "ent-magnet", "ent-dewey", "ent-reviewer");
    c.ctx.current_work.refresh(&*c.ctx.record).unwrap();

    // reviewed work: it runs, delegates its review and ends; the reviewer returns a verdict
    let work = c.request(&owner, caretaker, None, "Build the thing");
    let w = c.start(caretaker, &work);
    let review = c.delegate(caretaker, reviewer, &work, &w, "Review the thing");
    claimed_and_met(&mut c, caretaker, &work, &w);
    c.end(caretaker, &w);
    let r = c.start(reviewer, &review);
    let id = c.id("opr");
    c.act(ActRecord {
        id,
        actor: reviewer.into(),
        act: "review-verdict".into(),
        execution: Some(r.1.clone()),
        caused_by: Some(review.clone()),
        about: Some(Py::List(vec![Py::str(&review)])),
        detail: Some(pyjson::dict([("verdict", Py::str("pass"))])),
        ..ActRecord::default()
    });
    c.end(reviewer, &r);
    // other work, met: each asks the verdicts' index whether a verdict verifies it
    let mut others = Vec::new();
    for n in 0..3 {
        let other = c.request(&owner, dewey, None, &format!("Other work {n}"));
        let o = c.start(dewey, &other);
        claimed_and_met(&mut c, dewey, &other, &o);
        c.end(dewey, &o);
        others.push(other);
    }
    step(&c, "reviewed and met work, every run ended", &[], None);

    // the reviewed work runs again (the Caretaker resumed): it alone moves -- not its delegated
    // review, which reads only the delegations, carrier and follow-ups under its parent
    // (`Rec::delegations_of`, `Rec::kinds_under`), nor the met work that asked the verdicts'
    // index (review F1, round 3 prep)
    let w2 = c.start(caretaker, &work);
    step(&c, "reviewed work running again", &[&work], Some((&w2, 1)));
    c.end(caretaker, &w2);
    step(&c, "reviewed work ended again", &[], None);

    // a delegation chain: what moves is each open run's request and the requests above it, whose
    // trees hold it -- never the requests it delegated, which read only the delegations, carrier
    // and follow-ups of the requests above them
    let root = c.request(&owner, caretaker, None, "Create me a magnet");
    let a = c.start(caretaker, &root);
    step(&c, "owner's request running", &[&root], Some((&a, 2)));

    let mid = c.delegate(caretaker, magnet, &root, &a, "Create the Magnet");
    c.end(caretaker, &a);
    let b = c.start(magnet, &mid);
    step(&c, "first-level child running", &[&root, &mid], Some((&b, 3)));

    let leaf = c.delegate(magnet, dewey, &mid, &b, "Drive the UI");
    let d = c.start(dewey, &leaf);
    c.end(magnet, &b);
    let a2 = c.start(caretaker, &root);
    step(
        &c,
        "leaf running, the owner's request resumed",
        &[&root, &mid, &leaf],
        Some((&d, 4)),
    );

    c.end(caretaker, &a2);
    c.end(dewey, &d);
    let b2 = c.start(magnet, &mid);
    step(&c, "leaf returned, its parent resumed", &[&root, &mid], Some((&b2, 5)));
    claimed_and_met(&mut c, magnet, &mid, &b2);
    c.end(magnet, &b2);
    let a3 = c.start(caretaker, &root);
    step(&c, "the owner's request resumed last", &[&root], Some((&a3, 6)));
    claimed_and_met(&mut c, caretaker, &root, &a3);
    c.end(caretaker, &a3);
    step(&c, "every run ended", &[], None);

    // A VERDICT WRITTEN LATER projects again exactly the work it could verify (`verdict-for:`)
    // and what its own ids reach -- its review -- never the other met work that asks the verdicts'
    // index; whether its review was delegated under the work or declares the work it reviews from
    // elsewhere (never under-counted). Where the record can't say what it could verify, every
    // work that asks is projected again. What is kept stays what a rebuild holds
    let verdict = |c: &mut Chain, on: &str, run: &(String, String), word: &str| {
        let id = c.id("opr");
        c.act(ActRecord {
            id,
            actor: reviewer.into(),
            act: "review-verdict".into(),
            execution: Some(run.1.clone()),
            caused_by: Some(on.to_owned()),
            about: Some(Py::List(vec![Py::str(on)])),
            detail: Some(pyjson::dict([("verdict", Py::str(word))])),
            ..ActRecord::default()
        });
    };
    let r2 = c.start(reviewer, &review);
    step(&c, "a later review run", &[&work, &review], None);
    verdict(&mut c, &review, &r2, "fail");
    assert_eq!(
        reprojected(&c),
        sorted(&[&work, &review]),
        "a later verdict on the delegated review"
    );
    c.end(reviewer, &r2);
    step(&c, "a later verdict on the delegated review", &[], None);
    let elsewhere = c.id("opr");
    let turn = c.id("ent-turn");
    c.act(ActRecord {
        id: elsewhere.clone(),
        actor: owner.clone(),
        act: "expectation-recorded".into(),
        turn: Some(turn),
        about: Some(Py::List(vec![Py::str(reviewer)])),
        detail: Some(
            pyjson::loads(
                &json!({"expects": "result", "request": "Review the thing again",
                        "repository": {"review_of": work}})
                .to_string(),
            )
            .unwrap(),
        ),
        ..ActRecord::default()
    });
    let r3 = c.start(reviewer, &elsewhere);
    step(&c, "a review declared from elsewhere, running", &[&elsewhere], None);
    verdict(&mut c, &elsewhere, &r3, "pass");
    assert_eq!(reprojected(&c), sorted(&[&work, &elsewhere]), "its verdict");
    c.end(reviewer, &r3);
    step(&c, "its verdict", &[], None);

    // a request the record can't say what it reviews (its detail isn't an object)
    let odd = c.id("opr");
    let turn = c.id("ent-turn");
    c.act(ActRecord {
        id: odd.clone(),
        actor: owner.clone(),
        act: "expectation-recorded".into(),
        turn: Some(turn),
        about: Some(Py::List(vec![Py::str(reviewer)])),
        detail: Some(Py::List(vec![Py::str("not an object")])),
        ..ActRecord::default()
    });
    let r4 = c.start(reviewer, &odd);
    c.ctx.current_work.refresh(&*c.ctx.record).unwrap();
    verdict(&mut c, &odd, &r4, "pass");
    let mut every: Vec<&String> = vec![&work, &root, &mid, &odd];
    every.extend(others.iter());
    assert_eq!(reprojected(&c), sorted(&every), "a verdict whose work the record can't say");
    c.end(reviewer, &r4);
    c.ctx.current_work.refresh(&*c.ctx.record).unwrap();
    assert_eq!(
        c.ctx.current_work.reconcile(&*c.ctx.record).unwrap(),
        Vec::<String>::new(),
        "after a verdict whose work the record can't say"
    );
}

fn magnet_of() -> &'static str {
    "ent-magnet"
}

fn sorted(ids: &[&String]) -> Vec<String> {
    let mut out: Vec<String> = ids.iter().map(|i| (*i).clone()).collect();
    out.sort();
    out.dedup();
    out
}

/// The items the next refresh projects again: those whose kept projection it replaces.
fn reprojected(c: &Chain) -> Vec<String> {
    let kept = &c.ctx.current_work;
    let before: std::collections::HashMap<String, Arc<mentis_ops::current_work::items::Projected>> =
        kept.with(|m| {
            m.expect("built")
                .items
                .iter()
                .map(|(id, p)| (id.clone(), p.clone()))
                .collect()
        });
    kept.refresh(&*c.ctx.record).unwrap();
    let mut out: Vec<String> = kept.with(|m| {
        m.expect("built")
            .items
            .iter()
            .filter(|(id, p)| before.get(*id).is_none_or(|was| !Arc::ptr_eq(was, p)))
            .map(|(id, _)| id.clone())
            .collect()
    });
    out.sort();
    out
}

/// `n` pieces of work, each run, delegated for review, met, with the reviewer's verdict.
fn reviewed_and_met(c: &mut Chain, n: usize) -> Vec<String> {
    let owner = c.owner.clone();
    let mut works = Vec::new();
    for k in 0..n {
        let work = c.request(&owner, "ent-caretaker", None, &format!("Build part {k}"));
        let w = c.start("ent-caretaker", &work);
        let review = c.delegate("ent-caretaker", "ent-reviewer", &work, &w, "Review it");
        claimed_and_met(c, "ent-caretaker", &work, &w);
        c.end("ent-caretaker", &w);
        let r = c.start("ent-reviewer", &review);
        let id = c.id("opr");
        c.act(ActRecord {
            id,
            actor: "ent-reviewer".into(),
            act: "review-verdict".into(),
            execution: Some(r.1.clone()),
            caused_by: Some(review.clone()),
            about: Some(Py::List(vec![Py::str(&review)])),
            detail: Some(pyjson::dict([("verdict", Py::str("pass"))])),
            ..ActRecord::default()
        });
        c.end("ent-reviewer", &r);
        works.push(work);
    }
    works
}

/// SCALE: what a run event projects again does not grow with how much met and reviewed work the
/// Brain holds (ops-model-lag review 1, F3). With 2 and with 8 reviewed, met pieces of work, one
/// of them running again projects again the same items at each of its events: its own alone --
/// never its review, nor the other met work that asks the verdicts' index.
#[test]
fn a_run_event_projects_the_same_however_much_met_and_reviewed_work_there_is() {
    let mut counted = Vec::new();
    for n in [2, 8] {
        let mut c = Chain::new(&format!("scale-{n}"), true);
        c.ctx.current_work.refresh(&*c.ctx.record).unwrap();
        let works = reviewed_and_met(&mut c, n);
        step(&c, &format!("{n} reviewed and met, every run ended"), &[], None);
        let again = c.start("ent-caretaker", &works[0]);
        c.ctx.current_work.refresh(&*c.ctx.record).unwrap();
        let mut events = Vec::new();
        for e in 1..=3 {
            events.push(observed_only_pass(&c, &again, e));
        }
        counted.push((n, events));
        c.end("ent-caretaker", &again);
        step(&c, &format!("{n}: ended again"), &[], None);
    }
    assert_eq!(counted[0].1, counted[1].1, "projected again per run event, by n: {counted:?}");
    assert!(counted[0].1.iter().all(|k| *k == 1), "{counted:?}");
}

/// REVIEW ROUND 2: what kept projects again stays what a rebuild holds when a verdict's review
/// turns to one the record can't word (R2-F1), when a verdict is recorded before its request
/// (R2-F2), and when a delegation's `about` isn't a list (R2-F3) -- each re-projecting exactly the
/// items whose words can change.
#[test]
fn unwordable_verdicts_early_verdicts_and_odd_delegations_stay_a_rebuild() {
    let mut c = Chain::new("round2", true);
    let owner = c.owner.clone();
    let (caretaker, reviewer, dewey) = ("ent-caretaker", "ent-reviewer", "ent-dewey");
    c.ctx.current_work.refresh(&*c.ctx.record).unwrap();
    let work = c.request(&owner, caretaker, None, "Build the thing");
    let w = c.start(caretaker, &work);
    let review = c.delegate(caretaker, reviewer, &work, &w, "Review the thing");
    claimed_and_met(&mut c, caretaker, &work, &w);
    c.end(caretaker, &w);
    let r = c.start(reviewer, &review);
    let id = c.id("opr");
    c.act(ActRecord {
        id,
        actor: reviewer.into(),
        act: "review-verdict".into(),
        execution: Some(r.1.clone()),
        caused_by: Some(review.clone()),
        about: Some(Py::List(vec![Py::str(&review)])),
        detail: Some(pyjson::dict([("verdict", Py::str("pass"))])),
        ..ActRecord::default()
    });
    c.end(reviewer, &r);
    // for R2-F3 below: met work reviewed by a request delegated under ANOTHER request, which
    // declares the work it reviews; the work reads that review's Persona through the delegations
    // under the other request, and nothing else of it
    let work2 = c.request(&owner, caretaker, None, "Build the other thing");
    let w2 = c.start(caretaker, &work2);
    claimed_and_met(&mut c, caretaker, &work2, &w2);
    c.end(caretaker, &w2);
    let host = c.request(&owner, magnet_of(), None, "Coordinate the reviews");
    let h = c.start(magnet_of(), &host);
    let review2 = c.id("opr");
    let turn2 = c.id("ent-turn");
    c.act(ActRecord {
        id: review2.clone(),
        actor: magnet_of().into(),
        act: "expectation-recorded".into(),
        turn: Some(turn2),
        caused_by: Some(host.clone()),
        about: Some(Py::List(vec![Py::str(reviewer)])),
        detail: Some(
            pyjson::loads(
                &json!({"expects": "result", "request": "Review the other thing",
                        "repository": {"review_of": work2}})
                .to_string(),
            )
            .unwrap(),
        ),
        ..ActRecord::default()
    });
    let rr = c.start(reviewer, &review2);
    let id = c.id("opr");
    c.act(ActRecord {
        id,
        actor: reviewer.into(),
        act: "review-verdict".into(),
        execution: Some(rr.1.clone()),
        caused_by: Some(review2.clone()),
        about: Some(Py::List(vec![Py::str(&review2)])),
        detail: Some(pyjson::dict([("verdict", Py::str("pass"))])),
        ..ActRecord::default()
    });
    c.end(reviewer, &rr);
    c.end(magnet_of(), &h);
    let other = c.request(&owner, dewey, None, "Unrelated work");
    let o = c.start(dewey, &other);
    claimed_and_met(&mut c, dewey, &other, &o);
    c.end(dewey, &o);
    step(&c, "reviewed work and unrelated met work", &[], None);

    // R2-F1: a later delegation names the review with a Persona the record can't word. Only the
    // work it could verify (and the review) is worded otherwise; the unrelated met work is not
    let id = c.id("opr");
    c.act(ActRecord {
        id,
        actor: caretaker.into(),
        act: "work-delegated".into(),
        execution: Some(w.1.clone()),
        caused_by: Some(work.clone()),
        about: Some(Py::List(vec![Py::str(&review)])),
        detail: Some(pyjson::loads(&json!({"persona": {"odd": 1}}).to_string()).unwrap()),
        ..ActRecord::default()
    });
    assert_eq!(reprojected(&c), sorted(&[&work, &review]), "a review the record can't word");
    step(&c, "a review the record can't word", &[], None);

    // R2-F2: a verdict recorded before its request can't say what it verifies: every work that
    // asks is projected again, and again when the request is recorded
    let early = c.id("opr");
    let id = c.id("opr");
    c.act(ActRecord {
        id,
        actor: reviewer.into(),
        act: "review-verdict".into(),
        caused_by: Some(early.clone()),
        about: Some(Py::List(vec![Py::str(&early)])),
        detail: Some(pyjson::dict([("verdict", Py::str("pass"))])),
        ..ActRecord::default()
    });
    assert_eq!(
        reprojected(&c),
        sorted(&[&work, &work2, &other]),
        "a verdict before its request"
    );
    step(&c, "a verdict before its request", &[], None);
    let turn = c.id("ent-turn");
    c.act(ActRecord {
        id: early.clone(),
        actor: owner.clone(),
        act: "expectation-recorded".into(),
        turn: Some(turn),
        about: Some(Py::List(vec![Py::str(reviewer)])),
        detail: Some(
            pyjson::loads(
                &json!({"expects": "result", "request": "Review it after all",
                        "repository": {"review_of": other}})
                .to_string(),
            )
            .unwrap(),
        ),
        ..ActRecord::default()
    });
    // (the reviewed work is Python's to word since R2-F1's step -- its own review can't be worded
    // -- so it stops at that verdict and reads no further: nothing of the early one's moves it)
    assert_eq!(
        reprojected(&c),
        sorted(&[&work2, &other, &early]),
        "its request, recorded after it"
    );
    step(&c, "its request, recorded after it", &[], None);

    // R2-F3: a delegation under the other request whose `about` is not a list -- here an object,
    // which no id can be read from -- is placed by its parent (`about-odd:`) as well as by its
    // parent's own readers. What reads the delegations under it is worded as a rebuild words it:
    // the request and its review; the met work is not (a review that declares what it reviews
    // is a review whatever Persona it wears, so its Persona is not read)
    let id = c.id("opr");
    c.act(ActRecord {
        id,
        actor: caretaker.into(),
        act: "work-delegated".into(),
        execution: Some(h.1.clone()),
        caused_by: Some(host.clone()),
        about: Some(pyjson::dict([("child", Py::str(&review2))])),
        detail: Some(pyjson::dict([("persona", Py::None)])),
        ..ActRecord::default()
    });
    assert_eq!(
        reprojected(&c),
        sorted(&[&host, &review2]),
        "a delegation whose about isn't a list"
    );
    step(&c, "a delegation whose about isn't a list", &[], None);
}

/// A coordinator's family: the head delegated several requests (one of which delegated in turn),
/// they ran, returned and were met or left waiting; the head is resumed and runs.
fn coordinator_family(c: &mut Chain) -> (String, Vec<String>) {
    let owner = c.owner.clone();
    let head = c.request(&owner, "ent-caretaker", None, "Coordinate the release");
    let a = c.start("ent-caretaker", &head);
    let mut below = Vec::new();
    for (k, who) in ["ent-magnet", "ent-dewey", "ent-louie", "ent-huey"].iter().enumerate() {
        let child = c.delegate("ent-caretaker", who, &head, &a, &format!("Part {k}"));
        below.push(child);
    }
    c.end("ent-caretaker", &a);
    // the first two ran, returned and were met; the third delegated a grandchild that returned;
    // the fourth never started
    for k in 0..2 {
        let r = c.start(["ent-magnet", "ent-dewey"][k], &below[k].clone());
        claimed_and_met(c, ["ent-magnet", "ent-dewey"][k], &below[k].clone(), &r);
        c.end(["ent-magnet", "ent-dewey"][k], &r);
    }
    let l = c.start("ent-louie", &below[2].clone());
    let grand = c.delegate("ent-louie", "ent-huey", &below[2].clone(), &l, "A sub-part");
    c.end("ent-louie", &l);
    let g = c.start("ent-huey", &grand);
    c.end("ent-huey", &g);
    below.push(grand);
    // what else a coordinator's request gathers: it waits on the third part, the owner attaches
    // a follow-up, it is resumed, and its carrier claims part of the outcome
    let owner = c.owner.clone();
    for (actor, act, about, detail) in [
        ("ent-caretaker", "work-awaited", vec![below[2].clone()], json!({})),
        (owner.as_str(), "follow-up-attached", vec![], json!({"request": head})),
        ("mentis", "work-resumed", vec!["ent-caretaker".to_owned()], json!({"alone": [below[2]]})),
        ("ent-caretaker", "authority-granted", vec![], json!({"operations": ["coordinate"]})),
    ] {
        let id = c.id("opr");
        c.act(ActRecord {
            id,
            actor: actor.into(),
            act: act.into(),
            caused_by: Some(head.clone()),
            about: Some(Py::List(about.iter().map(Py::str).collect())),
            detail: Some(pyjson::loads(&detail.to_string()).unwrap()),
            ..ActRecord::default()
        });
    }
    (head, below)
}

/// REVIEW ROUND 3 PREP (R2-F4): a coordinator's run moves its own item and those whose words
/// read its runs -- not every request it delegated. On TEST the largest family (149 requests)
/// re-projected 140 items, 12-13 s, at each event of its head's run.
#[test]
fn a_coordinators_run_moves_only_what_reads_its_runs() {
    let mut c = Chain::new("coordinator", true);
    c.ctx.current_work.refresh(&*c.ctx.record).unwrap();
    let (head, below) = coordinator_family(&mut c);
    step(&c, "the family at rest", &[], None);
    let run = c.start("ent-caretaker", &head);
    step(&c, "the head resumed and running", &[&head], Some((&run, 1)));
    c.end("ent-caretaker", &run);
    step(&c, "the head's run ended", &[], None);

    // A CHILD'S RUN (R3-F1): its start and its end project again exactly the child and the head,
    // whose tree counts it -- not its siblings, nor the grandchild
    let fourth = below[3].clone();
    let r = c.start("ent-huey", &fourth);
    assert_eq!(reprojected(&c), sorted(&[&head, &fourth]), "a child's run started");
    step(&c, "a child running", &[&head, &fourth], Some((&r, 2)));
    c.end("ent-huey", &r);
    assert_eq!(reprojected(&c), sorted(&[&head, &fourth]), "a child's run ended");
    step(&c, "a child's run ended", &[], None);
    // and a grandchild's: the grandchild, its parent and the head
    let grand = below[4].clone();
    let g = c.start("ent-huey", &grand);
    assert_eq!(
        reprojected(&c),
        sorted(&[&head, &below[2], &grand]),
        "a grandchild's run started"
    );
    c.end("ent-huey", &g);
    step(&c, "a grandchild's run ended", &[], None);

    // AN AGENT'S DELEGATION UNDER THE HEAD (R3-F2): the head and the new request are projected
    // again (the head's tree holds it), never the requests already below, which read only the
    // owner's requests under the head
    let again_run = c.start("ent-caretaker", &head);
    c.ctx.current_work.refresh(&*c.ctx.record).unwrap();
    let fifth = c.delegate("ent-caretaker", "ent-dewey", &head, &again_run, "Part 5");
    assert_eq!(reprojected(&c), sorted(&[&head, &fifth]), "an agent's delegation under the head");
    c.end("ent-caretaker", &again_run);
    step(&c, "an agent's delegation under the head", &[], None);

    // NEVER UNDER-COUNTED: what the requests below DO read of the head still reaches them. The
    // owner's follow-up on the head is read down every line (`turns::follow_up_for`)...
    let owner = c.owner.clone();
    let follow = c.id("opr");
    c.act(ActRecord {
        id: follow.clone(),
        actor: owner.clone(),
        act: "expectation-recorded".into(),
        caused_by: Some(head.clone()),
        about: Some(Py::List(vec![Py::str("ent-caretaker")])),
        detail: Some(
            pyjson::loads(&json!({"expects": "result", "request": "And keep going",
                                  "follow_up": "unrestricted"}).to_string())
            .unwrap(),
        ),
        ..ActRecord::default()
    });
    let mut family: Vec<&String> = below.iter().collect();
    family.extend([&head, &fifth, &follow]);
    assert_eq!(reprojected(&c), sorted(&family), "a follow-up from the owner: the whole family");
    step(&c, "a follow-up from the owner", &[], None);
    // ...and who carries the head is read by the requests it delegated ("returned to")
    let id = c.id("opr");
    c.act(ActRecord {
        id,
        actor: owner.clone(),
        act: "expectation-assigned".into(),
        caused_by: Some(head.clone()),
        about: Some(Py::List(vec![Py::str("ent-magnet")])),
        ..ActRecord::default()
    });
    let mut direct: Vec<&String> = below[..4].iter().collect();
    direct.extend([&head, &fifth]);
    assert_eq!(
        reprojected(&c),
        sorted(&direct),
        "the head reassigned: it and the requests it delegated"
    );
    step(&c, "the head reassigned", &[], None);
    // ...and the owner's stop on the head: the head's own words change; nothing below it reads
    // the stop in its projection (`session_work::parked_over`, narrowed too, is not on that path)
    let id = c.id("opr");
    c.act(ActRecord {
        id,
        actor: owner.clone(),
        act: "work-parked".into(),
        caused_by: Some(head.clone()),
        about: Some(Py::List(vec![Py::str(&head)])),
        ..ActRecord::default()
    });
    assert_eq!(reprojected(&c), sorted(&[&head]), "the head parked by the owner");
    step(&c, "the head parked by the owner", &[], None);
}
