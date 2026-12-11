//! `asked_with` (`runs.asked_with`) against Python's own on a Brain Python writes: at every step,
//! for every run, Rust's answer is Python's byte for byte as JSON (`json.dumps`), and every
//! statement it runs is an indexed search.
//!
//! - **Persona**: from the start act's detail, from its grant (`authority.persona`), from the newest
//!   assignment naming one (of two at one time, the earlier), none at all; a Persona entry's name,
//!   a Persona no entry holds; `persona_from` only where the request recorded the same Persona.
//! - **generation**: a finding below a request, and one below that.
//! - **follow_up**: the origin's, an agent's own word ignored, the owner's continuation, the
//!   owner's follow-up handed on, the newest in write order.
//!
//! The seeded record also holds historical run consent (requests carrying `consent`, the owner's
//! `consent-set` acts, tools allowed for one run): retired on 2026-12-10, it is read by neither
//! side, and no run's line presents it.

#[path = "../../mentis-rules/tests/support/mod.rs"]
mod support;

use mentis_ops::acts::Act;
use mentis_ops::asked::{DISCOVERED_ON_TURN, ENTRY_BODY, asked_with};
use mentis_ops::working::ACT_BY_ID;
use mentis_record::{Brain, BrainOpener, Flow, Param, ReadClass, RecordReader, Value};
use serde_json::Value as Json;

const PYTHON: &str = r#"
import json, os, sys
import mentis.api as api
from mentis.spine import migrations
from mentis.operational.runs import asked_with
from mentis.conversation.owner import _owner
brain, what = sys.argv[1], sys.argv[2]
if migrations.plan(brain).get("migrations"):
    migrations.apply(brain, allow_breaking=True)
corpus = api.open_corpus(brain)
cv = api.brain(corpus).conversations
state = brain + "/asked-ids.json"
place = os.path.dirname(brain)
try:
    ids = json.load(open(state))
except FileNotFoundError:
    ids = {}
def act(name, **kw):
    kw.setdefault("conversation", ids.get("conv"))
    ids[name] = cv.record_act(**kw)
def d(*parts):
    path = os.path.join(place, *parts)
    os.makedirs(path, exist_ok=True)
    return path
step = what.split(":", 1)[1] if what.startswith("write:") else None
if step == "1":
    ids["owner"] = _owner(cv) or cv.create_participant("@Owner", about="the owner")
    ids["lead"] = cv.create_participant("@Lead", about="an agent")
    ids["conv"] = cv.open_conversation("Asked with")
    ids["P1"] = cv.define_persona("Builder", "builds")
    ids["P2"] = cv.define_persona("Reviewer", "reviews")
    ws, sub, repo = d("ws1"), d("ws1", "sub"), d("repo")
    # a directory link: a junction on Windows, which needs no privilege (a symlink needs
    # SeCreateSymbolicLinkPrivilege, WinError 1314 without it); a symlink elsewhere
    if os.name == "nt":
        import _winapi
        _winapi.CreateJunction(sub, os.path.join(place, "link"))
    else:
        os.symlink(sub, os.path.join(place, "link"))
    ids["T1"] = cv.say(ids["conv"], ids["owner"],
                       [{"type": "text", "text": "Please"}, {"type": "text", "text": "Cite sources, the up-to-date ones"}])
    ids["T2"] = cv.say(ids["conv"], ids["lead"], [{"type": "text", "text": "found something"}])
    act("A", actor=ids["owner"], act="expectation-recorded", turn=ids["T1"],
        detail={"expects": "work", "follow_up": {"depth": 2}, "persona": ids["P1"],
                "persona_from": "addressed",
                "consent": {"mode": "task", "workspaces": [ws + "/", "  " + ws]},
                "repository": {"path": repo}})
    act("B", actor=ids["lead"], act="expectation-recorded", caused_by=ids["A"],
        detail={"follow_up": "unrestricted", "persona": ids["P2"],
                "consent": {"mode": "all", "workspaces": [os.path.join(place, "link")],
                            "categories": ["read", "git", "network"]}})
    act("F", actor=ids["lead"], act="expectation-recorded", caused_by=ids["B"], turn=ids["T2"],
        detail={"consent": "ask"})
    act("FD", actor=ids["lead"], act="work-discovered", turn=ids["T2"], about=[ids["F"]])
    act("G", actor=ids["lead"], act="expectation-recorded", caused_by=ids["F"], turn=ids["T2"],
        detail={})
    act("GD", actor=ids["lead"], act="work-discovered", turn=ids["T2"], about=["x" + ids["G"]])
    act("R1", actor=ids["lead"], act="execution-started", caused_by=ids["A"], execution="exe-1", turn=ids["T1"],
        detail={"persona": ids["P1"], "workspace": d("ws1", "run")})
    act("R2", actor=ids["lead"], act="execution-started", caused_by=ids["B"], execution="exe-2",
        detail={"authority": {"persona": ids["P2"]}, "workspace": d("elsewhere")})
    act("AS1", actor=ids["owner"], act="expectation-assigned", caused_by=ids["F"],
        about=[ids["lead"]], detail={"persona": ids["P1"]})
    act("R3", actor=ids["lead"], act="execution-started", caused_by=ids["F"], execution="exe-3",
        detail={})
    act("R4", actor=ids["lead"], act="execution-started", execution="exe-4", detail={"persona": ""})
    act("R5", actor=ids["lead"], act="execution-started", caused_by=ids["G"], execution="exe-5",
        detail={"persona": "ent-no-such-persona"})
elif step == "2":
    # the owner's later words, on the task, by continuation and by a handed follow-up
    act("S1", actor=ids["owner"], act="consent-set", caused_by=ids["A"],
        detail={"scope": "task", "consent": {"mode": "deny", "workspaces": [d("ws1")]}})
    act("S2", actor=ids["owner"], act="consent-set", caused_by=ids["A"],
        detail={"scope": "task", "research": False})
    act("S3", actor=ids["lead"], act="consent-set", caused_by=ids["A"],
        detail={"scope": "task", "consent": {"mode": "all"}})
    act("C1", actor=ids["owner"], act="expectation-recorded", caused_by=ids["B"],
        detail={"follow_up": {"depth": 3}, "consent": {"mode": "task", "categories": []}})
    act("Q", actor=ids["owner"], act="expectation-recorded", detail={"follow_up": "unrestricted",
        "consent": {"mode": "task", "workspaces": ["relative/path"]}})
    act("H", actor=ids["lead"], act="follow-up-attached", caused_by=ids["F"],
        detail={"request": ids["Q"]})
    act("AS2", actor=ids["owner"], act="expectation-assigned", caused_by=ids["F"],
        about=[ids["lead"]], detail={"persona": ids["P2"]})
    act("U1", actor=ids["owner"], act="consent-set", caused_by=ids["R1"],
        detail={"scope": "run", "allow_tools": ["Bash", "Edit", "Bash"]})
    act("U2", actor=ids["owner"], act="consent-set", caused_by=ids["R1"],
        detail={"scope": "run", "revoke_tools": ["Bash"], "allow_tools": ["Write"]})
    act("E2", actor=ids["lead"], act="result-returned", caused_by=ids["R2"], execution="exe-2",
        detail={"runtime_evidence": {"consent_applied": {"mode": "task"}}})
elif step == "3":
    os.makedirs(os.path.join(place, "keys", ".env"), exist_ok=True)
    home = os.path.expanduser("~")
    act("S4", actor=ids["owner"], act="consent-set", caused_by=ids["A"],
        detail={"consent": {"mode": "task", "workspaces": [d("ws1"), d("repo")],
                            "categories": ["read", "edit"]}})
    act("S5", actor=ids["owner"], act="consent-set", caused_by=ids["A"],
        detail={"scope": "task", "research": 1})
    act("K", actor=ids["owner"], act="expectation-recorded", turn=ids["T2"],
        detail={"consent": {"mode": "task", "workspaces": [os.path.join(place, "keys", ".env")]},
                "follow_up": {"depth": 0}})
    act("KR", actor=ids["lead"], act="execution-started", caused_by=ids["K"], execution="exe-6",
        detail={"workspace": "relative"})
    act("M", actor=ids["owner"], act="expectation-recorded",
        detail={"consent": {"mode": "task", "workspaces": [home, os.path.join(place, "none")]},
                "follow_up": {"depth": True}})
    act("MR", actor=ids["lead"], act="execution-started", caused_by=ids["M"], execution="exe-7",
        detail={})
    act("N", actor=ids["owner"], act="expectation-recorded",
        detail={"consent": {"mode": "ask", "workspaces": [d("ws1")]}})
    act("NC", actor=ids["lead"], act="expectation-recorded", caused_by=ids["N"],
        detail={"consent": {"mode": "ask", "workspaces": [os.path.join(place, "none")]}})
    act("NR", actor=ids["lead"], act="execution-started", caused_by=ids["NC"], execution="exe-8",
        detail={"workspace": d("ws1", "deeper")})
elif step == "4":
    # B now waits on work it delegated: `_delegated` has something to say of it
    act("W", actor=ids["lead"], act="expectation-recorded", caused_by=ids["B"],
        detail={"returns_to": ids["B"]})
elif step == "5":
    # A asks: a decision, an input, a run's permission question, a decision answered; it awaits W,
    # which now runs, and a child that returned
    act("WR", actor=ids["lead"], act="execution-started", caused_by=ids["W"], execution="exe-9",
        detail={})
    act("D1", actor=ids["lead"], act="expectation-recorded", caused_by=ids["A"], turn=ids["T1"],
        about=[ids["owner"]], detail={"expects": "decision"})
    act("I1", actor=ids["lead"], act="expectation-recorded", caused_by=ids["A"], turn=ids["T1"],
        about=[ids["owner"]], detail={"expects": "input"})
    act("PF", actor=ids["lead"], act="decision-form", caused_by=ids["A"], turn=ids["T1"],
        detail={"permission": True})
    act("PQ", actor=ids["lead"], act="expectation-recorded", caused_by=ids["A"], turn=ids["T1"],
        about=[ids["owner"]], detail={"expects": "decision", "form": ids["PF"]})
    act("D2", actor=ids["lead"], act="expectation-recorded", caused_by=ids["A"], turn=ids["T1"],
        about=[ids["owner"]], detail={"expects": "decision"})
    act("D2M", actor=ids["owner"], act="expectation-met", caused_by=ids["D2"], detail={})
    act("AW", actor=ids["lead"], act="work-awaited", caused_by=ids["A"], about=[ids["W"]])
    act("C2", actor=ids["lead"], act="expectation-recorded", caused_by=ids["A"], turn=ids["T1"],
        about=[ids["lead"]], detail={"returns_to": ids["A"]})
    act("C2R", actor=ids["lead"], act="execution-started", caused_by=ids["C2"], execution="exe-10",
        detail={})
    act("C2E", actor=ids["lead"], act="result-returned", caused_by=ids["C2R"], execution="exe-10",
        detail={})
    act("C3", actor=ids["lead"], act="expectation-recorded", caused_by=ids["B"], turn=ids["T1"],
        about=[ids["owner"]], detail={"returns_to": ids["B"]})
    act("C3R", actor=ids["lead"], act="execution-started", caused_by=ids["C3"], execution="exe-11",
        detail={})
    act("C3E", actor=ids["lead"], act="delivery-failed", caused_by=ids["C3R"], execution="exe-11",
        because="it failed", detail={"terminal": "failed"})
    act("C3M", actor=ids["lead"], act="work-reassigned", caused_by=ids["C3"], detail={})
elif step == "6":
    # A awaits work that is not delegated to it: whether that wait is over is `_stop_walk`'s
    act("AW2", actor=ids["lead"], act="work-awaited", caused_by=ids["A"], about=[ids["K"]])
elif step == "7":
    # K's open run KR ends and stops; A awaits SW1 -> SW2 -> pending continuation SW2C, plus a cycle
    act("KE", actor=ids["lead"], act="result-returned", caused_by=ids["KR"], execution="exe-6",
        detail={})
    act("SW1", actor=ids["owner"], act="expectation-recorded", turn=ids["T1"], detail={})
    act("SW1R", actor=ids["lead"], act="execution-started", caused_by=ids["SW1"], execution="exe-s1",
        detail={})
    act("SW1E", actor=ids["lead"], act="result-returned", caused_by=ids["SW1R"], execution="exe-s1",
        detail={})
    act("SW2", actor=ids["owner"], act="expectation-recorded", turn=ids["T1"], detail={})
    act("SW2R", actor=ids["lead"], act="execution-started", caused_by=ids["SW2"], execution="exe-s2",
        detail={})
    act("SW2E", actor=ids["lead"], act="result-returned", caused_by=ids["SW2R"], execution="exe-s2",
        detail={})
    act("AW_S1_S2", actor=ids["lead"], act="work-awaited", caused_by=ids["SW1"], about=[ids["SW2"]])
    act("SW2C", actor=ids["owner"], act="expectation-recorded", caused_by=ids["SW2"], turn=ids["T1"],
        detail={})
    act("SW2CA", actor=ids["owner"], act="authority-granted", caused_by=ids["SW2C"],
        detail={"origin": ids["SW2"], "operations": ["delegate"]})
    act("AW_S1", actor=ids["lead"], act="work-awaited", caused_by=ids["A"], about=[ids["SW1"]])
    # Mutual wait cycle (CY1 <-> CY2), both ended: reads as still waiting
    act("CY1", actor=ids["owner"], act="expectation-recorded", turn=ids["T1"], detail={})
    act("CY1R", actor=ids["lead"], act="execution-started", caused_by=ids["CY1"], execution="exe-cy1",
        detail={})
    act("CY1E", actor=ids["lead"], act="result-returned", caused_by=ids["CY1R"], execution="exe-cy1",
        detail={})
    act("CY2", actor=ids["owner"], act="expectation-recorded", turn=ids["T1"], detail={})
    act("CY2R", actor=ids["lead"], act="execution-started", caused_by=ids["CY2"], execution="exe-cy2",
        detail={})
    act("CY2E", actor=ids["lead"], act="result-returned", caused_by=ids["CY2R"], execution="exe-cy2",
        detail={})
    act("AW_CY12", actor=ids["lead"], act="work-awaited", caused_by=ids["CY1"], about=[ids["CY2"]])
    act("AW_CY21", actor=ids["lead"], act="work-awaited", caused_by=ids["CY2"], about=[ids["CY1"]])
    act("AW_CY", actor=ids["lead"], act="work-awaited", caused_by=ids["A"], about=[ids["CY1"]])
elif step == "8":
    # SW2C runs and ends, but SW1 arms a detached helper (unreported -> still moving);
    # also a withdrawn returns_to work whose run ended (stopped via _stop_walk)
    act("SW2CR", actor=ids["lead"], act="execution-started", caused_by=ids["SW2C"], execution="exe-s2c",
        detail={})
    act("SW2CE", actor=ids["lead"], act="result-returned", caused_by=ids["SW2CR"], execution="exe-s2c",
        detail={})
    act("DA1", actor=ids["lead"], act="detached-armed", caused_by=ids["SW1"], turn=ids["T1"],
        detail={"what": "build", "result_location": "out.txt"})
    act("WR1", actor=ids["lead"], act="expectation-recorded", caused_by=ids["A"], turn=ids["T1"],
        detail={"returns_to": ids["A"]})
    act("WR1R", actor=ids["lead"], act="execution-started", caused_by=ids["WR1"], execution="exe-wr1",
        detail={})
    act("WR1E", actor=ids["lead"], act="result-returned", caused_by=ids["WR1R"], execution="exe-wr1",
        detail={})
    act("WR1W", actor=ids["owner"], act="expectation-met", caused_by=ids["WR1"],
        detail={"withdrawn": True})
    act("AW_WR1", actor=ids["lead"], act="work-awaited", caused_by=ids["A"], about=[ids["WR1"]])
elif step == "9":
    # DA1 reports -> SW1 stops and leaves outstanding; CY1 stays outstanding
    act("DA1R", actor=ids["lead"], act="detached-reported", caused_by=ids["SW1"], turn=ids["T1"],
        detail={"operation": ids["DA1"], "result": "succeeded"})
if step:
    json.dump(ids, open(state, "w"))
elif what == "activity":
    from mentis import web
    st = web._State(brain, place)
    print(json.dumps(web._routes(st, "/api/activity", {}, None, "GET")), flush=True)
    os._exit(0)
elif what.startswith("working:"):
    from mentis.operational.runs import working
    parts = what.split(":", 2)
    held = json.loads(parts[2]) if len(parts) > 2 else {}
    class Agents:
        def agents_runs(self):
            return held
    w = working(cv, Agents(), now=float(parts[1]))
    print(json.dumps({**w, "draining": None, "dispatches_held": 0}))
else:
    for name in sorted(ids):
        start = cv._act(ids[name])
        if start and start["act"] == "execution-started":
            print(name, ids[name], json.dumps(asked_with(cv, start)), sep="\t")
"#;

fn python(brain: &std::path::Path, what: &str) -> String {
    let done = support::python()
        .arg("-c")
        .arg(PYTHON)
        .arg(brain)
        .arg(what)
        .env("TZ", "UTC")
        .output()
        .expect("Python starts");
    assert!(
        done.status.success(),
        "{}",
        String::from_utf8_lossy(&done.stderr)
    );
    String::from_utf8(done.stdout).unwrap()
}

fn act(brain: &dyn RecordReader, id: &str) -> Act {
    let mut scope = brain.read_scope(ReadClass::Background).unwrap();
    let mut out = None;
    scope
        .query(ACT_BY_ID, &[Param::Text(id)], &mut |row| {
            out = Some(Act::read(row, 0)?);
            Ok(Flow::Stop)
        })
        .unwrap();
    out.expect("the act is recorded")
}

#[test]
fn asked_with_says_what_python_says_at_every_step() {
    let brain_dir = support::changed_seed(env!("CARGO_TARGET_TMPDIR").as_ref(), "asked-with");
    for step in ["1", "2", "3"] {
        python(&brain_dir, &format!("write:{step}"));
        let said = python(&brain_dir, "read");
        let brain = Brain::open(&brain_dir).unwrap();
        let mut runs = 0;
        for line in said.lines() {
            let [name, id, theirs] = line.splitn(3, '\t').collect::<Vec<_>>()[..] else {
                panic!("{line}");
            };
            let start = act(&brain, id);
            let mut scope = brain.read_scope(ReadClass::Background).unwrap();
            let ours = asked_with(scope.as_mut(), &start)
                .unwrap_or_else(|e| panic!("step {step}, run {name}: {e:?}"))
                .dumps();
            if ours != theirs {
                let (o, t): (Json, Json) = (
                    serde_json::from_str(&ours).unwrap(),
                    serde_json::from_str(theirs).unwrap(),
                );
                panic!("step {step}, run {name}:\n ours   {o:#}\n theirs {t:#}");
            }
            runs += 1;
        }
        assert!(runs >= 5, "step {step}: {said}");
        if step == "1" {
            let r3: Json = serde_json::from_str(
                said.lines()
                    .find(|l| l.starts_with("R3\t"))
                    .unwrap()
                    .splitn(3, '\t')
                    .nth(2)
                    .unwrap(),
            )
            .unwrap();
            assert_eq!(r3["generation"], 1, "F is a finding; B and A are not");
            let r1: Json = serde_json::from_str(
                said.lines()
                    .find(|l| l.starts_with("R1\t"))
                    .unwrap()
                    .splitn(3, '\t')
                    .nth(2)
                    .unwrap(),
            )
            .unwrap();
            assert_eq!(r1["persona_name"], "Builder");
            assert_eq!(r1["persona_from"], "addressed");
            assert!(r1.get("consent").is_none(), "run consent is retired: {r1}");
        }
    }
}

/// How SQLite says it runs `sql`, on this Brain.
fn plan(brain: &dyn RecordReader, sql: &str, params: &[Param<'_>]) -> Vec<String> {
    let explain: &'static str = Box::leak(format!("EXPLAIN QUERY PLAN {sql}").into_boxed_str());
    let mut scope = brain.read_scope(ReadClass::Background).unwrap();
    let mut steps = Vec::new();
    scope
        .query(explain, params, &mut |row| {
            if let Value::Text(step) = row.value(3)? {
                steps.push(String::from_utf8(step.to_vec()).unwrap());
            }
            Ok(Flow::Continue)
        })
        .unwrap();
    steps
}

#[test]
fn every_statement_asked_with_adds_searches_an_index() {
    let brain_dir = support::changed_seed(env!("CARGO_TARGET_TMPDIR").as_ref(), "asked-plan");
    let brain = Brain::open(&brain_dir).unwrap();
    for (sql, params, table) in [
        (
            DISCOVERED_ON_TURN,
            vec![Param::Text("t"), Param::Text("\"x\"")],
            "operational",
        ),
        (ENTRY_BODY, vec![Param::Text("ent-x")], "entry"),
    ] {
        let steps = plan(&brain, sql, &params);
        assert!(
            steps.iter().all(|step| !step.starts_with("SCAN")),
            "{sql}: {steps:#?}"
        );
        assert!(
            steps
                .iter()
                .any(|step| step.starts_with(&format!("SEARCH {table} USING"))),
            "{sql}: {steps:#?}"
        );
    }
}

/// The whole `/api/working` answer, at every step: Python's `working` (nothing held, in UTC) and
/// Rust's [`Working`], byte for byte, within its budget, with what each request waits on
/// (`_delegated`): a delegated child not started, running, returned and failed then sent on; a
/// decision asked and one answered; an input; a run's permission question, which the work never
/// waits on; awaited delegated work. One run is held here, with its feed's workers. Awaited work
/// that isn't delegated (step 6) is Python's.
#[test]
fn the_full_working_answer_is_python_s_with_what_waits_on_delegated_work() {
    use mentis_ops::activity::{Activity, ActivityArgs};
    use mentis_ops::overlay::RunObservations;
    use mentis_ops::pyjson::Py;
    use mentis_ops::working::{Utc, Working, WorkingArgs};
    use mentis_ops::working_views::Registry;
    use mentis_ops::{ReadOp, ReadRequest};
    use std::sync::Arc;

    const NOW: f64 = 1_795_873_507.25;
    let brain_dir = support::changed_seed(env!("CARGO_TARGET_TMPDIR").as_ref(), "working-full");
    let views = Arc::new(Registry::new(1));
    let ask = |brain: &dyn RecordReader, held: &RunObservations| {
        let mut scope = brain.read_scope(ReadClass::Background).unwrap();
        let request = ReadRequest {
            args: WorkingArgs {
                runs: views.clone(),
                observed: Arc::new(held.clone()),
                active: Arc::new(Vec::new()),
                now: NOW,
                zone: Arc::new(Utc),
                draining: Py::None,
                dispatches_held: 0,
            },
            cursor: None,
            limit: None,
            deadline: std::time::Instant::now() + std::time::Duration::from_secs(60),
        };
        let answer = Working.read(scope.as_mut(), &request);
        let used = scope.statements();
        // at most 32 rows here, none more than four requests deep
        let bound = mentis_ops::working::statements_for(32, 4);
        assert!(used <= bound, "{used} statements, at most {bound}");
        answer.map(|mut read| read.rows.pop().unwrap().0.dumps())
    };
    let mut waited = Vec::new();
    for step in ["1", "2", "3", "4", "5", "6", "7", "8", "9"] {
        python(&brain_dir, &format!("write:{step}"));
        // R1 is held here, with a runtime-native worker in its feed
        let ids: Json =
            serde_json::from_slice(&std::fs::read(brain_dir.join("asked-ids.json")).unwrap())
                .unwrap();
        let r1 = ids["R1"].as_str().unwrap();
        let observation = format!(
            r#"{{"run": "{r1}", "instance": "inst-1", "opened_at": 1.5, "performing_since": 2.5, "last_event": {{"kind": "tool_call", "at": 3.5, "what": "tool_call: Read x (in_progress)"}}, "ended_at": null, "stop": null, "outcome": null, "permission": null, "permissions": [], "activity": "Read x", "activity_at": 3.5, "workers": [{{"id": "tool-w", "title": "Agent: look", "status": "in_progress", "started_at": 3.0, "at": 3.5, "model": "sonnet", "tool_calls": 2, "calls_seen": 1, "now": "Read x"}}], "running": true}}"#
        );
        let held = RunObservations(vec![serde_json::from_str(&observation).unwrap()]);
        let theirs = python(
            &brain_dir,
            &format!("working:{NOW}:{{\"{r1}\": {observation}}}"),
        );
        let brain = Brain::open(&brain_dir).unwrap();
        let theirs_json: Json = serde_json::from_str(&theirs).unwrap();
        let waits = theirs_json["open"]
            .as_array()
            .unwrap()
            .iter()
            .chain(theirs_json["ended"].as_array().unwrap())
            .any(|row| !row["delegated"].is_null());
        let activity = |brain: &dyn RecordReader| {
            let mut scope = brain.read_scope(ReadClass::Background).unwrap();
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_secs_f64();
            let request = ReadRequest {
                args: ActivityArgs {
                    working: WorkingArgs {
                        runs: views.clone(),
                        observed: Arc::new(RunObservations::default()),
                        active: Arc::new(Vec::new()),
                        now,
                        zone: Arc::new(Utc),
                        draining: Py::None,
                        dispatches_held: 0,
                    },
                },
                cursor: None,
                limit: None,
                deadline: std::time::Instant::now() + std::time::Duration::from_secs(60),
            };
            let answer = Activity.read(scope.as_mut(), &request);
            assert!(scope.statements() <= mentis_ops::activity::statements_for(32, 4, 0));
            answer.map(|mut read| read.rows.pop().unwrap().0.dumps())
        };
        match activity(&brain) {
            Ok(ours) => {
                let theirs = python(&brain_dir, "activity");
                if ours.trim() != theirs.trim() {
                    let (o, t): (Json, Json) = (
                        serde_json::from_str(&ours).unwrap(),
                        serde_json::from_str(&theirs).unwrap(),
                    );
                    panic!("activity, step {step}:\n ours   {o:#}\n theirs {t:#}");
                }
            }
            Err(other) => panic!("activity, step {step}: {other:?}"),
        }
        match ask(&brain, &held) {
            Ok(ours) => {
                if ours.trim() != theirs.trim() {
                    let o: Json = serde_json::from_str(&ours).unwrap();
                    panic!("step {step}:\n ours   {o:#}\n theirs {theirs_json:#}");
                }
                assert!(
                    theirs_json["open"].as_array().unwrap().len() >= 4,
                    "step {step}"
                );
                if waits {
                    waited.push(step);
                }
            }
            Err(other) => panic!("step {step}: {other:?}"),
        }
        let r1_row = theirs_json["open"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["run"] == r1)
            .unwrap();
        assert_eq!(r1_row["state"], "running", "step {step}: {r1_row:#}");
        assert_eq!(r1_row["workers"][0]["model"], "sonnet");
        if step == "5" {
            let a = theirs_json["open"]
                .as_array()
                .unwrap()
                .iter()
                .find(|row| row["delegated"]["words"].as_str().is_some_and(|w| w.contains("decision")))
                .unwrap_or_else(|| panic!("A waits on its decision: {theirs_json:#}"));
            let outstanding = a["delegated"]["outstanding"].as_array().unwrap().len();
            assert_eq!(outstanding, 3, "D1, I1 and W: {a:#}");
        }
        if step == "9" {
            let a = theirs_json["open"]
                .as_array()
                .unwrap()
                .iter()
                .find(|row| row["delegated"]["words"].as_str().is_some_and(|w| w.contains("decision")))
                .unwrap_or_else(|| panic!("A waits on its decision: {theirs_json:#}"));
            let out: Vec<&str> = a["delegated"]["outstanding"]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(|v| v.as_str())
                .collect();
            assert!(!out.contains(&ids["K"].as_str().unwrap()), "K stopped: {a:#}");
            assert!(!out.contains(&ids["SW1"].as_str().unwrap()), "SW1 stopped: {a:#}");
            assert!(!out.contains(&ids["WR1"].as_str().unwrap()), "WR1 stopped: {a:#}");
            assert!(out.contains(&ids["CY1"].as_str().unwrap()), "CY1 cycle still waiting: {a:#}");
        }
    }
    assert_eq!(
        waited,
        ["4", "5", "6", "7", "8", "9"],
        "Rust answered, byte for byte, what waits (including _stop_walk)"
    );
}
