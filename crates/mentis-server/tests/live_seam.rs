//! The R4.1 live-field seam against real Python producers and a fixture Brain.
//!
//! This drives coherence and decoded-row behavior through live state held as a front holding MARS
//! holds it (M1): the real dispatcher's own word (`live_dispatch`), as the relay carries it, in the
//! front's `Runs`, and the public operation. The external test cannot construct the opaque read
//! token; `LiveSnapshotRead` mints it from the operation's real scope.

#[path = "../../mentis-rules/tests/support/mod.rs"]
mod support;

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use mentis_ops::expectation_states::{ExpectationState, ExpectationStates, ExpectationStatesArgs};
use mentis_ops::overlay::{
    LiveProjection, LiveProjectionResult, LiveSnapshotArgs, LiveSnapshotRead, LiveWorkers, OpenRun,
    Overlay,
};
use mentis_ops::{OpError, ReadOp, ReadRequest};
use mentis_record::{Brain, BrainOpener, Position, ReadClass, RecordReader};
use mentis_server::front::snapshot::Snapshots;
use mentis_server::live::Liveness;
use mentis_server::mars::runs::Runs;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

type Reader = <Brain as BrainOpener>::Reader;

fn script() -> PathBuf {
    support::repo_root()
        .join("crates")
        .join("mentis-server")
        .join("tests")
        .join("support")
        .join("live_seam_side.py")
}

struct Python {
    child: Child,
    to: ChildStdin,
    from: BufReader<ChildStdout>,
}

impl Python {
    fn start(brain: &Path) -> Self {
        let mut child = support::python()
            .arg(script())
            .arg("serve")
            .arg(brain)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("Python starts");
        let to = child.stdin.take().unwrap();
        let from = BufReader::new(child.stdout.take().unwrap());
        Self { child, to, from }
    }

    fn ask(&mut self, command: &str, mut args: Value) -> Value {
        args["command"] = json!(command);
        writeln!(self.to, "{args}").unwrap();
        self.to.flush().unwrap();
        let mut line = String::new();
        loop {
            line.clear();
            assert!(self.from.read_line(&mut line).unwrap() > 0, "Python ended");
            if let Some(answer) = line.strip_prefix("@@ ") {
                return serde_json::from_str(answer).unwrap();
            }
        }
    }

    /// What its dispatcher tells a front holding MARS, as `_mentis/live` carries it.
    fn dispatch(&mut self) -> String {
        self.ask("dispatch", json!({}))["text"]
            .as_str()
            .unwrap()
            .to_owned()
    }
}

fn live(
    reader: &Reader,
    overlay: Overlay,
    projection: LiveProjection,
) -> Result<LiveProjectionResult, OpError> {
    let asked = ReadRequest {
        args: LiveSnapshotArgs {
            overlay,
            projection,
        },
        cursor: None,
        limit: None,
        deadline: Instant::now() + Duration::from_secs(20),
    };
    let mut rows = mentis_ops::run(&LiveSnapshotRead, reader, ReadClass::Foreground, &asked)?.rows;
    Ok(rows.remove(0))
}

fn forwarded<T>(got: Result<T, OpError>) -> bool {
    matches!(got, Err(OpError::NotOwned { .. }))
}

fn counts(value: &Value) -> BTreeMap<String, usize> {
    value
        .as_object()
        .unwrap()
        .iter()
        .map(|(key, value)| (key.clone(), value.as_u64().unwrap() as usize))
        .collect()
}

/// What a front holding MARS holds of `python`'s live state: its dispatcher's own word
/// (`live_dispatch`) as the relay carries it, and `inst-going` asked of MARS, as the side marks it
/// running. Each overlay is marked with where `brain` stands just before its rows are copied.
fn held(python: &mut Python, brain: &Path) -> (Arc<Snapshots>, Arc<Runs>, Arc<Reader>) {
    let reader = Arc::new(Brain::open(brain).unwrap());
    let runs = Arc::new(Runs::new());
    runs.dispatch(1, &python.dispatch()).unwrap();
    runs.session_asked("inst-going");
    let snapshots = Arc::new(Snapshots::held(runs.clone(), reader.clone()));
    (snapshots, runs, reader)
}

/// What a read is given now.
fn overlay(snapshots: &Snapshots) -> Overlay {
    snapshots.overlay()
}

impl Drop for Python {
    fn drop(&mut self) {
        let _ = writeln!(self.to, "{}", json!({"command": "quit"}));
        let _ = self.child.wait();
    }
}

fn world(name: &str) -> (PathBuf, Python, Value, Reader) {
    let brain = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("{name}-{}", std::process::id()))
        .join("brain");
    support::seed(&brain);
    let mut python = Python::start(&brain);
    let built = python.ask("build", json!({}));
    let reader = Brain::open(&brain).unwrap();
    (brain, python, built, reader)
}

fn states_of(
    reader: &Reader,
    ids: &[String],
) -> Result<(Vec<ExpectationState>, Position), OpError> {
    let asked = ReadRequest {
        args: ExpectationStatesArgs { ids: ids.to_vec() },
        cursor: None,
        limit: None,
        deadline: Instant::now() + Duration::from_secs(20),
    };
    let got = mentis_ops::run(&ExpectationStates, reader, ReadClass::Foreground, &asked)?;
    Ok((got.rows, got.as_of))
}

fn id_of(built: &Value, name: &str) -> String {
    built["ids"][name].as_str().unwrap().to_owned()
}

fn names(built: &Value) -> Vec<String> {
    built["ids"]
        .as_object()
        .unwrap()
        .keys()
        .filter(|name| *name != "not an expectation")
        .cloned()
        .collect()
}

fn without_live(mut value: Value) -> Value {
    let map = value.as_object_mut().unwrap();
    map.remove("live_execution");
    map.remove("durable_open");
    value
}

#[test]
fn every_state_reads_as_python_s_at_full_width_before_the_live_overlay() {
    let (_brain, mut python, built, reader) = world("states");
    let answers = python.ask("states", json!({}));
    let names = names(&built);
    let ids: Vec<String> = names.iter().map(|name| id_of(&built, name)).collect();
    let (rows, _) = states_of(&reader, &ids).unwrap();
    assert_eq!(rows.len(), ids.len());

    for (name, row) in names.iter().zip(&rows) {
        let want = &answers[name];
        let got: Value = serde_json::from_str(&serde_json::to_string(row).unwrap()).unwrap();
        assert_eq!(
            without_live(got.clone()),
            without_live(want["state"].clone()),
            "{name}"
        );
        assert_eq!(
            got["durable_open"], want["durable"]["live_execution"],
            "{name}: the durable half, before any live overlay"
        );
    }

    let of = |name: &str| rows[names.iter().position(|n| n == name).unwrap()].clone();
    assert!(of("input").response_present);
    assert!(!of("input with nothing yet").response_present);
    assert!(of("question on no post").turn.is_none());
    assert!(of("question attached later").turn.is_some());
    assert_eq!(of("reassigned").assigned.history.len(), 3);
    assert!(of("unassigned").unassigned);
    assert!(of("delegated").satisfied_by.is_empty(), "the child's own");
}

#[test]
fn every_state_merges_to_python_s_real_raw_value_and_boolean() {
    let (brain, mut python, built, reader) = world("state-merge");
    let answers = python.ask("states", json!({}));
    let (snapshots, _, _) = held(&mut python, &brain);
    let overlay = overlay(&snapshots);
    let mut shapes = (0, 0, 0);
    for name in names(&built) {
        let expectation = id_of(&built, &name);
        let refs = live(
            &reader,
            overlay.clone(),
            LiveProjection::ExecutionRefs {
                expectation: expectation.clone(),
            },
        )
        .unwrap();
        let boolean = live(
            &reader,
            overlay.clone(),
            LiveProjection::ExecutionBool { expectation },
        )
        .unwrap();
        let LiveProjectionResult::Refs(refs) = refs else {
            panic!("refs")
        };
        let LiveProjectionResult::Bool(boolean) = boolean else {
            panic!("bool")
        };
        assert_eq!(
            json!(refs),
            answers[&name]["state"]["live_execution"],
            "{name}"
        );
        assert_eq!(json!(boolean), answers[&name]["view"], "{name}");
        let durable = answers[&name]["durable"]["live_execution"]
            .as_array()
            .unwrap()
            .len();
        match (durable, refs.len()) {
            (1, 2) => shapes.0 += 1,
            (0, 1) => shapes.1 += 1,
            (1, 1) => shapes.2 += 1,
            _ => {}
        }
    }
    assert!(shapes.0 >= 1, "two-reference case");
    assert!(shapes.1 >= 2, "overlay-only cases");
    assert!(shapes.2 >= 2, "durable-only cases");
}

#[test]
fn a_moved_record_with_an_unchanged_real_overlay_does_not_forward() {
    let (brain, mut python, built, _reader) = world("moved");
    let (snapshots, _, reader) = held(&mut python, &brain);
    let overlay = overlay(&snapshots);
    let durable = counts(&python.ask("conversation-counts", json!({})));
    python.ask("post", json!({}));
    assert_eq!(
        live(
            &reader,
            overlay.clone(),
            LiveProjection::ConversationCounts(durable.clone())
        ),
        Ok(LiveProjectionResult::ConversationCounts(durable))
    );
    assert_eq!(
        live(
            &reader,
            overlay,
            LiveProjection::ExecutionBool {
                expectation: id_of(&built, "plain"),
            },
        ),
        Ok(LiveProjectionResult::Bool(false))
    );
}

/// The position is sampled before the rows are copied, so a durable end landing after an overlay
/// was given is past its marker, and the read it changes forwards.
#[test]
fn a_durable_end_landing_after_the_overlay_was_given_forwards() {
    let (brain, mut python, _built, _reader) = world("in-flight");
    let run = python.ask("expect-running", json!({"name": "flight"}));
    let (snapshots, _, reader) = held(&mut python, &brain);
    let overlay = overlay(&snapshots);
    let expectation: String = run["expectation"].as_str().unwrap().into();
    assert_eq!(
        live(
            &reader,
            overlay.clone(),
            LiveProjection::ExecutionBool {
                expectation: expectation.clone(),
            },
        ),
        Ok(LiveProjectionResult::Bool(true)),
        "before the end, answered"
    );
    python.ask("end-durably", run);
    assert!(forwarded(live(
        &reader,
        overlay,
        LiveProjection::ExecutionBool { expectation },
    )));
}

#[test]
fn the_window_before_a_durable_end_and_its_correcting_reread() {
    let (brain, mut python, _built, _reader) = world("window");
    let run = python.ask("expect-running", json!({"name": "window"}));
    // The dispatcher's word that holds the newly-opened run.
    let (snapshots, runs, reader) = held(&mut python, &brain);
    let held_overlay = overlay(&snapshots);
    let before = counts(&python.ask("conversation-counts", json!({})));
    python.ask("end-handle", run.clone());
    let after_handle = counts(&python.ask("conversation-counts", json!({})));
    assert_ne!(before, after_handle);
    assert_eq!(
        live(
            &reader,
            held_overlay.clone(),
            LiveProjection::ConversationCounts(after_handle.clone())
        ),
        Ok(LiveProjectionResult::ConversationCounts(before))
    );
    python.ask("end-durably", run.clone());
    assert!(forwarded(live(
        &reader,
        held_overlay,
        LiveProjection::ConversationCounts(after_handle.clone())
    )));
    runs.dispatch(1, &python.dispatch()).unwrap();
    assert_eq!(
        live(
            &reader,
            overlay(&snapshots),
            LiveProjection::ConversationCounts(after_handle.clone())
        ),
        Ok(LiveProjectionResult::ConversationCounts(after_handle))
    );
}

/// The rows a read joins are the producers' own: the live executions exactly, and of each held run
/// what the dispatcher decided, member by member. What MARS reports of a run (its events, activity
/// and whether it runs) the front observes itself, which `mars_relay.rs` and `feed_parity.rs` hold.
#[test]
fn the_dispatcher_s_real_word_matches_every_real_producer_row_and_dispatched_value() {
    let (brain, mut python, _built, reader) = world("producer-rows");
    let expected = python.ask("fields", json!({}));
    let (snapshots, _, _) = held(&mut python, &brain);
    let overlay = overlay(&snapshots);

    let LiveProjectionResult::ActiveRows(active) =
        live(&reader, overlay.clone(), LiveProjection::ActiveRows).unwrap()
    else {
        panic!("active rows")
    };
    assert_eq!(
        serde_json::to_value(&active).unwrap(),
        expected["active_executions"],
        "start order and all six members"
    );
    assert!(
        active.len() >= 2,
        "the order assertion needs more than one row"
    );

    let LiveProjectionResult::RunRows(runs) =
        live(&reader, overlay, LiveProjection::RunRows).unwrap()
    else {
        panic!("run rows")
    };
    let rows = serde_json::to_value(&runs).unwrap();
    let python_rows = expected["run_observations"].as_object().unwrap();
    assert_eq!(
        rows.as_object().unwrap().keys().collect::<Vec<_>>(),
        python_rows.keys().collect::<Vec<_>>(),
        "every held run, in the dispatcher's order"
    );
    for (run, want) in python_rows {
        for member in [
            "run",
            "instance",
            "opened_at",
            "performing_since",
            "ended_at",
            "stop",
            "outcome",
            "consent_applied",
            "tooling",
            "permission",
            "permissions",
        ] {
            assert_eq!(rows[run][member], want[member], "{run}: {member}");
        }
    }

    let going = runs.get("opr-going").unwrap();
    assert!(going.running, "asked of MARS");
    assert_eq!(going.permissions.len(), 1);
    let ended = runs.get("opr-ended").unwrap();
    assert!(ended.ended_at.is_some());
    assert!(!ended.running);
    assert!(ended.tooling.is_some());
}

/// Held here, live state is always fresh: the pulse never says stale or unavailable, its hash moves
/// with what the dispatcher says, and a dispatcher that goes takes its rows with it.
#[test]
fn held_live_state_is_always_fresh_and_moves_only_with_what_it_holds() {
    let (brain, mut python, _built, reader) = world("held-fresh");
    let (snapshots, runs, _) = held(&mut python, &brain);
    let first = snapshots.asked();
    assert_eq!(first.state, Liveness::Fresh);
    assert!(first.mark().is_none(), "a fresh answer has Python's shape");
    python.ask("post", json!({}));
    assert_eq!(
        snapshots.asked(),
        first,
        "a durable write is not a live change"
    );

    python.ask("expect-running", json!({"name": "moves"}));
    runs.dispatch(1, &python.dispatch()).unwrap();
    let moved = snapshots.asked();
    assert_eq!(moved.state, Liveness::Fresh);
    assert_ne!(moved.hash, first.hash);
    let active = |overlay| match live(&reader, overlay, LiveProjection::ActiveCount) {
        Ok(LiveProjectionResult::Count(n)) => n,
        other => panic!("{other:?}"),
    };
    assert!(active(overlay(&snapshots)) > 0);

    runs.client_gone(1);
    let gone = snapshots.asked();
    assert_eq!(gone.state, Liveness::Fresh);
    assert_ne!(gone.hash, moved.hash);
    assert_eq!(active(overlay(&snapshots)), 0, "nothing said, nothing live");
}

#[test]
fn a_markerless_overlay_forwards_through_every_path() {
    let (_brain, mut python, built, reader) = world("markerless");
    let runs = Arc::new(Runs::new());
    runs.dispatch(1, &python.dispatch()).unwrap();
    runs.session_asked("inst-going");
    let snapshots = Snapshots::held_without_record_for_server_test(runs);
    let overlay = overlay(&snapshots);
    let projections = [
        LiveProjection::ActiveRows,
        LiveProjection::RunRows,
        LiveProjection::ActiveCount,
        LiveProjection::RunCount,
        LiveProjection::ConversationCounts(BTreeMap::from([(
            built["known"].as_str().unwrap().into(),
            0,
        )])),
        LiveProjection::LiveWorkersChanged {
            open_runs: vec![OpenRun {
                run: "opr-going".into(),
                conversation: built["known"].as_str().unwrap().into(),
                participant: built["agent"].as_str().unwrap().into(),
            }],
            durable: LiveWorkers::new(),
        },
        LiveProjection::ExecutionBool {
            expectation: id_of(&built, "unrecorded"),
        },
        LiveProjection::ExecutionRefs {
            expectation: id_of(&built, "unrecorded"),
        },
    ];
    for projection in projections {
        assert!(forwarded(live(&reader, overlay.clone(), projection)));
    }
    let unchanged = counts(&python.ask("conversation-counts", json!({})));
    assert_eq!(
        live(
            &reader,
            overlay,
            LiveProjection::ConversationCounts(unchanged.clone())
        ),
        Ok(LiveProjectionResult::ConversationCounts(unchanged))
    );
}

#[test]
fn an_overlay_behind_the_record_forwards_both_row_projections() {
    let (brain, mut python, _built, _reader) = world("behind-rows");
    let (snapshots, _, reader) = held(&mut python, &brain);
    let overlay = overlay(&snapshots);
    python.ask("post", json!({}));

    for projection in [LiveProjection::ActiveRows, LiveProjection::RunRows] {
        assert!(forwarded(live(&reader, overlay.clone(), projection)));
    }
}

#[test]
fn one_call_stays_inside_its_budget_however_many_are_asked_and_what_isn_t_one_is_left_out() {
    let (_brain, _python, built, reader) = world("budget");
    let names = names(&built);
    let ids: Vec<String> = names.iter().map(|name| id_of(&built, name)).collect();
    let count = |ids: &[String]| {
        let mut scope = reader.read_scope(ReadClass::Foreground).unwrap();
        let asked = ReadRequest {
            args: ExpectationStatesArgs { ids: ids.to_vec() },
            cursor: None,
            limit: None,
            deadline: Instant::now() + Duration::from_secs(20),
        };
        ExpectationStates.read(scope.as_mut(), &asked).unwrap();
        scope.statements()
    };
    let all = count(&ids);
    assert!(all <= ExpectationStates::BUDGET.statements, "{all}");
    assert!(count(&ids[..1]) <= all);

    let not_one = id_of(&built, "not an expectation");
    let (rows, _) = states_of(&reader, &[not_one, ids[0].clone(), "opr-nothing".into()]).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].expectation, ids[0]);
    assert!(states_of(&reader, &[]).unwrap().0.is_empty());
}

/// By hand: `MENTIS_R4_BRAIN` is a new fixture.build copy, read by Python in full first.
#[test]
#[ignore = "needs MENTIS_R4_BRAIN, a Brain copy, and minutes of Python"]
fn on_a_brain_copy_every_state_agrees_or_forwards() {
    let brain = PathBuf::from(std::env::var("MENTIS_R4_BRAIN").expect("MENTIS_R4_BRAIN"));
    let most = std::env::var("MENTIS_R4_SAMPLE").unwrap_or_else(|_| "1500".into());
    let side = |args: &[&str]| {
        let done = support::python().arg(script()).args(args).output().unwrap();
        assert!(
            done.status.success(),
            "{}",
            String::from_utf8_lossy(&done.stderr)
        );
        String::from_utf8(done.stdout).unwrap()
    };
    let where_ = brain.to_str().unwrap();
    let answers: Value = serde_json::from_str(&side(&["copy", where_, &most])).unwrap();
    let digest = side(&["digest", where_]);
    let reader = Brain::open(&brain).unwrap();
    let (mut agreed, mut forwarded_rows, mut python_raised) = (0, 0, 0);
    let mut differed = Vec::new();
    let started = Instant::now();
    for (id, want) in answers["answers"].as_object().unwrap() {
        if want.get("python_raised").is_some() {
            python_raised += 1;
            continue;
        }
        match states_of(&reader, std::slice::from_ref(id)) {
            Err(OpError::NotOwned { .. }) => forwarded_rows += 1,
            Err(other) => panic!("{id}: {other}"),
            Ok((rows, _)) => {
                let got: Value =
                    serde_json::from_str(&serde_json::to_string(&rows[0]).unwrap()).unwrap();
                let durable_agrees = got["durable_open"] == want["live_execution"];
                if durable_agrees && without_live(got.clone()) == without_live(want.clone()) {
                    agreed += 1;
                } else {
                    differed.push(id.clone());
                }
            }
        }
    }
    println!(
        "{} of {} expectations: {agreed} agreed, {forwarded_rows} forwarded, {python_raised} raised in Python, {} differed, in {:?}",
        answers["answers"].as_object().unwrap().len(),
        answers["total"],
        differed.len(),
        started.elapsed(),
    );
    assert!(differed.is_empty(), "{differed:?}");
    assert_eq!(side(&["digest", where_]), digest, "this side wrote nothing");
}

/// R4.2's routes, on an overlay with no marker. Before M0 what the overlay would change forwarded;
/// now (M0 over M1) it is answered from the held run state and marked stale (`live: {state,
/// age_ms}`), and what it wouldn't change is answered in Python's shape, unmarked. A front always
/// samples, and only a record that can't be read leaves an overlay without one, so this is the
/// handlers themselves on the no-record constructor.
#[test]
fn r4_2_routes_answer_a_markerless_overlay_and_mark_only_what_it_changed() {
    use mentis_ops::window::Window;
    use mentis_server::handlers::{self, Ask, Context, Reply};

    let (brain, mut python, built, reader) = world("r42-markerless");
    let runs = Arc::new(Runs::new());
    runs.dispatch(1, &python.dispatch()).unwrap();
    runs.session_asked("inst-going");
    let snapshots = Arc::new(Snapshots::held_without_record_for_server_test(runs));
    let no_dist = brain.with_file_name("no-dist");
    let context = Context {
        dist: no_dist.clone(),
        brain: brain.to_path_buf(),
        record: Arc::new(reader),
        snapshots: snapshots.clone(),
        window: Arc::new(Window::new(&brain, &no_dist)),
        runs: std::sync::Arc::new(mentis_ops::working_views::Registry::new(1)),
        needs_you: std::sync::Arc::new(mentis_ops::working_views::Registry::new(1)),
        conversation_work: Arc::new(mentis_ops::working_views::Registry::new(1)),
    current_work: mentis_ops::current_work::CurrentWork::new(),
    };
    let asking = |route: &str, path: &str, query: String| {
        snapshots.asked();
        (handlers::find(route).unwrap().answer)(
            &context,
            &Ask {
                gone: Arc::default(),
                method: "GET".into(),
                path: path.into(),
                query,
                headers: Vec::new(),
            },
        )
    };
    let decisions = |name: &str| {
        asking(
            "decisions",
            "/fluid/api/decisions",
            format!("ids={}", id_of(&built, name)),
        )
    };
    let answered = |name: &str| {
        let Reply::Answer { status, body, .. } = decisions(name) else {
            panic!("{name} forwarded");
        };
        assert_eq!(status, 200, "{name}");
        serde_json::from_slice::<Value>(&body).unwrap()
    };
    // Only the registry holds these two, by its handle and by its fallback: answered from what is
    // held, and said to be from live state that can't vouch for this read.
    for name in ["unrecorded", "fallback"] {
        let answer = answered(name);
        assert_eq!(
            answer["expectations"][0]["live_execution"],
            json!(true),
            "{name}"
        );
        assert_eq!(answer["live"]["state"], json!("stale"), "{name}: {answer}");
        assert!(answer["live"]["age_ms"].is_u64(), "{name}: {answer}");
    }
    // Nothing live: the same on any overlay, and Python's shape.
    assert!(answered("plain").get("live").is_none());
    // Durably open already, so the overlay's second reference changes no boolean.
    let answer = answered("running");
    assert_eq!(answer["expectations"][0]["live_execution"], json!(true));
    assert!(answer.get("live").is_none(), "{answer}");
}

/// M0 over M1: a held overlay a read can't be vouched for by no longer forwards either. With a
/// sampled record and nothing past its marker every R4.2 view answers in Python's shape; on the
/// no-record constructor the same views answer, marked `stale`, never forwarded. (Replaces M0's
/// `a_stale_snapshot_is_answered_from_and_marked_never_forwarded`: with no poller, held state is
/// never stale by age.)
#[test]
fn held_live_state_is_answered_from_and_marked_never_forwarded() {
    use mentis_ops::window::Window;
    use mentis_server::handlers::{self, Ask, Context, Reply};

    let (brain, mut python, built, reader) = world("m0-held");
    let reader: Arc<Reader> = Arc::new(reader);
    let dispatched = python.dispatch();
    let context_on = |snapshots: Arc<Snapshots>| {
        let no_dist = brain.with_file_name("no-dist");
        Context {
            dist: no_dist.clone(),
            brain: brain.to_path_buf(),
            record: reader.clone(),
            snapshots,
            window: Arc::new(Window::new(&brain, &no_dist)),
            runs: std::sync::Arc::new(mentis_ops::working_views::Registry::new(1)),
            needs_you: std::sync::Arc::new(mentis_ops::working_views::Registry::new(1)),
            conversation_work: Arc::new(mentis_ops::working_views::Registry::new(1)),
        current_work: mentis_ops::current_work::CurrentWork::new(),
        }
    };
    let runs = || {
        let runs = Arc::new(Runs::new());
        runs.dispatch(1, &dispatched).unwrap();
        runs.session_asked("inst-going");
        runs
    };
    let sampled = context_on(Arc::new(Snapshots::held(runs(), reader.clone())));
    let markerless = context_on(Arc::new(Snapshots::held_without_record_for_server_test(
        runs(),
    )));
    let ask = |context: &Context, route: &str, path: &str, query: String| -> Value {
        let reply = (handlers::find(route).unwrap().answer)(
            context,
            &Ask {
                gone: Arc::default(),
                method: "GET".into(),
                path: path.into(),
                query,
                headers: Vec::new(),
            },
        );
        let Reply::Answer { status, body, .. } = reply else {
            panic!("{route} forwarded");
        };
        assert_eq!(status, 200, "{route}");
        serde_json::from_slice(&body).unwrap()
    };
    let unrecorded = format!("ids={}", id_of(&built, "unrecorded"));
    let fresh = ask(
        &sampled,
        "decisions",
        "/fluid/api/decisions",
        unrecorded.clone(),
    );
    assert!(fresh.get("live").is_none(), "{fresh}");
    assert_eq!(fresh["expectations"][0]["live_execution"], json!(true));
    let stale = ask(&markerless, "decisions", "/fluid/api/decisions", unrecorded);
    assert_eq!(stale["live"]["state"], json!("stale"), "{stale}");
    assert_eq!(stale["expectations"][0]["live_execution"], json!(true));
    assert_eq!(
        without_live(stale["expectations"][0].clone()),
        without_live(fresh["expectations"][0].clone()),
        "the durable half is unchanged"
    );
    for (route, path) in [
        ("intake", "/api/intake"),
        ("api-conversations", "/api/conversations"),
    ] {
        ask(&sampled, route, path, String::new());
        ask(&markerless, route, path, String::new());
    }
    // Needs You's grouped items carry each question's whole state, live executions and all: what
    // Python answers with the same runs held, and answered (marked) on held state alone.
    let items = "/fluid/api/needs-you/items";
    let mut fresh = ask(&sampled, "needs-you-items", items, String::new());
    let mut expected = python.ask("needs-you-items", json!({}));
    assert!(
        fresh["items"]
            .as_array()
            .is_some_and(|items| !items.is_empty()),
        "something asks the owner: {fresh}"
    );
    for value in [&mut fresh, &mut expected] {
        value.as_object_mut().unwrap().remove("cursor");
    }
    assert_eq!(fresh, expected, "Needs You items as Python reads them");
    let stale = ask(&markerless, "needs-you-items", items, String::new());
    assert_eq!(
        stale["items"].as_array().map(Vec::len),
        fresh["items"].as_array().map(Vec::len)
    );
}

/// M0: a full foreground pool is waited out on Rust's own record, not forwarded. Every place in the
/// pool is held; a view asked meanwhile answers once they go, inside `READ_PATIENCE`.
#[tokio::test(flavor = "multi_thread")]
async fn a_busy_record_is_waited_on_and_answered_within_the_budget_not_forwarded() {
    use mentis_ops::window::Window;
    use mentis_server::handlers::{self, Ask, Context, READ_PATIENCE, Reply};

    let (brain, mut python, built, reader) = world("m0-busy");
    let reader = Arc::new(reader);
    let runs = Arc::new(Runs::new());
    runs.dispatch(1, &python.dispatch()).unwrap();
    let snapshots = Arc::new(Snapshots::held(runs, reader.clone()));
    let no_dist = brain.with_file_name("no-dist");
    let context = Context {
        dist: no_dist.clone(),
        brain: brain.to_path_buf(),
        record: reader.clone(),
        snapshots: snapshots.clone(),
        window: Arc::new(Window::new(&brain, &no_dist)),
        runs: std::sync::Arc::new(mentis_ops::working_views::Registry::new(1)),
        needs_you: std::sync::Arc::new(mentis_ops::working_views::Registry::new(1)),
        conversation_work: Arc::new(mentis_ops::working_views::Registry::new(1)),
    current_work: mentis_ops::current_work::CurrentWork::new(),
    };
    let ask = Ask {
        gone: Arc::default(),
        method: "GET".into(),
        path: "/fluid/api/decisions".into(),
        query: format!("ids={}", id_of(&built, "plain")),
        headers: Vec::new(),
    };
    let route = handlers::find("decisions").unwrap();
    let mut held = Vec::new();
    while let Ok(scope) = reader.read_scope(ReadClass::Foreground) {
        held.push(scope);
    }
    assert!(!held.is_empty(), "the pool has places");
    let hold = Duration::from_millis(700);
    let (reply, took) = std::thread::scope(|threads| {
        let asked = threads.spawn(|| {
            let began = Instant::now();
            ((route.answer)(&context, &ask), began.elapsed())
        });
        std::thread::sleep(hold);
        held.clear();
        asked.join().unwrap()
    });
    let Reply::Answer { status, .. } = reply else {
        panic!("a busy record forwarded");
    };
    assert_eq!(status, 200);
    assert!(took >= hold - Duration::from_millis(100), "{took:?}");
    assert!(took < READ_PATIENCE, "{took:?}");
}

/// A measurement, not a check (M0's before and after): the front on a fixture Brain, in front of a
/// Python that does one thing at a time (its interpreter lock), each forwarded read costing it 2 s
/// and each private call 20 ms behind whatever it is already doing, under twenty clients
/// polling Rust-owned views with a live half, and a pulse. It prints one JSON line: Python's requests
/// by path, which is every forward, and the clients' statuses and latencies. It uses only what the
/// front had before M0, so the same test runs against the parent commit. Run it with
/// `cargo test -p mentis-server --test live_seam -- --ignored --nocapture forwards_under_a_slow_python`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "a measurement: about 40 s"]
async fn forwards_under_a_slow_python() {
    use mentis_server::front::{self, Config};
    use std::collections::BTreeMap as Map;
    use tokio::net::TcpStream;

    const CLIENTS: usize = 20;
    const HEAVY: Duration = Duration::from_secs(2);
    const LIGHT: Duration = Duration::from_millis(20);
    const RUN: Duration = Duration::from_secs(30);

    let (brain, _python, built, reader) = world("m0-load");
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let upstream = listener.local_addr().unwrap();
    let seen: Arc<Mutex<Map<String, usize>>> = Arc::default();
    let gil = Arc::new(tokio::sync::Mutex::new(()));
    let counting = seen.clone();
    tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                return;
            };
            let (seen, gil) = (counting.clone(), gil.clone());
            tokio::spawn(async move {
                let mut got = Vec::new();
                let mut chunk = [0; 8192];
                loop {
                    let Some(end) = got.windows(4).position(|w| w == b"\r\n\r\n") else {
                        match stream.read(&mut chunk).await {
                            Ok(0) | Err(_) => return,
                            Ok(n) => got.extend_from_slice(&chunk[..n]),
                        }
                        continue;
                    };
                    let head = String::from_utf8_lossy(&got[..end]).into_owned();
                    got.drain(..end + 4);
                    let path = head
                        .split(' ')
                        .nth(1)
                        .unwrap_or("")
                        .split('?')
                        .next()
                        .unwrap_or("")
                        .to_owned();
                    *seen.lock().unwrap().entry(path.clone()).or_default() += 1;
                    let (status, body) = {
                        let _held = gil.lock().await;
                        if path.starts_with("/private/") {
                            tokio::time::sleep(LIGHT).await;
                            (404, "{}".to_owned())
                        } else {
                            tokio::time::sleep(HEAVY).await;
                            (200, "{}".to_owned())
                        }
                    };
                    let answer = format!(
                        "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                        body.len()
                    );
                    if stream.write_all(answer.as_bytes()).await.is_err() {
                        return;
                    }
                }
            });
        }
    });
    let dist = brain.with_file_name("load-dist");
    std::fs::create_dir_all(&dist).unwrap();
    std::fs::write(dist.join("index.html"), "<index>").unwrap();
    let config = Config {
        brain: brain.clone(),
        workspace: brain.clone(),
        host: "127.0.0.1".into(),
        port: 0,
        upstream,
        dist,
        route_table: None,
        secret: "the-boot-secret".into(),
        drain_limit: Duration::from_secs(5),
        mars: vec!["no-mars-here".into()],
        lanes: None,
        public_origin: None,
    };
    let running = match front::start_with(config, Arc::new(reader)).await {
        Ok(running) => running,
        Err(front::Refused(why)) => panic!("{why}"),
    };
    let front = running.address;
    tokio::spawn(running.serve());

    async fn ask(front: std::net::SocketAddr, target: &str) -> Option<(u16, Duration)> {
        let began = Instant::now();
        let request = format!(
            "GET {target} HTTP/1.1\r\nHost: localhost\r\nX-Mentis-Client: 1\r\nConnection: close\r\n\r\n"
        );
        let asked = async {
            let mut stream = TcpStream::connect(front).await.ok()?;
            stream.write_all(request.as_bytes()).await.ok()?;
            let mut got = Vec::new();
            let _ = stream.read_to_end(&mut got).await;
            let line = String::from_utf8_lossy(&got).lines().next()?.to_owned();
            line.split(' ').nth(1)?.parse().ok()
        };
        let status = tokio::time::timeout(Duration::from_secs(120), asked)
            .await
            .ok()??;
        Some((status, began.elapsed()))
    }

    let views: Vec<String> = vec![
        format!("/fluid/api/decisions?ids={}", id_of(&built, "unrecorded")),
        format!("/fluid/api/decisions?ids={}", id_of(&built, "running")),
        format!("/fluid/api/decisions?ids={}", id_of(&built, "plain")),
        "/api/conversations".to_owned(),
        "/api/intake".to_owned(),
    ];
    let until = Instant::now() + RUN;
    let results = Arc::new(Mutex::new(Vec::<(u16, Duration)>::new()));
    let mut tasks = Vec::new();
    for client in 0..CLIENTS {
        let (results, target) = (results.clone(), views[client % views.len()].clone());
        tasks.push(tokio::spawn(async move {
            while Instant::now() < until {
                if let Some(result) = ask(front, &target).await {
                    results.lock().unwrap().push(result);
                }
                tokio::time::sleep(Duration::from_millis(500)).await;
            }
        }));
    }
    let pulses = tokio::spawn(async move {
        while Instant::now() < until {
            let _ = ask(front, "/api/pulse").await;
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    });
    for task in tasks {
        let _ = task.await;
    }
    let _ = pulses.await;
    tokio::time::sleep(Duration::from_secs(3)).await;

    let results = results.lock().unwrap().clone();
    let mut statuses: Map<u16, usize> = Map::new();
    for (status, _) in &results {
        *statuses.entry(*status).or_default() += 1;
    }
    let mut took: Vec<Duration> = results.iter().map(|(_, took)| *took).collect();
    took.sort();
    let at = |percent: usize| {
        took.get((took.len() * percent).div_ceil(100).max(1) - 1)
            .map_or(0.0, |d| d.as_secs_f64() * 1000.0)
    };
    let by_path = seen.lock().unwrap().clone();
    let forwarded: usize = by_path
        .iter()
        .filter(|(path, _)| !path.starts_with("/private/"))
        .map(|(_, n)| n)
        .sum();
    println!(
        "LOAD {}",
        json!({
            "clients": CLIENTS,
            "run_s": RUN.as_secs(),
            "client_requests": results.len(),
            "client_statuses": statuses,
            "client_p50_ms": at(50),
            "client_p95_ms": at(95),
            "forwarded_to_python": forwarded,
            "python_requests": by_path,
        })
    );
}
