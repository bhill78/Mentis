//! `/api/working` and `/api/activity` past the sizes they once forwarded at (64 open runs, a
//! 32-deep lineage, 64 live executions): Rust answers them itself, byte for byte with Python's,
//! in statements linear in what it shows, and every statement it runs searches an index.

#[path = "../../mentis-rules/tests/support/mod.rs"]
mod support;

use std::collections::BTreeMap;
use std::sync::Arc;

use mentis_ops::activity::{self, Activity, ActivityArgs};
use mentis_ops::overlay::{ActiveExecution, RunObservations};
use mentis_ops::pyjson::Py;
use mentis_ops::working::{self, Utc, Working, WorkingArgs};
use mentis_ops::working_views::Registry;
use mentis_ops::{ReadOp, ReadRequest};
use mentis_record::{
    Brain, BrainOpener, Flow, Param, Position, ReadClass, ReadScope, RecordError, RecordReader, Row, Value,
};
use serde_json::Value as Json;

const RUNS: usize = 70;
const DEPTH: usize = 40;
const LIVE: usize = 70;

const PYTHON: &str = r#"
import json, os, sys
import mentis.api as api
from mentis.spine import migrations
from mentis.conversation import Execution
from mentis.conversation.owner import _owner
brain, what = sys.argv[1], sys.argv[2]
if migrations.plan(brain).get("migrations"):
    migrations.apply(brain, allow_breaking=True)
state = brain + "/scale-ids.json"
if what == "write":
    cv = api.brain(api.open_corpus(brain)).conversations
    owner = _owner(cv) or cv.create_participant("@Owner", about="the owner")
    conv = cv.open_conversation("At scale")
    turn = cv.say(conv, owner, [{"type": "text", "text": "go"}])
    chain, prev = [], None
    for i in range(int(sys.argv[3])):
        prev = cv.record_act(actor=owner, act="expectation-recorded", conversation=conv,
                             turn=turn, caused_by=prev, detail={"expects": "work"})
        chain.append(prev)
    agents = [cv.create_participant(f"@Agent{i}", about="an agent")
              for i in range(int(sys.argv[4]))]
    for i, who in enumerate(agents):
        cv.record_act(actor=who, act="execution-started", conversation=conv, turn=turn,
                      caused_by=chain[-1 - (i % 3)], execution=f"exe-{i}", detail={})
    json.dump({"conv": conv, "agents": agents}, open(state, "w"))
    print(json.dumps({"conv": conv, "agents": agents}))
elif what.startswith("working:"):
    from mentis.operational.runs import working
    cv = api.brain(api.open_corpus(brain)).conversations
    class Agents:
        def agents_runs(self):
            return {}
    w = working(cv, Agents(), now=float(what.split(":", 1)[1]))
    print(json.dumps({**w, "draining": None, "dispatches_held": 0}))
elif what == "activity":
    from mentis import web
    ids = json.load(open(state))
    st = web._State(brain, os.path.dirname(brain))
    for i, who in enumerate(ids["agents"]):
        st.cv._executions[f"live-{i}"] = Execution(
            reference=f"live-{i}", participant=who, conversation=ids["conv"], runtime="claude")
    print(json.dumps(web._routes(st, "/api/activity", {}, None, "GET")), flush=True)
    os._exit(0)
"#;

fn python(brain: &std::path::Path, args: &[&str]) -> String {
    let done = support::python()
        .arg("-c")
        .arg(PYTHON)
        .arg(brain)
        .args(args)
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

/// A parameter as it was bound, kept to ask SQLite how the statement runs.
#[derive(Clone, Debug)]
enum Owned {
    Null,
    Integer(i64),
    Real(f64),
    Text(String),
}

/// A scope that notes every statement it runs, with the first parameters it was run with.
struct Noting<'a> {
    inner: &'a mut dyn ReadScope,
    seen: BTreeMap<&'static str, Vec<Owned>>,
}

impl ReadScope for Noting<'_> {
    fn position(&self) -> Position {
        self.inner.position()
    }

    fn query(
        &mut self,
        sql: &'static str,
        params: &[Param<'_>],
        each: &mut dyn FnMut(&dyn Row) -> Result<Flow, RecordError>,
    ) -> Result<(), RecordError> {
        self.seen.entry(sql).or_insert_with(|| {
            params
                .iter()
                .map(|p| match p {
                    Param::Null => Owned::Null,
                    Param::Integer(n) => Owned::Integer(*n),
                    Param::Real(r) => Owned::Real(*r),
                    Param::Text(t) => Owned::Text((*t).to_owned()),
                })
                .collect()
        });
        self.inner.query(sql, params, each)
    }

    fn statements(&self) -> u32 {
        self.inner.statements()
    }
}

/// Every step of SQLite's plan for `sql` that reads a whole table of the record: a `SCAN` of
/// `operational` or `entry`, under its own name or an alias the statement gives it.
fn whole_table_reads(brain: &dyn RecordReader, sql: &str, params: &[Owned]) -> Vec<String> {
    let explain: &'static str = Box::leak(format!("EXPLAIN QUERY PLAN {sql}").into_boxed_str());
    let bound: Vec<Param<'_>> = params
        .iter()
        .map(|p| match p {
            Owned::Null => Param::Null,
            Owned::Integer(n) => Param::Integer(*n),
            Owned::Real(r) => Param::Real(*r),
            Owned::Text(t) => Param::Text(t),
        })
        .collect();
    let mut names = vec!["operational".to_owned(), "entry".to_owned()];
    let words: Vec<&str> = sql.split_whitespace().collect();
    for pair in words.windows(2) {
        let alias = pair[1].trim_end_matches([',', ')']);
        if matches!(pair[0], "operational" | "entry")
            && alias.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
            && !matches!(
                alias.to_ascii_uppercase().as_str(),
                "WHERE" | "ON" | "JOIN" | "ORDER" | "GROUP" | "LIMIT" | "UNION" | "AS" | ""
            )
        {
            names.push(alias.to_owned());
        }
    }
    let mut scope = brain.read_scope(ReadClass::Background).unwrap();
    let mut out = Vec::new();
    scope
        .query(explain, &bound, &mut |row| {
            if let Value::Text(step) = row.value(3)? {
                let step = String::from_utf8(step.to_vec()).unwrap();
                let scanned = step
                    .strip_prefix("SCAN ")
                    .and_then(|rest| rest.split_whitespace().next());
                if scanned.is_some_and(|name| names.iter().any(|n| n == name)) {
                    out.push(step);
                }
            }
            Ok(Flow::Continue)
        })
        .unwrap();
    out
}

fn request<A>(args: A) -> ReadRequest<A> {
    ReadRequest {
        args,
        cursor: None,
        limit: None,
        deadline: std::time::Instant::now() + std::time::Duration::from_secs(120),
    }
}

#[test]
fn more_runs_deeper_lineage_and_more_live_executions_than_the_old_caps_are_answered_here() {
    const NOW: f64 = 1_795_873_507.25;
    let brain_dir = support::changed_seed(env!("CARGO_TARGET_TMPDIR").as_ref(), "working-scale");
    let ids: Json = serde_json::from_str(&python(
        &brain_dir,
        &["write", &DEPTH.to_string(), &RUNS.to_string()],
    ))
    .unwrap();
    let conv = ids["conv"].as_str().unwrap().to_owned();
    let active: Vec<ActiveExecution> = ids["agents"]
        .as_array()
        .unwrap()
        .iter()
        .enumerate()
        .map(|(i, who)| ActiveExecution {
            reference: format!("live-{i}"),
            participant: who.as_str().unwrap().to_owned(),
            conversation: Some(conv.clone()),
            runtime: Some("claude".into()),
            persona: None,
            for_expectation: None,
        })
        .collect();
    assert!(RUNS > 64 && DEPTH > 32 && active.len() == LIVE && LIVE > 64);

    let brain = Brain::open(&brain_dir).unwrap();
    let views = Arc::new(Registry::new(1));
    let args = |now: f64, active: Vec<ActiveExecution>| WorkingArgs {
        runs: views.clone(),
        observed: Arc::new(RunObservations::default()),
        active: Arc::new(active),
        now,
        zone: Arc::new(Utc),
        draining: Py::None,
        dispatches_held: 0,
    };
    let mut seen: BTreeMap<&'static str, Vec<Owned>> = BTreeMap::new();

    // the full `/api/working`
    let theirs = python(&brain_dir, &[&format!("working:{NOW}")]);
    let mut scope = brain.read_scope(ReadClass::Background).unwrap();
    let mut noting = Noting {
        inner: scope.as_mut(),
        seen: BTreeMap::new(),
    };
    let ours = Working
        .read(&mut noting, &request(args(NOW, Vec::new())))
        .unwrap_or_else(|e| panic!("Rust answers it: {e:?}"))
        .rows
        .pop()
        .unwrap()
        .0
        .dumps();
    let used = noting.statements();
    seen.append(&mut noting.seen);
    drop(scope);
    let theirs_json: Json = serde_json::from_str(&theirs).unwrap();
    let rows = theirs_json["open"].as_array().unwrap().len() + theirs_json["ended"].as_array().unwrap().len();
    assert_eq!(theirs_json["open"].as_array().unwrap().len(), RUNS);
    if ours.trim() != theirs.trim() {
        let o: Json = serde_json::from_str(&ours).unwrap();
        panic!("working:\n ours   {o:#}\n theirs {theirs_json:#}");
    }
    let bound = working::statements_for(rows as u32, DEPTH as u32);
    assert!(used <= bound, "{used} statements, at most {bound}");

    // `/api/activity`, with a live execution for every agent
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs_f64();
    let mut scope = brain.read_scope(ReadClass::Background).unwrap();
    let mut noting = Noting {
        inner: scope.as_mut(),
        seen: BTreeMap::new(),
    };
    let ours = Activity
        .read(
            &mut noting,
            &request(ActivityArgs {
                working: args(now, active),
            }),
        )
        .unwrap_or_else(|e| panic!("Rust answers it: {e:?}"))
        .rows
        .pop()
        .unwrap()
        .0
        .dumps();
    let used = noting.statements();
    seen.append(&mut noting.seen);
    drop(scope);
    let theirs = python(&brain_dir, &["activity"]);
    if ours.trim() != theirs.trim() {
        let (o, t): (Json, Json) = (
            serde_json::from_str(&ours).unwrap(),
            serde_json::from_str(&theirs).unwrap(),
        );
        panic!("activity:\n ours   {o:#}\n theirs {t:#}");
    }
    let bound = activity::statements_for(RUNS as u32, DEPTH as u32, LIVE as u32);
    assert!(used <= bound, "{used} statements, at most {bound}");

    // and no statement of either reads a whole table
    assert!(seen.len() > 10, "{seen:#?}");
    for (sql, params) in &seen {
        let scans = whole_table_reads(&brain, sql, params);
        assert!(scans.is_empty(), "{sql}: {scans:#?}");
    }
}
