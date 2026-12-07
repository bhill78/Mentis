//! Operations' native read boundary, on disposable Brains made entirely by Rust.
use mentis_record::pyjson::{self, Py};
use mentis_record::write::{ActRecord, Writer, WriterConfig};
use mentis_record::{Brain, BrainOpener, Flow, Param, ReadClass, RecordReader};
use mentis_server::front::{self, Config, snapshot::Snapshots};
use mentis_server::handlers::ops_board::{ITEM_MOST, LiveSources, RESPONSE_MOST, answer_with_live};
use mentis_server::handlers::{self, Ask, Context, Reply};
use mentis_server::mars::runs::Runs;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::sync::{Arc, atomic::AtomicBool};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

const PATH: &str = "/fluid/api/operations/board";

/// The statement trace the query-plan test reads. The trace is decided once per process, at its
/// first statement, so it is set here, before any test of this binary opens a connection (each
/// starts with `fixture`), as `door_query_plans.rs` does for its own: the gate sets no
/// `WORKLOAD_TRACE_DIR`, and the test must not depend on the caller's environment.
fn trace_dir() -> &'static Path {
    static DIR: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    DIR.get_or_init(|| {
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("ops-board-trace");
        std::fs::create_dir_all(&dir).unwrap();
        // SAFETY: set once, before any connection of this binary is opened (every test starts
        // in `fixture`, which comes here first). Statements are kept whole, as
        // `door_query_plans.rs` keeps them: the bench's 400-character cut leaves the Operations
        // snapshot's longer queries unplannable ("incomplete input").
        unsafe {
            std::env::set_var("WORKLOAD_TRACE_DIR", &dir);
            std::env::set_var("WORKLOAD_TRACE_WHOLE", "1");
        }
        dir
    })
}

fn fixture(name: &str, n: usize) -> PathBuf {
    trace_dir();
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("ops-board-{name}-{stamp}"));
    assert!(
        !dir.exists(),
        "use a fresh generated fixture name: {}",
        dir.display()
    );
    std::fs::create_dir_all(&dir).unwrap();
    let root = dir.join("brain");
    Brain::create(&root).unwrap();
    let (owner, conversation) = mentis_install::initialize_new_brain(&root).unwrap();
    if n > 0 {
        let (writer, task) = Writer::open(&root, WriterConfig::default()).unwrap();
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs_f64();
        for i in 0..n {
            writer.append_act(ActRecord {id:format!("opr-ops{i:09}"),at:now+i as f64/100.0,
                actor:owner.clone(),act:"expectation-recorded".into(),conversation:Some(conversation.clone()),
                about:Some(Py::List(vec![Py::str(&owner)])),
                detail:Some(pyjson::loads(&json!({"expects":"request","question":format!("Operation {i}"),"request":format!("Operation {i}")}).to_string()).unwrap()),
                ..ActRecord::default()}).unwrap();
        }
        drop(writer);
        task.join();
    }
    root
}

fn context(root: &Path) -> Context {
    let record: Arc<dyn RecordReader> = Arc::new(Brain::open(root).unwrap());
    let runs = Arc::new(Runs::new());
    runs.native_drain(None, 0);
    let current = mentis_ops::current_work::CurrentWork::new();
    current.set_projector(mentis_server::work_items::KeptItems::new(
        root.to_path_buf(),
    ));
    Context {
        dist: root.join("no-dist"),
        brain: root.into(),
        brain_key: front::brain::key(root, &*record),
        record,
        snapshots: Arc::new(Snapshots::held_without_record_for_server_test(runs)),
        window: Arc::new(mentis_ops::window::Window::new(root, root)),
        runs: Arc::new(mentis_ops::working_views::Registry::new(1)),
        needs_you: Arc::new(mentis_ops::working_views::Registry::new(1)),
        current_work: current,
    }
}
fn ask(query: &str) -> Ask {
    Ask {
        gone: Arc::new(AtomicBool::new(false)),
        method: "GET".into(),
        path: PATH.into(),
        query: query.into(),
        headers: vec![],
    }
}
fn parsed(reply: Reply) -> (u16, Value) {
    match reply {
        Reply::Answer { status, body, .. } => {
            assert!(body.len() <= RESPONSE_MOST);
            (status, serde_json::from_slice(&body).unwrap())
        }
        other => panic!("native Operations did not answer: {other:?}"),
    }
}
fn get(ctx: &Context, q: &str) -> (u16, Value) {
    parsed((handlers::find("ops-board").unwrap().answer)(ctx, &ask(q)))
}

// The native drawer derives Git stages. Enrichment must never invoke it, even
// when a future projector implementation adds more file-backed detail.
struct NoDrawer(Arc<dyn mentis_ops::current_work::items::Projector>);
impl mentis_ops::current_work::items::Projector for NoDrawer {
    fn project(
        &self,
        scope: &mut dyn mentis_record::ReadScope,
        trunks: &[Arc<mentis_ops::acts::Act>],
        now: f64,
        relations: &Arc<mentis_ops::current_work::relations::Relations>,
    ) -> Result<Vec<mentis_ops::current_work::items::Projected>, mentis_ops::OpError> {
        self.0.project(scope, trunks, now, relations)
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
        _scope: &mut dyn mentis_record::ReadScope,
        _trunk: &Arc<mentis_ops::acts::Act>,
        _now: f64,
        _relations: &Arc<mentis_ops::current_work::relations::Relations>,
    ) -> Result<Py, String> {
        panic!("Operations must not enter the filesystem-capable native drawer projector")
    }
}

#[test]
fn record_enrichment_never_enters_the_filesystem_capable_drawer() {
    let root = fixture("no-drawer", 1);
    let ctx = context(&root);
    let projector = ctx.current_work.projector().unwrap();
    ctx.current_work
        .set_projector(Arc::new(NoDrawer(projector)));
    let (status, snapshot) = get(&ctx, "window=all&enrich=1");
    assert_eq!(status, 200, "{snapshot}");
    let item = &snapshot["mentis"]["items"][0];
    assert_eq!(item["detail_status"], "available");
    assert!(item["detail"]["workflow_names"].is_array());
    assert!(item["detail"]["timing"].is_object());
    assert!(
        item["detail"]["executions_scope"]
            .as_str()
            .unwrap()
            .contains("held active")
    );
}

#[test]
fn native_work_paginates_and_detail_budget_does_not_drop_work() {
    let root = fixture("work", 20);
    let ctx = context(&root);
    let (status, first) = get(&ctx, "window=all&limit=7&enrich=0");
    assert_eq!(status, 200, "{first}");
    assert_eq!(first["meta"]["pagination"]["total"], 20);
    assert_eq!(first["mentis"]["items"].as_array().unwrap().len(), 7);
    assert_eq!(first["meta"]["pagination"]["next_offset"], 7);
    let (_, second) = get(&ctx, "window=all&limit=7&offset=7&enrich=0");
    let a = first["mentis"]["items"].as_array().unwrap();
    let b = second["mentis"]["items"].as_array().unwrap();
    assert!(
        a.iter()
            .all(|a| b.iter().all(|b| a["expectation"] != b["expectation"]))
    );
    let (_, all) = get(&ctx, "window=all&limit=200");
    assert_eq!(all["mentis"]["items"].as_array().unwrap().len(), 20);
    assert_eq!(all["meta"]["pagination"]["enriched"], 12);
    assert!(all["meta"]["pagination"]["next_offset"].is_null());
    assert!(
        !all["mentis"]["conversations"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert!(!all["mentis"]["participants"].as_array().unwrap().is_empty());
    for item in all["mentis"]["items"].as_array().unwrap() {
        assert!(item["column_reason"].is_string());
        assert!(item["wait_category"].is_string());
        assert!(item["state_duration"].is_null() || item["state_duration"].get("basis").is_some());
        assert!(
            item["matched_jobs"].is_null(),
            "unknown is not observed empty"
        );
    }
}

#[test]
fn invalid_queries_cannot_select_a_url_path_or_unbounded_page() {
    let root = fixture("queries", 0);
    let ctx = context(&root);
    for q in [
        "base_url=http://127.0.0.1:9/",
        "url=file:///secret",
        "path=C:/secret",
        "window=forever",
        "limit=0",
        "limit=201",
        "limit=9999999999999999999999999999",
        "offset=10001",
        "limit=-1",
        "limit=2&limit=3",
        "enrich=2",
        "limit=1%ff",
        "viewer=other",
    ] {
        let (status, body) = get(&ctx, q);
        assert_eq!(status, 400, "{q}: {body}");
    }
    let (_, empty) = get(&ctx, "window=all");
    assert_eq!(empty["mentis"]["items"], json!([]));
    assert!(empty["mentis"]["machines_inventory"]["machines"][0]["measured"]["cpu_pct"].is_null());
    assert!(empty["mentis"]["machines_inventory"]["queued_jobs"].is_null());
    assert_eq!(
        empty["mentis"]["machines_inventory"]["sources"]["jobs_reported"],
        false
    );
    assert_eq!(ITEM_MOST, 200);
}

#[test]
fn held_machine_facts_are_slim_and_allocations_are_not_measured_usage() {
    let root = fixture("machines", 1);
    let ctx = context(&root);
    let owner = mentis_ops::window::classify::owner_of(
        ctx.record
            .read_scope(ReadClass::Foreground)
            .unwrap()
            .as_mut(),
    )
    .unwrap()
    .unwrap();
    let (writer, task) = Writer::open(&root, WriterConfig::default()).unwrap();
    writer
        .append_act(ActRecord {
            id: "opr-ops-armed".into(),
            actor: owner,
            act: "detached-armed".into(),
            at: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_secs_f64(),
            caused_by: Some("opr-ops000000000".into()),
            detail: Some(
                pyjson::loads(r#"{"what":"Fixture compile","result_location":"fixture-only","deadline_s":600}"#)
                    .unwrap(),
            ),
            ..ActRecord::default()
        })
        .unwrap();
    drop(writer);
    task.join();
    let live = LiveSources {
        server: Some(json!({"code":{"commit":"abc"},"draining":null,"credentials":"SECRET"})),
        jobs: Some(
            json!({"running":[{"operation":"opr-ops-armed","node":"node-a","cpus":2,"memory_mb":512,"env":{"token":"SECRET"},"workspace":"C:/SECRET"}],"queued":[],"held_for_owner":[]}),
        ),
        nodes: Some(vec![
            json!({"node":"node-a","label":"Build machine","linked":true,"facts":{"jobs":{"slots":4,"cpus":8,"memoryMb":4096,"platform":"windows-x64"},"secret":"SECRET"}}),
        ]),
        execution: Some(
            json!({"runtimes":[{"kind":"codex","present":true,"version":"2","credentials":"SECRET"}]}),
        ),
        capacity: Some(
            json!({"capacity":{"codex":{"windows":[{"label":"weekly","used_fraction":0.25}]}}}),
        ),
        external: Some(vec![
            json!({"node":"local","machine":"Mentis Server Host","linked":true,"external":null}),
            json!({"node":"node-a","machine":"Build machine","linked":true,"received_at":1.0e12,
                "external":{"format":1,"sequence":1,"sources":[{"source_id":"lanes","adapter":"git_v1",
                "observed_at":1,"state":"ready","truncated":false,"more":null,"records":[{"kind":"git",
                "id":"coord","branch":null,"head":null,"detached":false,"moved_at":null,"last_action":null}]}]}}),
        ]),
    };
    let (status, snap) = parsed(answer_with_live(&ctx, &ask("window=all"), live));
    assert_eq!(status, 200);
    assert_eq!(
        snap["mentis"]["items"][0]["wait_category"],
        "active_execution"
    );
    assert_eq!(
        snap["mentis"]["items"][0]["matched_jobs"][0]["node"],
        "node-a"
    );
    let said = snap.to_string();
    assert!(!said.contains("SECRET"), "{said}");
    // External activity is its own view beside Work, per machine; none is ever a zero.
    assert_eq!(snap["external"]["state"], "ready");
    assert_eq!(snap["external"]["machines"][0]["state"], "not_configured");
    assert_eq!(snap["external"]["machines"][1]["state"], "reported");
    assert_eq!(snap["external"]["sources"][0]["report"]["records"][0]["id"], "coord");
    assert_eq!(snap["external"]["sources"][0]["machine"], "Build machine");
    let m = &snap["mentis"]["machines_inventory"]["machines"][1];
    assert_eq!(m["name"], "Build machine");
    assert_eq!(m["allocated"]["slots_used"], 1);
    assert_eq!(m["allocated"]["slots_pct"], 25.0);
    assert!(m["measured"]["cpu_pct"].is_null());
    assert_eq!(
        snap["mentis"]["machines_inventory"]["machines"][0]["runtimes"][0]["quota_windows"][0]["used_pct"],
        25.0
    );
}

fn position(ctx: &Context) -> mentis_record::Position {
    ctx.record
        .read_scope(ReadClass::Foreground)
        .unwrap()
        .position()
}
fn rows(ctx: &Context) -> Vec<i64> {
    let mut scope = ctx.record.read_scope(ReadClass::Foreground).unwrap();
    let mut out = vec![];
    for sql in [
        "SELECT COUNT(*) FROM entry",
        "SELECT COUNT(*) FROM operational",
        "SELECT COUNT(*) FROM delivery",
    ] {
        scope
            .query(sql, &[], &mut |r| {
                out.push(r.value(0)?.integer().unwrap());
                Ok(Flow::Continue)
            })
            .unwrap();
    }
    out
}

// Hash the chained records through SQLite, never open the database as a file.
fn chain_digest(ctx: &Context) -> Vec<u8> {
    let mut digest = Sha256::new();
    let mut scope = ctx.record.read_scope(ReadClass::Foreground).unwrap();
    for sql in [
        "SELECT hash FROM entry ORDER BY seq",
        "SELECT hash FROM operational ORDER BY seq",
        "SELECT hash FROM delivery ORDER BY seq",
    ] {
        scope
            .query(sql, &[], &mut |r| {
                digest.update(r.value(0)?.text().unwrap_or("").as_bytes());
                Ok(Flow::Continue)
            })
            .unwrap();
    }
    digest.finalize().to_vec()
}

#[test]
fn snapshot_writes_nothing_and_warm_queries_do_not_scan_chained_tables() {
    let root = fixture("read-only", 3);
    let ctx = context(&root);
    let (status, _) = get(&ctx, "window=all");
    assert_eq!(status, 200);
    let at = position(&ctx);
    let counts = rows(&ctx);
    let before = chain_digest(&ctx);
    let manifest = std::fs::read(root.join("mentis-corpus.json")).ok();
    let log = trace_dir().join(format!("trace-{}.log", std::process::id()));
    let trace_before = std::fs::read_to_string(&log).unwrap().len();
    for q in ["window=all", "window=24h&enrich=0", "window=7d&limit=1"] {
        assert_eq!(get(&ctx, q).0, 200);
    }
    let trace = std::fs::read_to_string(&log).unwrap();
    let statements: std::collections::BTreeSet<&str> = trace[trace_before..]
        .lines()
        .filter_map(|l| l.splitn(3, '\t').nth(2))
        .filter(|s| s.starts_with("SELECT") || s.starts_with("WITH"))
        .collect();
    assert!(!statements.is_empty());
    let mut plans = 0;
    for sql in statements {
        let max = sql
            .split('?')
            .skip(1)
            .filter_map(|s| {
                s.chars()
                    .take_while(char::is_ascii_digit)
                    .collect::<String>()
                    .parse::<usize>()
                    .ok()
            })
            .max()
            .unwrap_or(0);
        let count = if max == 0 {
            sql.matches('?').count()
        } else {
            max
        };
        let params = vec![Param::Null; count];
        let sql: &'static str = Box::leak(format!("EXPLAIN QUERY PLAN {sql}").into_boxed_str());
        let mut scope = ctx.record.read_scope(ReadClass::Foreground).unwrap();
        scope
            .query(sql, &params, &mut |r| {
                let detail = r.value(3)?.text().unwrap_or("").to_ascii_uppercase();
                for table in ["ENTRY", "OPERATIONAL", "DELIVERY"] {
                    assert!(
                        !detail.contains(&format!("SCAN {table}")),
                        "{detail}: {sql}"
                    );
                }
                Ok(Flow::Continue)
            })
            .unwrap();
        plans += 1;
    }
    println!("Operations warm read: {plans} distinct query plans, no chained table scans");
    assert_eq!(position(&ctx), at);
    assert_eq!(rows(&ctx), counts);
    assert_eq!(chain_digest(&ctx), before);
    assert_eq!(
        std::fs::read(root.join("mentis-corpus.json")).ok(),
        manifest
    );
    assert_eq!(
        std::fs::metadata(root.join("corpus.db-wal"))
            .map(|m| m.len())
            .unwrap_or(0),
        0
    );
}

async fn send(addr: std::net::SocketAddr, headers: &str) -> (u16, Value) {
    let mut s = TcpStream::connect(addr).await.unwrap();
    s.write_all(
        format!("GET {PATH} HTTP/1.1\r\nHost: ops.example\r\n{headers}Connection: close\r\n\r\n")
            .as_bytes(),
    )
    .await
    .unwrap();
    let mut bytes = vec![];
    s.read_to_end(&mut bytes).await.unwrap();
    let split = bytes.windows(4).position(|b| b == b"\r\n\r\n").unwrap();
    let status = std::str::from_utf8(&bytes[..split])
        .unwrap()
        .split_whitespace()
        .nth(1)
        .unwrap()
        .parse()
        .unwrap();
    (status, serde_json::from_slice(&bytes[split + 4..]).unwrap())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn fresh_brain_has_owner_client_and_worker_gates_without_python() {
    let root = fixture("front", 0);
    let dir = root.parent().unwrap();
    let token = "operations-owner-token";
    let digest: String = Sha256::digest(token.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    std::fs::write(
        dir.join("brain.owner-auth.json"),
        json!({"format":1,"install":"ops","passphrase":{},
        "sessions":[{"sha256":digest,"expires":4_000_000_000_u64,"kind":"bearer"}]})
        .to_string(),
    )
    .unwrap();
    let reader = front::brain::open::<front::brain::Opener>(&root).unwrap();
    let running = front::start_with(
        Config {
            brain: root.clone(),
            workspace: dir.into(),
            host: "127.0.0.1".into(),
            port: 0,
            upstream: "127.0.0.1:1".parse().unwrap(),
            dist: dir.join("no-dist"),
            route_table: Some(
                Path::new(env!("CARGO_MANIFEST_DIR")).join("route-table.no-python.json"),
            ),
            secret: "ops-front".into(),
            drain_limit: Duration::from_secs(2),
            mars: vec!["not-installed".into()],
            lanes: None,
            public_origin: Some("https://ops.example".into()),
        },
        reader,
    )
    .await
    .unwrap();
    let address = running.address;
    let serving = tokio::spawn(running.serve());
    assert_eq!(send(address, "X-Mentis-Client: 1\r\n").await.0, 401);
    assert_eq!(
        send(address, &format!("Authorization: Bearer {token}\r\n"))
            .await
            .0,
        403
    );
    let signed = format!("Authorization: Bearer {token}\r\nX-Mentis-Client: 1\r\n");
    assert_eq!(
        send(address, &format!("{signed}X-Mentis-Worker: fake\r\n"))
            .await
            .0,
        403
    );
    let (status, snapshot) = send(address, &signed).await;
    assert_eq!(status, 200, "{snapshot}");
    assert!(snapshot["mentis"]["items"].is_array());
    assert!(front::owner::read_gated("GET", PATH));
    serving.abort();
    let _ = serving.await;
}
