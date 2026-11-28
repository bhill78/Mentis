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
use std::sync::Arc;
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
    snapshots.overlay().expect("live state held here is always given")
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
    assert_eq!(snapshots.asked(), first, "a durable write is not a live change");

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

/// R4.2's routes, on an overlay with no marker: what the overlay would change forwards, and what it
/// wouldn't is answered. A front always samples, and only a record that can't be read leaves an
/// overlay without one, so this is the handlers themselves on the no-record constructor.
#[test]
fn r4_2_routes_forward_only_what_a_markerless_overlay_would_change() {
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
        record: Arc::new(reader),
        snapshots: snapshots.clone(),
        window: Arc::new(Window::new(&brain, &no_dist)),
        runs: std::sync::Arc::new(mentis_ops::working_views::Registry::new(1)),
        needs_you: std::sync::Arc::new(mentis_ops::working_views::Registry::new(1)),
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
    // Only the registry holds these two, by its handle and by its fallback.
    for name in ["unrecorded", "fallback"] {
        assert_eq!(decisions(name), Reply::NotOwned, "{name}");
    }
    // Nothing live: the same on any overlay.
    assert!(matches!(
        decisions("plain"),
        Reply::Answer { status: 200, .. }
    ));
    // Durably open already, so the overlay's second reference changes no boolean.
    let Reply::Answer { body, .. } = decisions("running") else {
        panic!("a durably open run forwarded");
    };
    let answer: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(answer["expectations"][0]["live_execution"], json!(true));
}
