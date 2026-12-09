//! Managed-context admission is one native writer transaction, with delivery evidence bound to it.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use mentis_ops::overlay::ActiveExecution;
use mentis_record::pyjson::{self, Py};
use mentis_record::write::{ActRecord, Writer, WriterConfig};
use mentis_record::{Flow, Param};
use mentis_server::mars::admission;
use mentis_server::mars::authority;
use mentis_server::mars::durable::DurableStart;
use mentis_server::mars::failure;
use mentis_server::mars::handoff;
use mentis_server::mars::managed;
use mentis_server::mars::policy::NativeStartPolicy;
use mentis_server::mars::production;
use mentis_server::mars::runs::Runs;
use mentis_server::mars::selection;
use mentis_server::mars::start::{self, StartContext, StartDecision, StartIdentity};
use mentis_server::mars::{
    DeliveryEvidence, DeliveryState, LOCAL, NativeOutcome, NodeOffer, PermissionDecision,
    Placement, PromptSpec, TimedUpdate,
};
use serde_json::{Map, Value, json};

use mentis_server::front::native_grants::NativeGrants;

static NEXT_BRAIN: AtomicUsize = AtomicUsize::new(0);

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

fn python() -> Command {
    let executable =
        std::env::var_os("MENTIS_PARITY_PYTHON").expect("MENTIS_PARITY_PYTHON names the oracle");
    let mut command = Command::new(executable);
    command
        .current_dir(repo_root())
        .env("PYTHONPATH", repo_root())
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .env("PYTHONIOENCODING", "utf-8");
    command
}

fn seed_brain(mode: Option<&str>) -> (PathBuf, Value) {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!(
        "native-managed-{}-{}",
        std::process::id(),
        NEXT_BRAIN.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&root);
    let script = repo_root().join("crates/mentis-server/tests/support/native_managed_side.py");
    let mut command = python();
    command.arg(script).arg(&root);
    if let Some(mode) = mode {
        command.arg(mode);
    }
    let made = command.output().unwrap();
    assert!(
        made.status.success(),
        "{}",
        String::from_utf8_lossy(&made.stderr)
    );
    (root, serde_json::from_slice(&made.stdout).unwrap())
}

/// A MARS contract reporting that the runtime runs nothing unasked (N3): without it a runtime
/// is not known to enforce a consent that asks, and such work is not given to it.
fn reports_none() -> Value {
    json!({"capabilities": {"permission_enforcement": {"unasked": []}}})
}

fn text(value: &Value, name: &str) -> String {
    value[name].as_str().unwrap().to_owned()
}

fn py(value: &Value) -> Py {
    pyjson::loads(&serde_json::to_string(value).unwrap()).unwrap()
}

fn start(writer: &Writer, root: &Path, seeded: &Value, run: &str, execution: &str) -> ActRecord {
    start::record(
        StartIdentity {
            id: run.into(),
            at: 1_796_100_100.0,
            participant: text(seeded, "agent"),
            conversation: text(seeded, "conversation"),
            turn: text(seeded, "turn"),
            request: text(seeded, "request"),
            execution: execution.into(),
            runtime: "codex".into(),
            because: "the managed request was dispatched here".into(),
        },
        StartDecision {
            authority: authority::read(writer, root, text(seeded, "request")).unwrap(),
            reused: false,
            continuity: Vec::new(),
            requested_runtime: Some("codex".into()),
            requested_model: None,
            selected_model: None,
            requested_effort: None,
            selected_effort: None,
            effective_model: None,
            provider: None,
            runtime_chosen_by_caller: true,
            runtime_source: Some("managed route".into()),
            runtime_binding: None,
            model_chosen_by_caller: false,
            selection_inputs: Py::Dict(Vec::new()),
            selection_because: "the routed request selected codex".into(),
        },
        StartContext::default(),
    )
    .unwrap()
}

fn count(writer: &Writer, act: &str, id: Option<&str>) -> i64 {
    let act = act.to_owned();
    let id = id.map(str::to_owned);
    writer
        .run(move |tx| {
            let mut count = 0;
            let (sql, params) = match id.as_deref() {
                Some(id) => (
                    "SELECT COUNT(*) FROM operational WHERE act = ?1 AND id = ?2",
                    vec![Param::Text(&act), Param::Text(id)],
                ),
                None => (
                    "SELECT COUNT(*) FROM operational WHERE act = ?1",
                    vec![Param::Text(&act)],
                ),
            };
            tx.query(sql, &params, &mut |row| {
                count = row.value(0)?.integer().unwrap();
                Ok(Flow::Stop)
            })?;
            Ok(count)
        })
        .unwrap()
}

fn reservation_plan(writer: &Writer) -> Vec<String> {
    writer
        .run(|tx| {
            let sql: &'static str = Box::leak(
                format!("EXPLAIN QUERY PLAN {}", managed::RESERVATION_READ).into_boxed_str(),
            );
            let mut plan = Vec::new();
            tx.query(
                sql,
                &[Param::Null, Param::Null, Param::Null, Param::Null],
                &mut |row| {
                    plan.push(row.value(3)?.text().unwrap_or("").to_owned());
                    Ok(Flow::Continue)
                },
            )?;
            Ok(plan)
        })
        .unwrap()
}

fn act_kind_plan(writer: &Writer) -> Vec<String> {
    writer
        .run(|tx| {
            let mut plan = Vec::new();
            tx.query(
                "EXPLAIN QUERY PLAN SELECT id FROM operational WHERE act = ?1 ORDER BY seq",
                &[Param::Null],
                &mut |row| {
                    plan.push(row.value(3)?.text().unwrap_or("").to_owned());
                    Ok(Flow::Continue)
                },
            )?;
            Ok(plan)
        })
        .unwrap()
}

fn pending_completion_plan(writer: &Writer) -> Vec<String> {
    writer
        .run(|tx| {
            let mut plan = Vec::new();
            tx.query(
                "EXPLAIN QUERY PLAN SELECT seq, caused_by, detail FROM operational \
                 WHERE act = 'outcome-pending' AND seq < ?1 ORDER BY seq DESC LIMIT 100",
                &[Param::Integer(i64::MAX)],
                &mut |row| {
                    plan.push(row.value(3)?.text().unwrap_or("").to_owned());
                    Ok(Flow::Continue)
                },
            )?;
            Ok(plan)
        })
        .unwrap()
}

fn runtime_defaults_plan(writer: &Writer) -> Vec<String> {
    writer
        .run(|tx| {
            let sql: &'static str = Box::leak(
                format!("EXPLAIN QUERY PLAN {}", admission::RUNTIME_DEFAULTS_READ).into_boxed_str(),
            );
            let mut plan = Vec::new();
            tx.query(sql, &[], &mut |row| {
                plan.push(row.value(3)?.text().unwrap_or("").to_owned());
                Ok(Flow::Continue)
            })?;
            Ok(plan)
        })
        .unwrap()
}

fn quota_plan(writer: &Writer) -> Vec<String> {
    writer
        .run(|tx| {
            let sql: &'static str = Box::leak(
                format!("EXPLAIN QUERY PLAN {}", mentis_server::mars::quota::READ).into_boxed_str(),
            );
            let mut plan = Vec::new();
            tx.query(sql, &[Param::Real(0.0)], &mut |row| {
                plan.push(row.value(3)?.text().unwrap_or("").to_owned());
                Ok(Flow::Continue)
            })?;
            Ok(plan)
        })
        .unwrap()
}

#[test]
fn native_handoff_derives_authored_facts_and_rechecks_them_at_send_one() {
    let (root, seeded) = seed_brain(None);
    let (writer, task) = Writer::open(&root, WriterConfig::default()).unwrap();
    let authored = admission::read(&writer, &root, text(&seeded, "request")).unwrap();
    assert_eq!(authored.participant, text(&seeded, "agent"));
    assert!(authored.by_owner);
    assert_eq!(authored.conversation, text(&seeded, "conversation"));
    assert_eq!(authored.turn, text(&seeded, "turn"));
    assert_eq!(authored.work, "Use this exact managed request.");
    assert_eq!(authored.runtime, None);
    assert_eq!(authored.requires, Vec::<String>::new());
    assert!(authored.managed.is_some());
    assert_eq!(authored.need.level, "substantial");
    assert!(authored.need.soft);
    assert!(!authored.exploratory);
    assert!(!authored.standing.is_empty());
    assert_eq!(
        authored.authority.get("scope").and_then(Py::as_str),
        Some("worker")
    );

    let mut proposed = start(
        &writer,
        &root,
        &seeded,
        "opr-native-authored-admission",
        "exe-native-authored-admission",
    );
    proposed
        .detail
        .as_mut()
        .unwrap()
        .set("dispatch_admission", authored.projection);
    let policy = NativeStartPolicy::from_start(&root, &proposed).unwrap();
    writer
        .append_act(ActRecord {
            id: "opr-native-reassigned-before-send".into(),
            at: 1_796_300_199.0,
            actor: text(&seeded, "owner"),
            act: "expectation-assigned".into(),
            conversation: Some(text(&seeded, "conversation")),
            turn: Some(text(&seeded, "turn")),
            caused_by: Some(text(&seeded, "request")),
            about: Some(Py::List(vec![Py::str(text(&seeded, "owner"))])),
            detail: Some(Py::Dict(Vec::new())),
            ..ActRecord::default()
        })
        .unwrap();
    let error = writer
        .run(move |tx| policy.admit(tx))
        .unwrap_err()
        .to_string();
    assert!(error.contains("authored dispatch facts changed"), "{error}");
    drop(writer);
    task.join();
    std::fs::remove_dir_all(root).unwrap();
}

/// A request intake could not assign, resumed later (`resume_intake`): its `work-resumed` act
/// cites the unresolved assignment and is not a continuation. The request has never run, so it is
/// admitted as a first run, with no hand-off to match and no previous reply.
#[test]
fn an_intake_resumption_is_a_first_run_not_a_continuation() {
    let (root, seeded) = seed_brain(None);
    let (writer, task) = Writer::open(&root, WriterConfig::default()).unwrap();
    writer
        .append_act(ActRecord {
            id: "opr-native-intake-resumed".into(),
            at: 1_796_100_200.0,
            actor: text(&seeded, "agent"),
            act: "work-resumed".into(),
            conversation: Some(text(&seeded, "conversation")),
            turn: Some(text(&seeded, "turn")),
            execution: Some("exe-native-coordinator".into()),
            runtime: Some("codex".into()),
            caused_by: Some(text(&seeded, "request")),
            about: Some(Py::List(vec![Py::str("opr-native-unresolved")])),
            detail: Some(mentis_record::pyjson::dict([
                ("resumes", Py::str("opr-native-unresolved")),
                ("designation", Py::str("lnk-native-designation")),
            ])),
            ..ActRecord::default()
        })
        .unwrap();
    let authored = admission::read(&writer, &root, text(&seeded, "request")).unwrap();
    assert_eq!(authored.resumed_from, None);
    assert!(authored.resume_detail.is_none());
    assert!(authored.previous_reply.is_none());
    // A resumption `claim_resumption` records after it is still the continuation it names.
    writer
        .append_act(ActRecord {
            id: "opr-native-claimed-resume".into(),
            at: 1_796_100_201.0,
            actor: "mentis".into(),
            act: "work-resumed".into(),
            conversation: Some(text(&seeded, "conversation")),
            turn: Some(text(&seeded, "turn")),
            caused_by: Some(text(&seeded, "request")),
            detail: Some(mentis_record::pyjson::dict([(
                "parent",
                Py::str(text(&seeded, "request")),
            )])),
            ..ActRecord::default()
        })
        .unwrap();
    let authored = admission::read(&writer, &root, text(&seeded, "request")).unwrap();
    assert_eq!(
        authored.resumed_from.as_deref(),
        Some("opr-native-claimed-resume")
    );
    drop(writer);
    task.join();
    std::fs::remove_dir_all(root).unwrap();
}

/// A resumed run that failed with nothing recorded says so under the work, once, and the
/// resumption is spent: the next dispatch of the request (a retry carries no `resumed_from`) is
/// not refused for naming no hand-off. Nothing is written where the record already says what
/// became of that hand-off.
#[test]
fn a_resumption_that_never_started_is_recorded_once_and_spent() {
    let (root, seeded) = seed_brain(None);
    let (writer, task) = Writer::open(&root, WriterConfig::default()).unwrap();
    let request = text(&seeded, "request");
    let append = |id: &str, at: f64, act: &str, about: Vec<&str>| {
        writer
            .append_act(ActRecord {
                id: id.into(),
                at,
                actor: "mentis".into(),
                act: act.into(),
                conversation: Some(text(&seeded, "conversation")),
                turn: Some(text(&seeded, "turn")),
                caused_by: Some(request.clone()),
                about: Some(Py::List(about.into_iter().map(Py::str).collect())),
                detail: Some(Py::Dict(Vec::new())),
                ..ActRecord::default()
            })
            .unwrap();
    };
    let unstarted = |resumed: &str, id: &str| {
        failure::unstarted_resumption(
            &writer,
            &root,
            &request,
            resumed,
            id.into(),
            1_796_100_300.0,
            "the request's model is not text",
        )
        .unwrap()
        .is_some()
    };
    append(
        "opr-resumed-1",
        1_796_100_200.0,
        "work-resumed",
        vec![&request],
    );
    assert!(!unstarted("opr-no-such-act", "opr-unstarted-0"));
    assert!(unstarted("opr-resumed-1", "opr-unstarted-1"));
    assert!(!unstarted("opr-resumed-1", "opr-unstarted-again"));
    let said = {
        let request = request.clone();
        writer
            .run(move |tx| {
                let mut rows: Vec<Vec<String>> = Vec::new();
                tx.query(
                    "SELECT id, actor, because, detail FROM operational \
                     WHERE caused_by = ?1 AND act = 'delivery-failed'",
                    &[Param::Text(&request)],
                    &mut |row| {
                        let mut out = Vec::new();
                        for at in 0..4 {
                            out.push(row.value(at)?.text().unwrap_or("").to_owned());
                        }
                        rows.push(out);
                        Ok(Flow::Continue)
                    },
                )?;
                Ok(rows)
            })
            .unwrap()
    };
    assert_eq!(said.len(), 1, "{said:?}");
    assert_eq!(said[0][0], "opr-unstarted-1");
    assert_eq!(said[0][1], text(&seeded, "agent"));
    assert_eq!(said[0][2], "the request's model is not text");
    let detail: Value = serde_json::from_str(&said[0][3]).unwrap();
    assert_eq!(detail["stage"], "handoff");
    assert_eq!(detail["before_execution_started"], true);
    let authored = admission::read(&writer, &root, request.clone()).unwrap();
    assert_eq!(authored.resumed_from, None);

    // A newer resumption owns the work; the older hand-off says nothing about it.
    append(
        "opr-resumed-2",
        1_796_100_201.0,
        "work-resumed",
        vec![&request],
    );
    append(
        "opr-resumed-3",
        1_796_100_202.0,
        "work-resumed",
        vec![&request],
    );
    assert!(!unstarted("opr-resumed-2", "opr-unstarted-2"));
    // Held for a deployment: still owed a start, until its release has been tried.
    append(
        "opr-held-3",
        1_796_100_203.0,
        "dispatch-held",
        vec![&request],
    );
    assert!(!unstarted("opr-resumed-3", "opr-unstarted-3"));
    assert_eq!(
        admission::read(&writer, &root, request.clone())
            .unwrap()
            .resumed_from
            .as_deref(),
        Some("opr-resumed-3")
    );
    append(
        "opr-released-3",
        1_796_100_204.0,
        "dispatch-released",
        vec![&request, "opr-held-3"],
    );
    assert!(unstarted("opr-resumed-3", "opr-unstarted-3"));
    // A hand-off that started has its run to say what happened.
    append(
        "opr-resumed-4",
        1_796_100_205.0,
        "work-resumed",
        vec![&request],
    );
    append(
        "opr-started-4",
        1_796_100_206.0,
        "execution-started",
        vec![&request],
    );
    assert!(!unstarted("opr-resumed-4", "opr-unstarted-4"));
    drop(writer);
    task.join();
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn native_continuation_names_the_one_unconsumed_resume_and_fences_it_at_start() {
    let (root, seeded) = seed_brain(None);
    let (writer, task) = Writer::open(&root, WriterConfig::default()).unwrap();
    let prior = start(
        &writer,
        &root,
        &seeded,
        "opr-native-prior-run",
        "exe-native-prior-run",
    );
    writer.append_act(prior).unwrap();
    writer
        .append_act(ActRecord {
            id: "opr-native-prior-result".into(),
            at: 1_796_100_150.0,
            actor: text(&seeded, "agent"),
            act: "result-returned".into(),
            conversation: Some(text(&seeded, "conversation")),
            turn: Some(text(&seeded, "turn")),
            execution: Some("exe-native-prior-run".into()),
            runtime: Some("codex".into()),
            caused_by: Some("opr-native-prior-run".into()),
            detail: Some(Py::Dict(Vec::new())),
            ..ActRecord::default()
        })
        .unwrap();
    writer
        .append_act(ActRecord {
            id: "opr-native-work-resumed".into(),
            at: 1_796_100_200.0,
            actor: "mentis".into(),
            act: "work-resumed".into(),
            conversation: Some(text(&seeded, "conversation")),
            turn: Some(text(&seeded, "turn")),
            caused_by: Some(text(&seeded, "request")),
            detail: Some(Py::Dict(Vec::new())),
            ..ActRecord::default()
        })
        .unwrap();
    let authored = admission::read(&writer, &root, text(&seeded, "request")).unwrap();
    assert_eq!(
        authored.resumed_from.as_deref(),
        Some("opr-native-work-resumed")
    );
    assert_eq!(
        authored
            .previous_reply
            .as_ref()
            .map(|reply| reply.text.as_str()),
        Some("Use this exact managed request.")
    );

    let mut proposed = start(
        &writer,
        &root,
        &seeded,
        "opr-native-continuation",
        "exe-native-continuation",
    );
    proposed
        .detail
        .as_mut()
        .unwrap()
        .set("dispatch_admission", authored.projection);
    let policy = NativeStartPolicy::from_start(&root, &proposed).unwrap();
    writer
        .append_act(ActRecord {
            id: "opr-native-newer-work-resumed".into(),
            at: 1_796_100_201.0,
            actor: "mentis".into(),
            act: "work-resumed".into(),
            conversation: Some(text(&seeded, "conversation")),
            turn: Some(text(&seeded, "turn")),
            caused_by: Some(text(&seeded, "request")),
            detail: Some(Py::Dict(Vec::new())),
            ..ActRecord::default()
        })
        .unwrap();
    let error = writer
        .run(move |tx| policy.admit(tx))
        .unwrap_err()
        .to_string();
    assert!(error.contains("authored dispatch facts changed"), "{error}");
    drop(writer);
    task.join();
    std::fs::remove_dir_all(root).unwrap();
}

/// B8b: `coordinate_work bound` records the next run as `work-continued`, not
/// `work-resumed`.  Its hand-off therefore has no `resumed_from`, but it is
/// still continuation of the same Work: the fresh session gets the earlier
/// reply and the explicit do-not-repeat notice through native admission.
#[test]
fn bounded_continuation_restores_the_previous_reply_before_repeating_work() {
    let (root, seeded) = seed_brain(None);
    let (writer, task) = Writer::open(&root, WriterConfig::default()).unwrap();
    writer
        .append_act(start(
            &writer,
            &root,
            &seeded,
            "opr-bounded-prior-run",
            "exe-bounded-prior-run",
        ))
        .unwrap();
    writer
        .append_act(ActRecord {
            id: "opr-bounded-prior-result".into(),
            at: 1_796_100_150.0,
            actor: text(&seeded, "agent"),
            act: "result-returned".into(),
            conversation: Some(text(&seeded, "conversation")),
            turn: Some(text(&seeded, "turn")),
            execution: Some("exe-bounded-prior-run".into()),
            runtime: Some("codex".into()),
            caused_by: Some("opr-bounded-prior-run".into()),
            detail: Some(Py::Dict(Vec::new())),
            ..ActRecord::default()
        })
        .unwrap();
    writer
        .append_act(ActRecord {
            id: "opr-bounded-continued".into(),
            at: 1_796_100_200.0,
            actor: "mentis".into(),
            act: mentis_server::dependency::CONTINUED.into(),
            conversation: Some(text(&seeded, "conversation")),
            turn: Some(text(&seeded, "turn")),
            caused_by: Some(text(&seeded, "request")),
            about: Some(Py::List(vec![Py::str("opr-bounded-contract")])),
            because: Some("continued under its contract: 2 of at most 20".into()),
            detail: Some(py(&json!({
                "contract": "opr-bounded-contract",
                "n": 2,
                "runs_most": 20,
                "deadline_at": 1_796_101_000.0,
                "pause_s": 60.0
            }))),
            ..ActRecord::default()
        })
        .unwrap();

    let authored = admission::read(&writer, &root, text(&seeded, "request")).unwrap();
    assert!(
        authored.resumed_from.is_none(),
        "bounded continuation is not a resumption"
    );
    let restarted = authored
        .restarted
        .as_ref()
        .expect("continued Work is identified");
    assert!(
        restarted.notice.contains("bounded contract"),
        "{}",
        restarted.notice
    );
    assert!(
        restarted.notice.contains("do not repeat a step"),
        "{}",
        restarted.notice
    );
    assert_eq!(
        authored
            .previous_reply
            .as_ref()
            .map(|reply| reply.text.as_str()),
        Some("Use this exact managed request.")
    );
    let prompt = mentis_server::mars::prompt::compose(&authored)
        .unwrap()
        .full;
    assert!(
        prompt.contains("where your previous run left it"),
        "{prompt}"
    );
    assert!(
        prompt.contains("Use this exact managed request."),
        "{prompt}"
    );
    assert!(
        prompt.contains("do not repeat a step whose effect is already there"),
        "{prompt}"
    );

    writer
        .append_act(start(
            &writer,
            &root,
            &seeded,
            "opr-bounded-next-run",
            "exe-bounded-next-run",
        ))
        .unwrap();
    let spent = admission::read(&writer, &root, text(&seeded, "request")).unwrap();
    assert!(spent.restarted.is_none(), "a started continuation is spent");

    drop(writer);
    task.join();
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn native_handoff_derives_the_owner_selected_execution_mode() {
    let (root, seeded) = seed_brain(Some("execution-mode"));
    let (writer, task) = Writer::open(&root, WriterConfig::default()).unwrap();
    let authored = admission::read(&writer, &root, text(&seeded, "request")).unwrap();
    let selected = authored.execution_mode.unwrap();
    assert_eq!(selected.mode, "unrestricted-host");
    assert_eq!(selected.ack.as_deref(), Some("unrestricted-host/v1"));
    assert_eq!(
        selected.selected_by.as_deref(),
        Some(text(&seeded, "owner").as_str())
    );
    assert_eq!(selected.request, text(&seeded, "request"));
    assert!(selected.by_owner);
    drop(writer);
    task.join();
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn native_handoff_separates_review_from_the_recorded_author_runtime() {
    let (root, seeded) = seed_brain(Some("review"));
    let (writer, task) = Writer::open(&root, WriterConfig::default()).unwrap();
    let authored = admission::read(&writer, &root, text(&seeded, "request")).unwrap();
    assert!(authored.review);
    assert_eq!(authored.persona, Some(text(&seeded, "reviewer")));
    // The reviewed root ran on codex, but its delegated child authored the work on claude.
    assert_eq!(seeded["review_signal"][0], Value::Bool(authored.review));
    assert_eq!(
        seeded["review_signal"][1].as_str(),
        authored.avoid_runtime.as_deref()
    );
    assert_eq!(authored.avoid_runtime.as_deref(), Some("claude"));
    assert_eq!(
        authored
            .runtime_default
            .as_ref()
            .unwrap()
            .runtime
            .as_deref(),
        Some("claude")
    );
    assert_eq!(seeded["review_binding"]["runtime"], Value::Null);
    assert_eq!(seeded["review_binding"]["source"], "auto");

    let grants = NativeGrants::default();
    let offer = NodeOffer {
        node: LOCAL.into(),
        generation: 20,
        facts: None,
        backends: vec![
            json!({"id": "codex", "available": true, "contract": reports_none()}),
            json!({"id": "claude", "available": true, "contract": reports_none()}),
        ],
        capacity: json!({
            "codex": {"state": "available"},
            "claude": {"state": "available"}
        }),
        backends_error: None,
        capacity_error: None,
    };
    let prepared = handoff::compose(
        &writer,
        text(&seeded, "request"),
        handoff::Environment {
            root: &root,
            workspace: &root,
            offers: &[offer],
            history: None,
            grants: &grants,
            bridge: "mentis-mcp",
            via: "http://127.0.0.1:8760",
            project: None,
            meta: Map::new(),
            open_timeout: Duration::from_secs(20),
            cleanup_timeout: Duration::from_secs(2),
            resumed_from: None,
            live: Vec::new(),
        },
    )
    .unwrap();
    let lifecycle = prepared
        .dispatch
        .lifecycle(
            writer.clone(),
            Arc::new(Runs::new()),
            &root,
            Duration::from_secs(30),
            production::PromptRequest {
                prompt: prepared.prompt.full,
                continuation: prepared.prompt.continuation,
                turn_timeout: None,
                admission: production::PromptAdmission::Managed {
                    reservation_id: None,
                },
                on_update: Box::new(|_| {}),
            },
        )
        .unwrap();
    assert_eq!(lifecycle.start.placement.runtime, "codex");
    assert!(
        lifecycle
            .start
            .record
            .detail
            .as_ref()
            .and_then(|detail| detail.get("selection_because"))
            .and_then(Py::as_str)
            .is_some_and(|because| because.contains("review separation avoided runtime claude"))
    );
    drop(lifecycle);
    drop(writer);
    task.join();
    std::fs::remove_dir_all(root).unwrap();
}

/// A runtime refused secret files by exact path runs on another node only when that node can
/// compute the deny for itself: otherwise the request records why, and nothing starts.
#[test]
fn native_handoff_never_starts_a_node_run_without_its_secret_read_deny() {
    let (root, seeded) = seed_brain(None);
    let (writer, task) = Writer::open(&root, WriterConfig::default()).unwrap();
    let grants = NativeGrants::default();
    let compose = |mut facts: Value| {
        // A node of this server's release (accept6 D8: another release is offered nothing).
        facts["commit"] = json!(mentis_server::mars::build_commit());
        let offer = NodeOffer {
            node: "node-remote".into(),
            generation: 7,
            facts: Some(facts),
            backends: vec![
                json!({"id": "agy", "available": true, "contract": {"capabilities": {
                "permission_enforcement": {"state": "supported", "kind": "pre-turn", "unasked": [],
                    "secret_read_deny": {"option": "deny_read"}}}}}),
            ],
            capacity: json!({"agy": {"state": "available"}}),
            backends_error: None,
            capacity_error: None,
        };
        handoff::compose(
            &writer,
            text(&seeded, "request"),
            handoff::Environment {
                root: &root,
                workspace: &root,
                offers: &[offer],
                history: None,
                grants: &grants,
                bridge: "mentis-mcp",
                via: "http://127.0.0.1:8760",
                project: None,
                meta: Map::new(),
                open_timeout: Duration::from_secs(20),
                cleanup_timeout: Duration::from_secs(2),
                resumed_from: None,
                live: Vec::new(),
            },
        )
    };
    let refused = compose(json!({"flavour": "posix", "workspaces": ["/srv/work"]}))
        .err()
        .expect("a node that cannot compute the deny is not used");
    assert!(
        refused.contains("was not started without the protection"),
        "{refused}"
    );
    let recorded = writer
        .run({
            let request = text(&seeded, "request");
            move |tx| {
                let mut held = Vec::new();
                tx.query(
                    "SELECT act, because FROM operational WHERE caused_by = ?1 ORDER BY seq",
                    &[Param::Text(&request)],
                    &mut |row| {
                        held.push((
                            row.value(0)?.text().unwrap_or_default().to_owned(),
                            row.value(1)?.text().unwrap_or_default().to_owned(),
                        ));
                        Ok(Flow::Continue)
                    },
                )?;
                Ok(held)
            }
        })
        .unwrap();
    assert!(recorded.iter().all(|(act, _)| act != "execution-started"));
    assert!(
        recorded
            .iter()
            .any(|(act, because)| act == "delivery-failed" && because == &refused),
        "{recorded:?}"
    );

    let prepared =
        compose(json!({"flavour": "posix", "workspaces": ["/srv/work"], "secret_deny": true}))
            .unwrap();
    let lifecycle = prepared
        .dispatch
        .lifecycle(
            writer.clone(),
            Arc::new(Runs::new()),
            &root,
            Duration::from_secs(30),
            production::PromptRequest {
                prompt: prepared.prompt.full,
                continuation: prepared.prompt.continuation,
                turn_timeout: None,
                admission: production::PromptAdmission::Managed {
                    reservation_id: None,
                },
                on_update: Box::new(|_| {}),
            },
        )
        .unwrap();
    let asked = &lifecycle.run.meta["mentis/secret_deny"];
    assert_eq!(asked["option"], "deny_read");
    assert!(
        asked["roots"]
            .as_array()
            .unwrap()
            .contains(&json!("/srv/work")),
        "{asked}"
    );
    assert!(
        lifecycle.run.meta["mars/options"]
            .get("deny_read")
            .is_none()
    );
    drop(lifecycle);
    drop(writer);
    task.join();
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn native_handoff_binds_an_usable_participant_default_in_the_start_transaction() {
    let (root, seeded) = seed_brain(Some("runtime-default"));
    let (writer, task) = Writer::open(&root, WriterConfig::default()).unwrap();
    let authored = admission::read(&writer, &root, text(&seeded, "request")).unwrap();
    let declared = authored.runtime_default.as_ref().unwrap();
    assert_eq!(seeded["runtime_default_noise"], 20);
    let plan = runtime_defaults_plan(&writer);
    assert!(
        plan.iter()
            .any(|line| line.contains("idx_entry_definition")),
        "{plan:?}"
    );
    assert!(!plan.iter().any(|line| line == "SCAN entry"), "{plan:?}");
    assert_eq!(
        Some(declared.declaration.as_str()),
        seeded["runtime_default"].as_str()
    );
    assert_eq!(
        declared.runtime.as_deref(),
        seeded["runtime_resolution"]["runtime"].as_str()
    );
    assert_eq!(
        seeded["runtime_resolution"]["source"],
        Value::String("participant-default".into())
    );

    let grants = NativeGrants::default();
    let offer = NodeOffer {
        node: LOCAL.into(),
        generation: 21,
        facts: None,
        backends: vec![
            json!({"id": "codex", "available": true, "contract": reports_none()}),
            json!({"id": "claude", "available": true, "contract": reports_none()}),
        ],
        capacity: json!({
            "codex": {"state": "available"},
            "claude": {"state": "available"}
        }),
        backends_error: None,
        capacity_error: None,
    };
    let prepared = handoff::compose(
        &writer,
        text(&seeded, "request"),
        handoff::Environment {
            root: &root,
            workspace: &root,
            offers: &[offer],
            history: None,
            grants: &grants,
            bridge: "mentis-mcp",
            via: "http://127.0.0.1:8760",
            project: None,
            meta: Map::new(),
            open_timeout: Duration::from_secs(20),
            cleanup_timeout: Duration::from_secs(2),
            resumed_from: None,
            live: Vec::new(),
        },
    )
    .unwrap();
    let lifecycle = prepared
        .dispatch
        .lifecycle(
            writer.clone(),
            Arc::new(Runs::new()),
            &root,
            Duration::from_secs(30),
            production::PromptRequest {
                prompt: prepared.prompt.full,
                continuation: prepared.prompt.continuation,
                turn_timeout: None,
                admission: production::PromptAdmission::Managed {
                    reservation_id: None,
                },
                on_update: Box::new(|_| {}),
            },
        )
        .unwrap();
    assert_eq!(lifecycle.start.placement.runtime, "claude");
    let detail = lifecycle.start.record.detail.as_ref().unwrap();
    assert_eq!(
        detail.get("runtime_source").and_then(Py::as_str),
        Some("participant-default")
    );
    assert!(
        detail
            .get("runtime_binding")
            .and_then(Py::as_str)
            .is_some_and(|id| !id.is_empty())
    );
    let (mut prompt, receipt) = lifecycle.start.prepare(lifecycle.prompt).unwrap();
    prompt.gate.take().unwrap()().unwrap();
    assert_eq!(count(&writer, "runtime-bound", None), 1);
    assert_eq!(count(&writer, "execution-started", None), 1);
    drop(receipt);
    drop(prompt);

    // A previously recorded participant default remains a preference. Once that runtime is
    // exhausted, a later run falls through without writing a second binding.
    let rebound = admission::read(&writer, &root, text(&seeded, "request")).unwrap();
    assert_eq!(rebound.runtime.as_deref(), Some("claude"));
    assert_eq!(
        rebound.runtime_source.as_deref(),
        Some("participant-default")
    );
    let second_offer = NodeOffer {
        node: LOCAL.into(),
        generation: 22,
        facts: None,
        backends: vec![
            json!({"id": "codex", "available": true, "contract": reports_none()}),
            json!({"id": "claude", "available": true, "contract": reports_none()}),
        ],
        capacity: json!({
            "codex": {"state": "available"},
            "claude": {"windows": [{"label": "five_hour", "usedFraction": 1.0}]}
        }),
        backends_error: None,
        capacity_error: None,
    };
    let second = handoff::compose(
        &writer,
        text(&seeded, "request"),
        handoff::Environment {
            root: &root,
            workspace: &root,
            offers: &[second_offer],
            history: None,
            grants: &grants,
            bridge: "mentis-mcp",
            via: "http://127.0.0.1:8760",
            project: None,
            meta: Map::new(),
            open_timeout: Duration::from_secs(20),
            cleanup_timeout: Duration::from_secs(2),
            resumed_from: None,
            live: Vec::new(),
        },
    )
    .unwrap();
    let second = second
        .dispatch
        .lifecycle(
            writer.clone(),
            Arc::new(Runs::new()),
            &root,
            Duration::from_secs(30),
            production::PromptRequest {
                prompt: second.prompt.full,
                continuation: second.prompt.continuation,
                turn_timeout: None,
                admission: production::PromptAdmission::Managed {
                    reservation_id: None,
                },
                on_update: Box::new(|_| {}),
            },
        )
        .unwrap();
    assert_eq!(second.start.placement.runtime, "codex");
    let second_detail = second.start.record.detail.as_ref().unwrap();
    assert_eq!(
        second_detail.get("runtime_source").and_then(Py::as_str),
        Some("auto")
    );
    assert_eq!(second_detail.get("runtime_binding"), Some(&Py::None));
    drop(second);
    drop(writer);
    task.join();
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn native_handoff_matches_python_quota_holds_and_avoids_a_held_runtime() {
    let (root, seeded) = seed_brain(Some("quota"));
    let (writer, task) = Writer::open(&root, WriterConfig::default()).unwrap();
    let authored = admission::read(&writer, &root, text(&seeded, "request")).unwrap();
    assert_eq!(seeded["quota_noise"], 100);
    let mut rust: Vec<(String, Option<String>, String, i64)> = authored
        .quota_holds
        .iter()
        .map(|hold| {
            (
                hold.runtime.clone(),
                hold.model.clone(),
                hold.basis.clone(),
                hold.until as i64,
            )
        })
        .collect();
    rust.sort();
    let mut python = Vec::new();
    for (runtime, hold) in seeded["quota_holds"].as_object().unwrap() {
        for scope in hold["scopes"].as_array().unwrap() {
            python.push((
                runtime.clone(),
                scope["model"].as_str().map(str::to_owned),
                scope["basis"].as_str().unwrap().to_owned(),
                scope["until"].as_f64().unwrap() as i64,
            ));
        }
    }
    python.sort();
    assert_eq!(rust, python);
    assert_eq!(rust.len(), 2);
    let plan = quota_plan(&writer);
    assert!(
        plan.iter().any(|line| line.contains("idx_operational_act")),
        "{plan:?}"
    );
    assert!(!plan.iter().any(|line| line == "SCAN a"), "{plan:?}");

    // A model's hold on a runtime that names no default matches whatever would run there
    // (`_hold_on`), so with both runtimes held nothing is chosen, in the words the record
    // classifies as quota.
    let unnamed = NodeOffer {
        node: LOCAL.into(),
        generation: 22,
        facts: None,
        backends: vec![
            json!({"id": "claude", "available": true, "contract": reports_none()}),
            json!({"id": "codex", "available": true, "contract": reports_none()}),
        ],
        capacity: json!({}),
        backends_error: None,
        capacity_error: None,
    };
    let refused = mentis_server::mars::selection::select(
        &[unnamed],
        &mentis_server::mars::selection::Request {
            holds: authored.quota_holds.clone(),
            ..Default::default()
        },
    )
    .unwrap_err();
    assert!(
        refused.starts_with("every eligible runtime is exhausted: "),
        "{refused}"
    );

    let grants = NativeGrants::default();
    let offer = NodeOffer {
        node: LOCAL.into(),
        generation: 23,
        facts: None,
        backends: vec![
            json!({"id": "claude", "available": true, "contract": reports_none()}),
            // Its default is not the held model, so its hold leaves it open.
            json!({"id": "codex", "available": true, "effectiveDefaultModel": "open-model",
                   "contract": reports_none()}),
        ],
        capacity: json!({
            "claude": {"state": "available"},
            "codex": {"state": "available"}
        }),
        backends_error: None,
        capacity_error: None,
    };
    let prepared = handoff::compose(
        &writer,
        text(&seeded, "request"),
        handoff::Environment {
            root: &root,
            workspace: &root,
            offers: &[offer],
            history: None,
            grants: &grants,
            bridge: "mentis-mcp",
            via: "http://127.0.0.1:8760",
            project: None,
            meta: Map::new(),
            open_timeout: Duration::from_secs(20),
            cleanup_timeout: Duration::from_secs(2),
            resumed_from: None,
            live: Vec::new(),
        },
    )
    .unwrap();
    let lifecycle = prepared
        .dispatch
        .lifecycle(
            writer.clone(),
            Arc::new(Runs::new()),
            &root,
            Duration::from_secs(30),
            production::PromptRequest {
                prompt: prepared.prompt.full,
                continuation: prepared.prompt.continuation,
                turn_timeout: None,
                admission: production::PromptAdmission::Managed {
                    reservation_id: None,
                },
                on_update: Box::new(|_| {}),
            },
        )
        .unwrap();
    assert_eq!(lifecycle.start.placement.runtime, "codex");
    drop(lifecycle);
    drop(writer);
    task.join();
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn production_handoff_composes_selection_and_start_only_from_the_request() {
    let (root, seeded) = seed_brain(None);
    let (writer, task) = Writer::open(&root, WriterConfig::default()).unwrap();
    let grants = NativeGrants::default();
    let offer = NodeOffer {
        node: LOCAL.into(),
        generation: 19,
        facts: None,
        backends: vec![json!({
            "id": "codex",
            "available": true,
            "capabilities": ["call_mentis_tools"],
            "contract": {"capabilities": {"permission_enforcement": {"unasked": []}},
                         "execution_modes": {
                "default": "sandboxed",
                "modes": {"sandboxed": {"state": "supported", "mechanism": "workspace-write"}}
            }}
        })],
        capacity: json!({"codex": {"state": "available"}}),
        backends_error: None,
        capacity_error: None,
    };
    let prepared = handoff::compose(
        &writer,
        text(&seeded, "request"),
        handoff::Environment {
            root: &root,
            workspace: &root,
            offers: &[offer],
            history: None,
            grants: &grants,
            bridge: "mentis-mcp",
            via: "http://127.0.0.1:8760",
            project: None,
            meta: Map::new(),
            open_timeout: Duration::from_secs(20),
            cleanup_timeout: Duration::from_secs(2),
            resumed_from: None,
            live: Vec::new(),
        },
    )
    .unwrap();
    let handoff::Prepared {
        authored,
        prompt,
        dispatch,
        ..
    } = prepared;
    assert_eq!(authored.work, "Use this exact managed request.");
    assert!(prompt.full.contains("# Magnet request context"));
    let lifecycle = dispatch
        .lifecycle(
            writer.clone(),
            Arc::new(Runs::new()),
            &root,
            Duration::from_secs(30),
            production::PromptRequest {
                prompt: prompt.full,
                continuation: prompt.continuation,
                turn_timeout: None,
                admission: production::PromptAdmission::Managed {
                    reservation_id: None,
                },
                on_update: Box::new(|_| {}),
            },
        )
        .unwrap();
    assert_eq!(
        lifecycle.start.record.caused_by,
        Some(text(&seeded, "request"))
    );
    assert_eq!(lifecycle.start.record.runtime.as_deref(), Some("codex"));
    assert_eq!(
        lifecycle
            .start
            .record
            .detail
            .as_ref()
            .and_then(|detail| detail.get("dispatch_admission")),
        Some(
            &admission::read(&writer, &root, text(&seeded, "request"))
                .unwrap()
                .projection
        )
    );
    drop(lifecycle);
    drop(writer);
    task.join();
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn native_prompt_delivers_named_standing_governance_and_fences_its_reference() {
    let (root, seeded) = seed_brain(Some("governed"));
    let (writer, task) = Writer::open(&root, WriterConfig::default()).unwrap();
    let authored = admission::read(&writer, &root, text(&seeded, "request")).unwrap();
    assert_eq!(authored.governed, vec![text(&seeded, "governed")]);
    // What governs it is composed, as a dispatch composes it (delivery-fix F5: there is no
    // other rendering of governing material).
    let governance =
        mentis_server::mars::governance::compose(&writer, &root, &authored, None).unwrap();
    let prompt = mentis_server::mars::prompt::compose_with(&authored, &governance).unwrap();
    assert_eq!(prompt.delivered, vec![text(&seeded, "governed")]);
    assert!(
        prompt
            .full
            .contains("Name the exact evidence before claiming completion.")
    );
    assert!(prompt.full.contains(&text(&seeded, "governed")));
    drop(writer);
    task.join();
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn native_prompt_delivers_standing_governance_placed_at_the_conversation() {
    let (root, seeded) = seed_brain(Some("placed"));
    let (writer, task) = Writer::open(&root, WriterConfig::default()).unwrap();
    let authored = admission::read(&writer, &root, text(&seeded, "request")).unwrap();
    assert!(authored.governed.is_empty());
    // What governs it is composed, as a dispatch composes it (delivery-fix F5: there is no
    // other rendering of governing material).
    let governance =
        mentis_server::mars::governance::compose(&writer, &root, &authored, None).unwrap();
    let prompt = mentis_server::mars::prompt::compose_with(&authored, &governance).unwrap();
    assert_eq!(prompt.delivered, vec![text(&seeded, "governed")]);
    assert!(
        prompt
            .full
            .contains("Name the exact evidence before claiming completion.")
    );
    drop(writer);
    task.join();
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn changed_governance_is_refused_by_the_start_transaction() {
    let (root, seeded) = seed_brain(Some("governed"));
    let (writer, task) = Writer::open(&root, WriterConfig::default()).unwrap();
    let authored = admission::read(&writer, &root, text(&seeded, "request")).unwrap();
    let mut proposed = start(
        &writer,
        &root,
        &seeded,
        "opr-native-governance-fence",
        "exe-native-governance-fence",
    );
    proposed
        .detail
        .as_mut()
        .unwrap()
        .set("dispatch_admission", authored.projection);
    let policy = NativeStartPolicy::from_start(&root, &proposed).unwrap();
    writer
        .append_act(ActRecord {
            id: "opr-native-governance-restated".into(),
            at: 1_796_300_188.0,
            actor: text(&seeded, "owner"),
            act: "expectation-assigned".into(),
            conversation: Some(text(&seeded, "conversation")),
            turn: Some(text(&seeded, "turn")),
            caused_by: Some(text(&seeded, "request")),
            about: Some(Py::List(vec![Py::str(text(&seeded, "agent"))])),
            detail: Some(pyjson::dict([("governed", Py::List(Vec::new()))])),
            ..ActRecord::default()
        })
        .unwrap();
    let error = writer
        .run(move |tx| policy.admit(tx))
        .unwrap_err()
        .to_string();
    assert!(error.contains("authored dispatch facts changed"), "{error}");
    drop(writer);
    task.join();
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn production_completion_posts_one_fallback_answer_and_owns_the_end() {
    let (root, seeded) = seed_brain(None);
    let (writer, task) = Writer::open(&root, WriterConfig::default()).unwrap();
    let proposed = start(
        &writer,
        &root,
        &seeded,
        "opr-native-completion-start",
        "exe-native-completion",
    );
    writer.append_act(proposed.clone()).unwrap();
    let end =
        mentis_server::mars::completion::end_builder(writer.clone(), &proposed, None).unwrap();
    let returned = end(&NativeOutcome {
        instance: "exe-native-completion".into(),
        placement: Placement {
            node: LOCAL.into(),
            runtime: "codex".into(),
            generation: 1,
        },
        session: Some("session-native-completion".into()),
        opened: Some(json!({"sessionId": "session-native-completion"})),
        updates: vec![TimedUpdate {
            at: 1_796_300_210.0,
            message: json!({"params": {"update": {
                "sessionUpdate": "agent_message_chunk",
                "content": {"type": "text", "text": "Native answer."}
            }}}),
        }],
        folded: Default::default(),
        answer: Some(json!({"result": {"stopReason": "end_turn"}})),
        delivery: DeliveryEvidence {
            state: DeliveryState::Supplied,
            reservation: None,
            detail: None,
            acknowledged: true,
            sent_at: Some(1_796_300_209.0),
            acknowledged_at: Some(1_796_300_210.0),
            acknowledged_by: None,
        },
        error: None,
        cleanup_error: None,
        acknowledged: true,
        channel_truncated: 0,
        retention_truncated: 0,
        tooling: None,
        sent: None,
        clock: Default::default(),
    })
    .unwrap();
    assert_eq!(returned.act, "result-returned");
    assert_eq!(
        returned
            .detail
            .as_ref()
            .and_then(|detail| detail.get("response_owner"))
            .and_then(Py::as_str),
        Some("dispatch-completion")
    );
    assert_eq!(count(&writer, "turn-said", None), 1);
    assert_eq!(
        returned
            .detail
            .as_ref()
            .and_then(|detail| detail.get("collected_text"))
            .and_then(Py::as_str),
        Some("Native answer.")
    );
    drop(writer);
    task.join();
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn native_completion_binds_an_approval_and_keeps_the_met_claim_pending() {
    let (root, seeded) = seed_brain(None);
    let (writer, task) = Writer::open(&root, WriterConfig::default()).unwrap();
    let proposed = start(
        &writer,
        &root,
        &seeded,
        "opr-native-approval-start",
        "exe-native-approval",
    );
    writer.append_act(proposed.clone()).unwrap();
    let approval = json!({
        "mode": "create",
        "questions": [{
            "question": "Build candidate abc123?",
            "because": "The owner must choose whether this candidate is built.",
            "options": [
                {"label": "Build", "consequence": "Implement this candidate; do not deploy it."},
                {"label": "Wait", "consequence": "Defer implementation until the owner requests it."}
            ],
            "presentation": {
                "version": 1,
                "type": "action_approval",
                "scope": "Implementation of candidate abc123 only; no integration or deployment.",
                "stages": ["implementation"],
                "primary": null,
                "primary_reason": "This synthetic candidate has no separate artifact."
            }
        }]
    });
    let text = format!(
        "Candidate ready.\n\n```outcome\nresult: met\nsummary: candidate prepared\napproval: {}\n```",
        approval
    );
    // The run's answer post, as dispatch completion writes it: only the record's own word that
    // this execution wrote it lets an approval's questions be asked on it.
    let reply = mentis_server::mars::reply::NativeReply {
        writer: writer.clone(),
        start: proposed.clone(),
        ids: mentis_server::mars::reply::ReplyIds {
            turn: "ent-native-approval-reply".into(),
            in_conversation: "ent-native-approval-in".into(),
            replies_to: "ent-native-approval-answers".into(),
            said: "opr-native-approval-said".into(),
        },
        at: 1_796_300_210.0,
        text: "Candidate ready.".into(),
        written_by: "codex/session".into(),
        appended: None,
    }
    .commit()
    .unwrap();
    let returned = writer
        .append_act(ActRecord {
            id: "opr-native-approval-end".into(),
            at: 1_796_300_211.0,
            actor: proposed.actor.clone(),
            act: "result-returned".into(),
            conversation: proposed.conversation.clone(),
            turn: Some(reply.turn),
            execution: proposed.execution.clone(),
            runtime: proposed.runtime.clone(),
            caused_by: Some(proposed.id.clone()),
            detail: Some(pyjson::dict([
                ("response_owner", Py::str("dispatch-completion")),
                ("collected_text", Py::str(text)),
            ])),
            ..ActRecord::default()
        })
        .unwrap();
    mentis_server::mars::completion::claim_after_end(&writer, &proposed, &returned)
        .unwrap()
        .expect("the claim is committed");
    assert_eq!(count(&writer, "outcome-claimed", None), 1);
    assert_eq!(count(&writer, "decision-form", None), 1);
    assert_eq!(count(&writer, "decision-requested", None), 1);
    assert_eq!(count(&writer, "outcome-pending", None), 1);
    assert_eq!(count(&writer, "expectation-met", None), 0);
    drop(writer);
    task.join();
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn native_partial_claim_records_only_a_durable_continuation_source() {
    let (root, seeded) = seed_brain(None);
    let (writer, task) = Writer::open(&root, WriterConfig::default()).unwrap();
    let proposed = start(
        &writer,
        &root,
        &seeded,
        "opr-native-partial-start",
        "exe-native-partial",
    );
    writer.append_act(proposed.clone()).unwrap();
    let returned = writer
        .append_act(ActRecord {
            id: "opr-native-partial-end".into(),
            at: 1_796_300_212.0,
            actor: proposed.actor.clone(),
            act: "result-returned".into(),
            conversation: proposed.conversation.clone(),
            turn: Some("ent-native-partial-reply".into()),
            execution: proposed.execution.clone(),
            runtime: proposed.runtime.clone(),
            caused_by: Some(proposed.id.clone()),
            detail: Some(pyjson::dict([
                ("response_owner", Py::str("dispatch-completion")),
                (
                    "collected_text",
                    Py::str(
                        "Waiting.\n\n```outcome\nresult: partly\nsummary: owner must publish the release\nowner_wait: publish the approved release\n```",
                    ),
                ),
            ])),
            ..ActRecord::default()
        })
        .unwrap();
    mentis_server::mars::completion::claim_after_end(&writer, &proposed, &returned)
        .unwrap()
        .expect("the claim is committed");
    let detail = writer
        .run(|tx| {
            let mut detail = None;
            tx.query(
                "SELECT detail FROM operational WHERE act = 'outcome-claimed' ORDER BY seq DESC LIMIT 1",
                &[],
                &mut |row| {
                    detail = row.value(0)?.text().and_then(pyjson::loads);
                    Ok(Flow::Stop)
                },
            )?;
            Ok(detail.unwrap())
        })
        .unwrap();
    assert_eq!(detail.get("no_continuation"), Some(&Py::Bool(false)));
    assert_eq!(
        detail
            .get("continuation")
            .and_then(|value| value.get("sources"))
            .and_then(Py::as_list)
            .and_then(|sources| sources.first())
            .and_then(|source| source.get("kind"))
            .and_then(Py::as_str),
        Some("owner-wait")
    );
    assert_eq!(count(&writer, "expectation-met", None), 0);
    drop(writer);
    task.join();
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn later_independent_review_pass_reconciles_a_pending_native_claim() {
    let (root, seeded) = seed_brain(None);
    let (writer, task) = Writer::open(&root, WriterConfig::default()).unwrap();
    let plan = act_kind_plan(&writer);
    assert!(
        plan.iter().any(|line| line.contains("idx_operational_act")),
        "{plan:?}"
    );
    let pending_plan = pending_completion_plan(&writer);
    assert!(
        pending_plan
            .iter()
            .any(|line| line.contains("idx_operational_act")),
        "{pending_plan:?}"
    );
    for index in 0..100 {
        writer
            .append_act(ActRecord {
                id: format!("opr-native-review-noise-{index:03}"),
                at: 1_796_299_000.0 + f64::from(index),
                actor: "ent-review-noise".into(),
                act: "unrelated-native-review-history".into(),
                ..ActRecord::default()
            })
            .unwrap();
    }
    assert_eq!(act_kind_plan(&writer), plan);
    assert_eq!(pending_completion_plan(&writer), pending_plan);
    let proposed = start(
        &writer,
        &root,
        &seeded,
        "opr-native-reviewed-start",
        "exe-native-reviewed",
    );
    writer.append_act(proposed.clone()).unwrap();
    let request = proposed.caused_by.clone().unwrap();
    writer
        .append_act(ActRecord {
            id: "opr-native-review-request".into(),
            at: 1_796_300_208.0,
            actor: "ent-reviewer".into(),
            act: "expectation-recorded".into(),
            conversation: proposed.conversation.clone(),
            turn: proposed.turn.clone(),
            caused_by: Some(request.clone()),
            detail: Some(pyjson::dict([
                ("expects", Py::str("result")),
                (
                    "repository",
                    pyjson::dict([("review_of", Py::str(&request))]),
                ),
            ])),
            ..ActRecord::default()
        })
        .unwrap();
    let returned = writer
        .append_act(ActRecord {
            id: "opr-native-reviewed-end".into(),
            at: 1_796_300_212.0,
            actor: proposed.actor.clone(),
            act: "result-returned".into(),
            conversation: proposed.conversation.clone(),
            turn: Some("ent-native-reviewed-reply".into()),
            execution: proposed.execution.clone(),
            runtime: proposed.runtime.clone(),
            caused_by: Some(proposed.id.clone()),
            detail: Some(pyjson::dict([
                ("response_owner", Py::str("dispatch-completion")),
                (
                    "collected_text",
                    Py::str(
                        "Done.\n\n```outcome\nresult: met\nsummary: independently checked\n```",
                    ),
                ),
                (
                    "runtime_evidence",
                    pyjson::dict([(
                        "denied",
                        Py::List(vec![pyjson::dict([
                            ("action", Py::str("shell")),
                            ("command", Py::str("git status")),
                        ])]),
                    )]),
                ),
            ])),
            ..ActRecord::default()
        })
        .unwrap();
    mentis_server::mars::completion::claim_after_end(&writer, &proposed, &returned)
        .unwrap()
        .expect("the claim is committed");
    assert_eq!(count(&writer, "outcome-pending", None), 1);
    assert_eq!(count(&writer, "expectation-met", None), 0);
    writer
        .append_act(ActRecord {
            id: "opr-native-review-pass".into(),
            at: 1_796_300_213.0,
            actor: "ent-reviewer".into(),
            act: "review-verdict".into(),
            conversation: proposed.conversation.clone(),
            caused_by: Some("opr-native-review-request".into()),
            about: Some(Py::List(vec![Py::str("opr-native-review-request")])),
            detail: Some(pyjson::dict([("verdict", Py::str("pass"))])),
            ..ActRecord::default()
        })
        .unwrap();
    let reconciled = mentis_server::mars::completion::reconcile_pending(&writer).unwrap();
    assert_eq!(reconciled.met.len(), 1);
    assert!(reconciled.updated.is_empty());
    assert_eq!(count(&writer, "expectation-met", None), 1);
    assert!(
        mentis_server::mars::completion::reconcile_pending(&writer)
            .unwrap()
            .met
            .is_empty(),
        "the reconciliation is idempotent"
    );
    drop(writer);
    task.join();
    std::fs::remove_dir_all(root).unwrap();
}

/// A run whose claim of met is held pending (here by an independent review it needs), then the
/// work resumed (the owner answered what held it: `work-resumed`, a second run dispatched). The
/// reconciliation every commit wakes must leave the claim alone before the second run has even
/// recorded its start -- a resumed run decides for itself (`completion.pending_claim`). So when the
/// owner narrows consent on that second run and it is halted, the work is restarted, not dropped
/// as met.
#[test]
fn resumed_work_is_not_met_by_its_older_pending_claim() {
    let (root, seeded) = seed_brain(None);
    let (writer, task) = Writer::open(&root, WriterConfig::default()).unwrap();
    let first = start(
        &writer,
        &root,
        &seeded,
        "opr-resumed-first",
        "exe-resumed-first",
    );
    writer.append_act(first.clone()).unwrap();
    let request = first.caused_by.clone().unwrap();
    writer
        .append_act(ActRecord {
            id: "opr-resumed-review-request".into(),
            at: 1_796_300_208.0,
            actor: "ent-reviewer".into(),
            act: "expectation-recorded".into(),
            conversation: first.conversation.clone(),
            turn: first.turn.clone(),
            caused_by: Some(request.clone()),
            detail: Some(pyjson::dict([
                ("expects", Py::str("result")),
                (
                    "repository",
                    pyjson::dict([("review_of", Py::str(&request))]),
                ),
            ])),
            ..ActRecord::default()
        })
        .unwrap();
    let returned = writer
        .append_act(ActRecord {
            id: "opr-resumed-first-end".into(),
            at: 1_796_300_212.0,
            actor: first.actor.clone(),
            act: "result-returned".into(),
            conversation: first.conversation.clone(),
            turn: Some("ent-resumed-first-reply".into()),
            execution: first.execution.clone(),
            runtime: first.runtime.clone(),
            caused_by: Some(first.id.clone()),
            detail: Some(pyjson::dict([
                ("response_owner", Py::str("dispatch-completion")),
                (
                    "collected_text",
                    Py::str("Done.\n\n```outcome\nresult: met\nsummary: held for review\n```"),
                ),
                (
                    "runtime_evidence",
                    pyjson::dict([(
                        "denied",
                        Py::List(vec![pyjson::dict([
                            ("action", Py::str("shell")),
                            ("command", Py::str("git status")),
                        ])]),
                    )]),
                ),
            ])),
            ..ActRecord::default()
        })
        .unwrap();
    mentis_server::mars::completion::claim_after_end(&writer, &first, &returned)
        .unwrap()
        .expect("the claim is committed");
    assert_eq!(count(&writer, "outcome-pending", None), 1);
    let claim = mentis_server::mars::completion::pending_claim(&writer, &request)
        .unwrap()
        .expect("the claim of met is held pending");
    // The owner's answer resumes the work; what held the claim clears at once.
    writer
        .append_act(ActRecord {
            id: "opr-resumed-work".into(),
            at: 1_796_300_214.0,
            actor: text(&seeded, "owner"),
            act: "work-resumed".into(),
            conversation: first.conversation.clone(),
            caused_by: Some(request.clone()),
            about: Some(Py::List(vec![Py::str(&request)])),
            ..ActRecord::default()
        })
        .unwrap();
    writer
        .append_act(ActRecord {
            id: "opr-resumed-review-pass".into(),
            at: 1_796_300_215.0,
            actor: "ent-reviewer".into(),
            act: "review-verdict".into(),
            conversation: first.conversation.clone(),
            caused_by: Some("opr-resumed-review-request".into()),
            about: Some(Py::List(vec![Py::str("opr-resumed-review-request")])),
            detail: Some(pyjson::dict([("verdict", Py::str("pass"))])),
            ..ActRecord::default()
        })
        .unwrap();
    assert_eq!(
        mentis_server::mars::completion::pending_claim(&writer, &request).unwrap(),
        None,
        "a resumed run decides for itself; {claim} no longer speaks for the work"
    );
    let reconciled = mentis_server::mars::completion::reconcile_pending(&writer).unwrap();
    assert!(reconciled.met.is_empty(), "{reconciled:?}");
    assert!(reconciled.updated.is_empty(), "{reconciled:?}");
    assert_eq!(count(&writer, "expectation-met", None), 0);
    assert!(
        mentis_server::mars::completion::reconcile_held_by(&writer, "opr-resumed-review-request")
            .unwrap()
            .is_empty()
    );
    assert_eq!(count(&writer, "expectation-met", None), 0);

    // The second run starts; the owner narrows consent on it, it is halted and ends cancelled.
    let second = start(
        &writer,
        &root,
        &seeded,
        "opr-resumed-second",
        "exe-resumed-second",
    );
    writer.append_act(second.clone()).unwrap();
    writer
        .append_act(ActRecord {
            id: "opr-resumed-second-restart".into(),
            at: 1_796_300_220.0,
            actor: "mentis".into(),
            act: mentis_server::mars::stale::RESTART_ASKED.into(),
            conversation: second.conversation.clone(),
            execution: second.execution.clone(),
            caused_by: Some(second.id.clone()),
            because: Some("the owner narrowed consent".into()),
            ..ActRecord::default()
        })
        .unwrap();
    writer
        .append_act(ActRecord {
            id: "opr-resumed-second-end".into(),
            at: 1_796_300_221.0,
            actor: second.actor.clone(),
            act: "delivery-failed".into(),
            conversation: second.conversation.clone(),
            execution: second.execution.clone(),
            runtime: second.runtime.clone(),
            caused_by: Some(second.id.clone()),
            because: Some("the runtime ended with terminal 'cancelled'".into()),
            ..ActRecord::default()
        })
        .unwrap();
    assert_eq!(
        mentis_server::mars::stale::restart_if_asked(&writer, &second.id).unwrap(),
        mentis_server::mars::stale::Restart::Again {
            request: request.clone()
        }
    );
    assert_eq!(
        count(&writer, mentis_server::mars::stale::RESTARTED, None),
        1
    );
    assert_eq!(count(&writer, "expectation-met", None), 0);
    drop(writer);
    task.join();
    std::fs::remove_dir_all(root).unwrap();
}

/// `completion.pending_claim` over seeded shapes, the native reading against Python's: the newest
/// claim only, of met, held pending, not met since and not resumed since.
#[test]
fn pending_claim_matches_python_over_seeded_shapes() {
    let (root, seeded) = seed_brain(None);
    let (writer, task) = Writer::open(&root, WriterConfig::default()).unwrap();
    let conversation = text(&seeded, "conversation");
    let turn = text(&seeded, "turn");
    let mut at = 1_796_400_000.0;
    let mut append = |id: &str, act: &str, caused_by: &str, detail: Option<Py>| {
        at += 1.0;
        writer
            .append_act(ActRecord {
                id: id.into(),
                at,
                actor: "mentis".into(),
                act: act.into(),
                conversation: Some(conversation.clone()),
                caused_by: Some(caused_by.into()),
                detail,
                ..ActRecord::default()
            })
            .unwrap();
    };
    // (case, its acts in record order); every case is its own expectation. `claim`/`claim2` are
    // claims with that result; `pending` holds the named claim; `resumed` and `met` as they say.
    type Case<'a> = (&'a str, &'a [(&'a str, &'a str)]);
    let cases: &[Case<'_>] = &[
        ("held", &[("claim", "met"), ("pending", "claim")]),
        (
            "resumed-after",
            &[("claim", "met"), ("pending", "claim"), ("resumed", "")],
        ),
        (
            "resumed-before",
            &[("resumed", ""), ("claim", "met"), ("pending", "claim")],
        ),
        (
            "newer-partial",
            &[
                ("claim", "met"),
                ("pending", "claim"),
                ("claim2", "partial"),
            ],
        ),
        (
            "newer-met-unheld",
            &[("claim", "met"), ("pending", "claim"), ("claim2", "met")],
        ),
        (
            "newer-met-held",
            &[
                ("claim", "met"),
                ("pending", "claim"),
                ("claim2", "met"),
                ("pending", "claim2"),
            ],
        ),
        (
            "resumed-then-newer-held",
            &[
                ("claim", "met"),
                ("pending", "claim"),
                ("resumed", ""),
                ("claim2", "met"),
                ("pending", "claim2"),
            ],
        ),
        (
            "met",
            &[("claim", "met"), ("pending", "claim"), ("met", "")],
        ),
        ("not-met", &[("claim", "partial"), ("pending", "claim")]),
        ("unheld", &[("claim", "met")]),
        ("nothing", &[]),
    ];
    let mut expectations = Vec::new();
    for (case, acts) in cases {
        let exp = format!("opr-pc-{case}");
        append(
            &exp,
            "expectation-recorded",
            &turn,
            Some(pyjson::dict([("expects", Py::str("result"))])),
        );
        for (index, (kind, arg)) in acts.iter().enumerate() {
            let id = format!("opr-pc-{case}-{index}");
            let named = |which: &str| format!("opr-pc-{case}-{which}");
            match *kind {
                "claim" | "claim2" => append(
                    &named(kind),
                    "outcome-claimed",
                    &exp,
                    Some(pyjson::dict([("result", Py::str(*arg))])),
                ),
                "pending" => append(
                    &id,
                    "outcome-pending",
                    &exp,
                    Some(pyjson::dict([("claim", Py::str(named(arg)))])),
                ),
                "resumed" => append(&id, "work-resumed", &exp, None),
                "met" => append(&id, "expectation-met", &exp, None),
                other => panic!("{other}"),
            }
        }
        expectations.push(exp);
    }
    let native: Map<String, Value> = expectations
        .iter()
        .map(|exp| {
            let got = mentis_server::mars::completion::pending_claim(&writer, exp).unwrap();
            (exp.clone(), got.map_or(Value::Null, Value::String))
        })
        .collect();
    drop(writer);
    task.join();
    let script =
        repo_root().join("crates/mentis-server/tests/support/native_pending_claim_side.py");
    let made = python()
        .arg(script)
        .arg(&root)
        .args(&expectations)
        .output()
        .unwrap();
    assert!(
        made.status.success(),
        "{}",
        String::from_utf8_lossy(&made.stderr)
    );
    let oracle: Map<String, Value> = serde_json::from_slice(&made.stdout).unwrap();
    assert_eq!(native, oracle);
    assert_eq!(native["opr-pc-held"], json!("opr-pc-held-claim"));
    assert_eq!(
        native["opr-pc-resumed-before"],
        json!("opr-pc-resumed-before-claim")
    );
    assert_eq!(
        native["opr-pc-newer-met-held"],
        json!("opr-pc-newer-met-held-claim2")
    );
    assert_eq!(
        native["opr-pc-resumed-then-newer-held"],
        json!("opr-pc-resumed-then-newer-held-claim2")
    );
    let held = native.values().filter(|value| !value.is_null()).count();
    assert_eq!(held, 4, "{native:?}");
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn effectiveness_claim_waits_for_its_exact_verdict_then_reconciles() {
    effectiveness_claim_held_then_reconciled("established");
}

/// DAY-TO-DAY 2026-12-06: every native effectiveness evaluation stayed pending for good, because
/// the gate asked for an outcome that STANDS and an agent's recorded outcome never does (the Kind
/// is not standing-apt). A claim already held pending by that reading is recovered by the
/// ordinary pending sweep (`reconcile_pending`) once the verdict is read as Python reads it:
/// any `outcome-of` the item since the evaluation opened that is not superseded.
#[test]
fn a_held_evaluation_reconciles_on_the_recorded_verdict_an_agent_leaves() {
    effectiveness_claim_held_then_reconciled("recorded");
}

fn effectiveness_claim_held_then_reconciled(verdict: &str) {
    let (root, seeded) = seed_brain(Some("effectiveness"));
    let (writer, task) = Writer::open(&root, WriterConfig::default()).unwrap();
    let proposed = start(
        &writer,
        &root,
        &seeded,
        "opr-native-effectiveness-start",
        "exe-native-effectiveness",
    );
    writer.append_act(proposed.clone()).unwrap();
    let returned = writer
        .append_act(ActRecord {
            id: "opr-native-effectiveness-end".into(),
            at: 1_796_300_212.0,
            actor: proposed.actor.clone(),
            act: "result-returned".into(),
            conversation: proposed.conversation.clone(),
            turn: Some("ent-native-effectiveness-reply".into()),
            execution: proposed.execution.clone(),
            runtime: proposed.runtime.clone(),
            caused_by: Some(proposed.id.clone()),
            detail: Some(pyjson::dict([
                ("response_owner", Py::str("dispatch-completion")),
                (
                    "collected_text",
                    Py::str(
                        "Checked.\n\n```outcome\nresult: met\nsummary: evaluation complete\n```",
                    ),
                ),
            ])),
            ..ActRecord::default()
        })
        .unwrap();
    mentis_server::mars::completion::claim_after_end(&writer, &proposed, &returned)
        .unwrap()
        .expect("the claim is committed");
    assert_eq!(count(&writer, "outcome-pending", None), 1);
    assert_eq!(count(&writer, "expectation-met", None), 0);
    let lesson = text(&seeded, "effectiveness_lesson");
    let reason = writer
        .run({
            let lesson = lesson.clone();
            move |tx| {
                let mut detail = None;
                tx.query(
                    "SELECT detail FROM operational WHERE act = 'outcome-pending' ORDER BY seq DESC LIMIT 1",
                    &[],
                    &mut |row| {
                        detail = row.value(0)?.text().and_then(pyjson::loads);
                        Ok(Flow::Stop)
                    },
                )?;
                let expected = format!(
                    "effectiveness verdict not recorded: an outcome of {lesson} (result worked|failed|inconclusive)"
                );
                Ok(detail
                    .and_then(|value| value.get("reasons").cloned())
                    .and_then(|value| value.as_list().map(|items| items.to_vec()))
                    .is_some_and(|items| items.iter().any(|item| item.as_str() == Some(&expected))))
            }
        })
        .unwrap();
    assert!(reason, "the pending reason names the exact missing verdict");
    for index in 0..100 {
        writer
            .append_act(ActRecord {
                id: format!("opr-newer-settled-pending-{index:03}"),
                at: 1_796_300_220.0 + f64::from(index),
                actor: "mentis".into(),
                act: "outcome-pending".into(),
                caused_by: Some(format!("opr-newer-settled-request-{index:03}")),
                detail: Some(pyjson::dict([(
                    "claim",
                    Py::str(format!("opr-newer-settled-claim-{index:03}")),
                )])),
                ..ActRecord::default()
            })
            .unwrap();
    }
    drop(writer);
    task.join();

    let script =
        repo_root().join("crates/mentis-server/tests/support/native_effectiveness_outcome_side.py");
    let made = python()
        .arg(script)
        .arg(&root)
        .arg(&lesson)
        .arg(text(&seeded, "owner"))
        .arg(verdict)
        .output()
        .unwrap();
    assert!(
        made.status.success(),
        "{}",
        String::from_utf8_lossy(&made.stderr)
    );

    let (writer, task) = Writer::open(&root, WriterConfig::default()).unwrap();
    let reconciled = mentis_server::mars::completion::reconcile_pending(&writer).unwrap();
    assert_eq!(reconciled.met.len(), 1);
    assert_eq!(count(&writer, "expectation-met", None), 1);
    drop(writer);
    task.join();
    std::fs::remove_dir_all(root).unwrap();
}

fn perspective_plan(writer: &Writer, sql: &'static str, parameters: usize) -> Vec<String> {
    writer
        .run(move |tx| {
            let sql: &'static str = Box::leak(format!("EXPLAIN QUERY PLAN {sql}").into_boxed_str());
            let params = (0..parameters).map(|_| Param::Null).collect::<Vec<_>>();
            let mut plan = Vec::new();
            tx.query(sql, &params, &mut |row| {
                plan.push(row.value(3)?.text().unwrap_or("").to_owned());
                Ok(Flow::Continue)
            })?;
            Ok(plan)
        })
        .unwrap()
}

fn prompt_spec(observer: managed::DeliveryObserver, reservation: Value) -> PromptSpec {
    PromptSpec {
        prompt: "do the managed work".into(),
        reservation: Some(reservation),
        turn_timeout: None,
        permission: Box::new(|_| PermissionDecision {
            result: Value::Null,
            reason: "test".into(),
        }),
        on_update: Box::new(|_| {}),
        gate: None,
        on_delivery: observer,
    }
}

#[test]
fn production_composition_owns_the_managed_gate_permission_and_delivery_hooks() {
    let (root, seeded) = seed_brain(None);
    let (writer, task) = Writer::open(&root, WriterConfig::default()).unwrap();
    let authority = authority::read(&writer, &root, text(&seeded, "request")).unwrap();
    let offer = NodeOffer {
        node: LOCAL.into(),
        generation: 11,
        facts: None,
        backends: vec![json!({
            "id": "codex",
            "available": true,
            "capabilities": ["call_mentis_tools"],
            "contract": {"capabilities": {"permission_enforcement": {"unasked": []}},
                         "execution_modes": {
                "default": "sandboxed",
                "modes": {"sandboxed": {"state": "supported", "mechanism": "workspace-write"}}
            }}
        })],
        capacity: json!({"codex": {"state": "available"}}),
        backends_error: None,
        capacity_error: None,
    };
    let dispatch = production::compose(
        &[offer],
        &NativeGrants::default(),
        production::Request {
            identity: StartIdentity {
                id: "opr-native-production-managed".into(),
                at: 1_796_300_200.0,
                participant: text(&seeded, "agent"),
                conversation: text(&seeded, "conversation"),
                turn: text(&seeded, "turn"),
                request: text(&seeded, "request"),
                execution: "exe-native-production-managed".into(),
                runtime: String::new(),
                because: "native production accepted the managed request".into(),
            },
            decision: StartDecision {
                authority,
                reused: false,
                continuity: Vec::new(),
                requested_runtime: Some("codex".into()),
                requested_model: None,
                selected_model: None,
                requested_effort: None,
                selected_effort: None,
                effective_model: None,
                provider: None,
                runtime_chosen_by_caller: true,
                runtime_source: Some("managed route".into()),
                runtime_binding: None,
                model_chosen_by_caller: false,
                selection_inputs: Py::Dict(Vec::new()),
                selection_because: "pending native selection".into(),
            },
            context: StartContext::default(),
            selection: selection::Request {
                runtime: Some("codex".into()),
                ..selection::Request::default()
            },
            declared_workspace: None,
            local_workspace: Some(root.clone()),
            execution_mode: None,
            request_by_owner: true,
            grant: production::GrantContext::Managed(py(&seeded["context"])),
            delivered: vec!["ent-governing-a".into(), "ent-governing-b".into()],
            bridge: "mentis-mcp".into(),
            corpus: text(&seeded, "brain"),
            record: root.to_string_lossy().into_owned(),
            via: "http://127.0.0.1:8760".into(),
            project: None,
            meta: Map::new(),
            open_timeout: Duration::from_secs(20),
            cleanup_timeout: Duration::from_secs(2),
            continuity_previous: mentis_server::mars::continuity::Previous::default(),
            resumed_from: false,
            after_start_steps: Vec::new(),
            provenance: Default::default(),
        },
    )
    .unwrap();
    let lifecycle = dispatch
        .lifecycle(
            writer.clone(),
            Arc::new(Runs::new()),
            &root,
            Duration::from_secs(30),
            production::PromptRequest {
                prompt: "do the exact managed work".into(),
                continuation: None,
                turn_timeout: Some(Duration::from_secs(90)),
                admission: production::PromptAdmission::Managed {
                    reservation_id: Some("opr-native-production-reservation".into()),
                },
                on_update: Box::new(|_| {}),
            },
        )
        .unwrap();
    assert_eq!(lifecycle.run.placement.node, LOCAL);
    assert!(lifecycle.run.meta["mars/consent"].is_object());
    assert!(
        lifecycle.run.meta["mars/consent"]
            .get("runtime_rules")
            .is_none()
    );
    assert_eq!(lifecycle.start.record.id, "opr-native-production-managed");
    assert!(lifecycle.start.after_start.is_some());
    assert!(lifecycle.start.on_refusal.is_some());
    assert_eq!(
        lifecycle.prompt.reservation.as_ref().unwrap()["id"],
        "opr-native-production-reservation"
    );
    assert!(lifecycle.prompt.gate.is_none());
    writer
        .append_act(ActRecord {
            id: "opr-native-production-consent-change".into(),
            at: 1_796_300_201.0,
            actor: text(&seeded, "owner"),
            act: "consent-set".into(),
            conversation: Some(text(&seeded, "conversation")),
            turn: Some(text(&seeded, "turn")),
            caused_by: Some(text(&seeded, "request")),
            detail: Some(pyjson::dict([
                ("scope", Py::str("task")),
                ("consent", pyjson::dict([("mode", Py::str("deny"))])),
            ])),
            ..ActRecord::default()
        })
        .unwrap();
    let (mut prompt, receipt) = lifecycle.start.prepare(lifecycle.prompt).unwrap();
    let error = prompt.gate.take().unwrap()().unwrap_err();
    assert!(error.contains("consent changed"), "{error}");
    assert!(receipt.started().is_none());
    drop(receipt);
    drop(prompt);
    drop(writer);
    task.join();
    std::fs::remove_dir_all(root).unwrap();
}

fn admission_error(mode: &str, suffix: &str) -> String {
    let (root, seeded) = seed_brain(Some(mode));
    let (writer, task) = Writer::open(&root, WriterConfig::default()).unwrap();
    let run = format!("opr-native-managed-{suffix}");
    let execution = format!("exe-native-managed-{suffix}");
    let record = start(&writer, &root, &seeded, &run, &execution);
    let policy = NativeStartPolicy::from_start(&root, &record).unwrap();
    let hooks = managed::prepare(
        writer.clone(),
        &root,
        text(&seeded, "brain"),
        &record,
        py(&seeded["context"]),
        vec!["ent-governing-a".into(), "ent-governing-b".into()],
        py(&json!({"full": "f".repeat(64), "continuation": null})),
        None,
        policy,
    )
    .unwrap();
    let managed::ManagedHooks {
        check,
        after_start,
        on_refusal,
        reservation: _,
        on_delivery,
        grant: _,
    } = hooks;
    let error = writer.run(move |tx| check(tx)).unwrap_err().to_string();
    drop(after_start);
    drop(on_refusal);
    drop(on_delivery);
    drop(writer);
    task.join();
    error
}

#[test]
fn accepted_snapshot_start_reservation_and_acknowledgement_are_one_boundary() {
    let (root, seeded) = seed_brain(None);
    let (writer, task) = Writer::open(&root, WriterConfig::default()).unwrap();
    let runs = Arc::new(Runs::new());
    let run = "opr-native-managed-start";
    let execution = "exe-native-managed";
    let record = start(&writer, &root, &seeded, run, execution);
    let policy = NativeStartPolicy::from_start(&root, &record).unwrap();
    let hooks = managed::prepare(
        writer.clone(),
        &root,
        text(&seeded, "brain"),
        &record,
        py(&seeded["context"]),
        vec!["ent-governing-a".into(), "ent-governing-b".into()],
        py(&json!({"full": "f".repeat(64), "continuation": null})),
        Some("opr-native-managed-reservation".into()),
        policy,
    )
    .unwrap();
    assert_eq!(
        hooks.grant.scope,
        format!("magnet:{}", seeded["context"]["magnet"].as_str().unwrap())
    );
    assert_eq!(
        hooks.grant.delivered.as_deref(),
        Some(["ent-governing-a".into(), "ent-governing-b".into()].as_slice())
    );
    let identity = hooks.grant.identity.as_ref().unwrap();
    assert_eq!(identity.instance.as_deref(), Some(execution));
    assert_eq!(identity.run.as_deref(), Some(run));
    assert_eq!(identity.expectation.as_deref(), seeded["request"].as_str());
    let reservation = hooks.reservation.clone();
    let (mut prompt, receipt) = DurableStart {
        writer: writer.clone(),
        runs,
        record,
        active: ActiveExecution {
            reference: execution.into(),
            participant: text(&seeded, "agent"),
            conversation: Some(text(&seeded, "conversation")),
            runtime: Some("codex".into()),
            persona: None,
            for_expectation: Some(text(&seeded, "request")),
        },
        placement: Placement {
            node: "local".into(),
            runtime: "codex".into(),
            generation: 1,
        },
        check: hooks.check,
        after_start: Some(hooks.after_start),
        on_refusal: Some(hooks.on_refusal),
        grant: None,
    }
    .prepare(prompt_spec(hooks.on_delivery, reservation.clone()))
    .unwrap();
    prompt.gate.take().unwrap()().unwrap();
    assert!(receipt.started().is_some());
    assert_eq!(count(&writer, "execution-started", Some(run)), 1);
    assert_eq!(
        count(
            &writer,
            "magnet-context-execution",
            Some("opr-native-managed-reservation")
        ),
        1
    );

    (prompt.on_delivery)(&DeliveryEvidence {
        state: DeliveryState::Sent,
        reservation: Some(reservation.clone()),
        detail: None,
        acknowledged: false,
        sent_at: Some(1_796_100_101.0),
        acknowledged_at: None,
        acknowledged_by: None,
    });
    (prompt.on_delivery)(&DeliveryEvidence {
        state: DeliveryState::Supplied,
        reservation: Some(reservation.clone()),
        detail: Some("runtime result".into()),
        acknowledged: false,
        sent_at: Some(1_796_100_101.0),
        acknowledged_at: None,
        acknowledged_by: None,
    });
    (prompt.on_delivery)(&DeliveryEvidence {
        state: DeliveryState::Supplied,
        reservation: Some(reservation),
        detail: None,
        acknowledged: true,
        sent_at: Some(1_796_100_101.0),
        acknowledged_at: Some(1_796_100_102.0),
        acknowledged_by: None,
    });
    // prepared (composition, with the start) + reserved + sent + unconfirmed + supplied, as Python
    // audits a managed delivery.
    assert_eq!(count(&writer, "magnet-context-execution", None), 5);
    let plan_before = reservation_plan(&writer);
    assert!(
        plan_before
            .iter()
            .any(|line| line.contains("SEARCH operational") && line.contains("id=")),
        "{plan_before:?}"
    );

    // Ten times more unrelated history cannot turn the exact reservation lookup into a history
    // walk. Its plan stays the same point lookup on operational.id.
    for n in 0..100 {
        writer
            .append_act(ActRecord {
                id: format!("opr-native-managed-unrelated-{n:03}"),
                at: 1_796_100_200.0 + f64::from(n),
                actor: text(&seeded, "owner"),
                act: "unrelated-test-history".into(),
                detail: Some(Py::Dict(Vec::new())),
                ..ActRecord::default()
            })
            .unwrap();
    }
    assert_eq!(reservation_plan(&writer), plan_before);

    // A duplicate reservation makes the post-start append fail. The writer rolls the start back
    // with it, so there can never be a committed run without its exact first-send reservation.
    let second_run = "opr-native-managed-rolled-back";
    let second_execution = "exe-native-managed-rolled-back";
    let second = start(&writer, &root, &seeded, second_run, second_execution);
    let policy = NativeStartPolicy::from_start(&root, &second).unwrap();
    let hooks = managed::prepare(
        writer.clone(),
        &root,
        text(&seeded, "brain"),
        &second,
        py(&seeded["context"]),
        Vec::new(),
        py(&json!({"full": "f".repeat(64), "continuation": null})),
        Some("opr-native-managed-reservation".into()),
        policy,
    )
    .unwrap();
    let (mut second_prompt, _) = DurableStart {
        writer: writer.clone(),
        runs: Arc::new(Runs::new()),
        record: second,
        active: ActiveExecution {
            reference: second_execution.into(),
            participant: text(&seeded, "agent"),
            conversation: Some(text(&seeded, "conversation")),
            runtime: Some("codex".into()),
            persona: None,
            for_expectation: Some(text(&seeded, "request")),
        },
        placement: Placement {
            node: "local".into(),
            runtime: "codex".into(),
            generation: 1,
        },
        check: hooks.check,
        after_start: Some(hooks.after_start),
        on_refusal: Some(hooks.on_refusal),
        grant: None,
    }
    .prepare(prompt_spec(hooks.on_delivery, hooks.reservation))
    .unwrap();
    assert!(second_prompt.gate.take().unwrap()().is_err());
    assert_eq!(count(&writer, "execution-started", Some(second_run)), 0);

    drop(receipt);
    drop(prompt);
    drop(second_prompt);
    drop(writer);
    task.join();
}

#[test]
fn an_edit_after_the_frozen_route_refuses_and_commits_neither_start_nor_reservation() {
    let (root, seeded) = seed_brain(Some("edited"));
    let (writer, task) = Writer::open(&root, WriterConfig::default()).unwrap();
    let run = "opr-native-managed-edited";
    let execution = "exe-native-managed-edited";
    let record = start(&writer, &root, &seeded, run, execution);
    let policy = NativeStartPolicy::from_start(&root, &record).unwrap();
    let hooks = managed::prepare(
        writer.clone(),
        &root,
        text(&seeded, "brain"),
        &record,
        py(&seeded["context"]),
        Vec::new(),
        py(&json!({"full": "f".repeat(64), "continuation": null})),
        Some("opr-native-managed-edited-reservation".into()),
        policy,
    )
    .unwrap();
    let (mut prompt, receipt) = DurableStart {
        writer: writer.clone(),
        runs: Arc::new(Runs::new()),
        record,
        active: ActiveExecution {
            reference: execution.into(),
            participant: text(&seeded, "agent"),
            conversation: Some(text(&seeded, "conversation")),
            runtime: Some("codex".into()),
            persona: None,
            for_expectation: Some(text(&seeded, "request")),
        },
        placement: Placement {
            node: "local".into(),
            runtime: "codex".into(),
            generation: 1,
        },
        check: hooks.check,
        after_start: Some(hooks.after_start),
        on_refusal: Some(hooks.on_refusal),
        grant: None,
    }
    .prepare(prompt_spec(hooks.on_delivery, hooks.reservation))
    .unwrap();
    let error = prompt.gate.take().unwrap()().unwrap_err();
    assert!(error.contains("edited or deleted"), "{error}");
    assert!(receipt.started().is_none());
    assert_eq!(count(&writer, "execution-started", Some(run)), 0);
    assert_eq!(
        count(
            &writer,
            "magnet-context-execution",
            Some("opr-native-managed-edited-reservation")
        ),
        0
    );
    assert_eq!(count(&writer, "magnet-context-execution", None), 1);
    drop(receipt);
    drop(prompt);
    drop(writer);
    task.join();
}

#[test]
fn saved_perspective_is_reestablished_from_bounded_record_reads() {
    let (root, seeded) = seed_brain(Some("perspective"));
    let (writer, task) = Writer::open(&root, WriterConfig::default()).unwrap();
    let record = start(
        &writer,
        &root,
        &seeded,
        "opr-native-managed-perspective",
        "exe-native-managed-perspective",
    );
    let policy = NativeStartPolicy::from_start(&root, &record).unwrap();
    let hooks = managed::prepare(
        writer.clone(),
        &root,
        text(&seeded, "brain"),
        &record,
        py(&seeded["context"]),
        Vec::new(),
        py(&json!({"full": "f".repeat(64), "continuation": null})),
        None,
        policy,
    )
    .unwrap();
    assert_eq!(
        hooks.grant.scope,
        format!(
            "magnet-synthesis:{}",
            seeded["context"]["magnet"].as_str().unwrap()
        )
    );
    let managed::ManagedHooks {
        check,
        after_start,
        on_refusal,
        reservation: _,
        on_delivery,
        grant: _,
    } = hooks;
    writer.run(move |tx| check(tx)).unwrap();
    drop(after_start);
    drop(on_refusal);
    drop(on_delivery);

    let event_before = perspective_plan(&writer, managed::PERSPECTIVE_EVENT_READ, 3);
    let home_before = perspective_plan(&writer, managed::PERSPECTIVE_HOME_READ, 1);
    assert!(
        event_before
            .iter()
            .any(|line| line.contains("operational") && line.contains("act")),
        "{event_before:?}"
    );
    assert!(
        home_before
            .iter()
            .any(|line| line.contains("entry") && line.contains("link_from")),
        "{home_before:?}"
    );
    for n in 0..100 {
        writer
            .append_act(ActRecord {
                id: format!("opr-native-perspective-unrelated-{n:03}"),
                at: 1_796_101_000.0 + f64::from(n),
                actor: text(&seeded, "owner"),
                act: "unrelated-perspective-history".into(),
                detail: Some(Py::Dict(Vec::new())),
                ..ActRecord::default()
            })
            .unwrap();
    }
    assert_eq!(
        perspective_plan(&writer, managed::PERSPECTIVE_EVENT_READ, 3),
        event_before
    );
    assert_eq!(
        perspective_plan(&writer, managed::PERSPECTIVE_HOME_READ, 1),
        home_before
    );

    drop(writer);
    task.join();

    let (root, seeded) = seed_brain(Some("retired-perspective"));
    let (writer, task) = Writer::open(&root, WriterConfig::default()).unwrap();
    let record = start(
        &writer,
        &root,
        &seeded,
        "opr-native-managed-retired",
        "exe-native-managed-retired",
    );
    let policy = NativeStartPolicy::from_start(&root, &record).unwrap();
    let hooks = managed::prepare(
        writer.clone(),
        &root,
        text(&seeded, "brain"),
        &record,
        py(&seeded["context"]),
        Vec::new(),
        py(&json!({"full": "f".repeat(64), "continuation": null})),
        None,
        policy,
    )
    .unwrap();
    let managed::ManagedHooks {
        check,
        after_start,
        on_refusal,
        reservation: _,
        on_delivery,
        grant: _,
    } = hooks;
    let error = writer.run(move |tx| check(tx)).unwrap_err();
    assert!(error.to_string().contains("changed or is unavailable"));
    drop(after_start);
    drop(on_refusal);
    drop(on_delivery);
    drop(writer);
    task.join();
}

#[test]
fn collected_row_is_reestablished_from_its_verified_immutable_batch() {
    let (root, seeded) = seed_brain(Some("collected"));
    let (writer, task) = Writer::open(&root, WriterConfig::default()).unwrap();
    let record = start(
        &writer,
        &root,
        &seeded,
        "opr-native-managed-collected",
        "exe-native-managed-collected",
    );
    let policy = NativeStartPolicy::from_start(&root, &record).unwrap();
    let hooks = managed::prepare(
        writer.clone(),
        &root,
        text(&seeded, "brain"),
        &record,
        py(&seeded["context"]),
        Vec::new(),
        py(&json!({"full": "f".repeat(64), "continuation": null})),
        None,
        policy,
    )
    .unwrap();
    let managed::ManagedHooks {
        check,
        after_start,
        on_refusal,
        reservation: _,
        on_delivery,
        grant: _,
    } = hooks;
    writer.run(move |tx| check(tx)).unwrap();
    drop(after_start);
    drop(on_refusal);
    drop(on_delivery);

    let before = perspective_plan(&writer, managed::COLLECTION_ACT_READ, 2);
    assert!(
        before
            .iter()
            .any(|line| line.contains("ref_index") && line.contains("target")),
        "{before:?}"
    );
    for n in 0..100 {
        writer
            .append_act(ActRecord {
                id: format!("opr-native-collection-unrelated-{n:03}"),
                at: 1_796_102_000.0 + f64::from(n),
                actor: text(&seeded, "owner"),
                act: "unrelated-collection-history".into(),
                detail: Some(Py::Dict(Vec::new())),
                ..ActRecord::default()
            })
            .unwrap();
    }
    assert_eq!(
        perspective_plan(&writer, managed::COLLECTION_ACT_READ, 2),
        before
    );
    drop(writer);
    task.join();
}

#[test]
fn changed_definition_and_corrupt_retained_batch_are_refused() {
    let changed = admission_error("configuration-changed", "changed-definition");
    assert!(changed.contains("definition changed"), "{changed}");
    let corrupt = admission_error("collected-corrupt", "corrupt-collection");
    assert!(corrupt.contains("collected record changed"), "{corrupt}");
}

#[test]
fn selected_post_still_belongs_to_the_magnet_conversation() {
    let (root, seeded) = seed_brain(Some("post-reference"));
    let (writer, task) = Writer::open(&root, WriterConfig::default()).unwrap();
    let record = start(
        &writer,
        &root,
        &seeded,
        "opr-native-managed-post",
        "exe-native-managed-post",
    );
    let policy = NativeStartPolicy::from_start(&root, &record).unwrap();
    let hooks = managed::prepare(
        writer.clone(),
        &root,
        text(&seeded, "brain"),
        &record,
        py(&seeded["context"]),
        Vec::new(),
        py(&json!({"full": "f".repeat(64), "continuation": null})),
        None,
        policy,
    )
    .unwrap();
    let managed::ManagedHooks {
        check,
        after_start,
        on_refusal,
        reservation: _,
        on_delivery,
        grant: _,
    } = hooks;
    writer.run(move |tx| check(tx)).unwrap();
    drop(after_start);
    drop(on_refusal);
    drop(on_delivery);
    let before = perspective_plan(&writer, managed::POST_HOME_READ, 1);
    assert!(
        before
            .iter()
            .any(|line| line.contains("entry") && line.contains("link_from")),
        "{before:?}"
    );
    for n in 0..100 {
        writer
            .append_act(ActRecord {
                id: format!("opr-native-post-unrelated-{n:03}"),
                at: 1_796_103_000.0 + f64::from(n),
                actor: text(&seeded, "owner"),
                act: "unrelated-post-history".into(),
                detail: Some(Py::Dict(Vec::new())),
                ..ActRecord::default()
            })
            .unwrap();
    }
    assert_eq!(
        perspective_plan(&writer, managed::POST_HOME_READ, 1),
        before
    );
    drop(writer);
    task.join();
}
