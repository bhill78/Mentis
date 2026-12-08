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
use std::collections::BTreeSet;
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
    // Every fixture item is open: a small history page never drops one (D1).
    let (status, first) = get(&ctx, "window=all&limit=7&enrich=0");
    assert_eq!(status, 200, "{first}");
    let page = &first["meta"]["pagination"];
    assert_eq!(page["total"], 20);
    assert_eq!(page["open_total"], 20);
    assert_eq!(page["open_returned"], 20);
    assert_eq!(page["open_omitted"], 0);
    assert_eq!(page["history_total"], 0);
    assert_eq!(first["mentis"]["items"].as_array().unwrap().len(), 20);
    assert!(page["next_offset"].is_null());
    // D3: the live runs the Machines view counts are in the snapshot for the Monitor.
    assert!(
        first["mentis"]["working"]["open"].is_array(),
        "{}",
        first["mentis"]["working"]
    );
    assert_eq!(page["has_more"], false);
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
        // D2: outside the enrichment budget too, the workflow read is made: an array (possibly
        // empty, "no named workflow"), never null ("not read").
        assert!(item["workflows"].is_array(), "{item}");
    }
}

fn write_acts(root: &Path, acts: Vec<ActRecord>) {
    let (writer, task) = Writer::open(root, WriterConfig::default()).unwrap();
    for act in acts {
        writer.append_act(act).unwrap();
    }
    drop(writer);
    task.join();
}
fn owner_and_conversation(ctx: &Context) -> (String, String) {
    let mut scope = ctx.record.read_scope(ReadClass::Foreground).unwrap();
    let owner = mentis_ops::window::classify::owner_of(scope.as_mut())
        .unwrap()
        .unwrap();
    let (_, all) = get(ctx, "window=all&enrich=0");
    let conversation = all["mentis"]["conversations"][0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    (owner, conversation)
}
fn request(
    id: &str,
    at: f64,
    owner: &str,
    conversation: &str,
    about: Option<&str>,
    question: &str,
) -> ActRecord {
    ActRecord {
        id: id.into(),
        at,
        actor: owner.into(),
        act: "expectation-recorded".into(),
        conversation: Some(conversation.into()),
        about: about.map(|a| Py::List(vec![Py::str(a)])),
        detail: Some(
            pyjson::loads(
                &json!({"expects":"request","question":question,"request":question}).to_string(),
            )
            .unwrap(),
        ),
        ..ActRecord::default()
    }
}
fn now_s() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs_f64()
}
fn ids(snapshot: &Value) -> Vec<String> {
    snapshot["mentis"]["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["expectation"].as_str().unwrap().to_owned())
        .collect()
}

#[test]
fn every_open_item_is_on_the_first_page_and_only_history_is_paged() {
    let root = fixture("history-pages", 6);
    let ctx = context(&root);
    let (owner, conversation) = owner_and_conversation(&ctx);
    let now = now_s();
    let mut acts = Vec::new();
    for i in 0..10 {
        let id = format!("opr-done{i:09}");
        acts.push(request(
            &id,
            now + 1.0 + i as f64 / 100.0,
            &owner,
            &conversation,
            Some(&owner),
            &format!("Finished {i}"),
        ));
        acts.push(ActRecord {
            id: format!("opr-met{i:010}"),
            at: now + 2.0 + i as f64 / 100.0,
            actor: owner.clone(),
            act: "expectation-met".into(),
            conversation: Some(conversation.clone()),
            caused_by: Some(id),
            ..ActRecord::default()
        });
    }
    write_acts(&root, acts);
    let ctx = context(&root);
    let (status, first) = get(&ctx, "window=all&limit=4&enrich=0");
    assert_eq!(status, 200, "{first}");
    let page = &first["meta"]["pagination"];
    assert_eq!(page["open_total"], 6, "{page}");
    assert_eq!(page["open_returned"], 6);
    assert_eq!(page["history_total"], 10, "{page}");
    assert_eq!(page["history_returned"], 4);
    assert_eq!(page["has_more"], true);
    assert_eq!(page["next_offset"], 4);
    assert_eq!(page["total"], 16);
    let first_ids = ids(&first);
    assert_eq!(first_ids.len(), 10);
    let unique: std::collections::BTreeSet<_> = first_ids.iter().collect();
    assert_eq!(unique.len(), first_ids.len(), "no item twice");
    // Native order (GROUPS: needs_you, in_flight, completed, returned, unknown): the group index
    // never goes backwards. History is not necessarily after every open group.
    let rank = |g: &str| {
        ["needs_you", "in_flight", "completed", "returned", "unknown"]
            .iter()
            .position(|x| *x == g)
            .unwrap()
    };
    let groups: Vec<usize> = first["mentis"]["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| rank(i["group"].as_str().unwrap()))
        .collect();
    assert!(groups.windows(2).all(|w| w[0] <= w[1]), "{groups:?}");
    // Later pages carry history only, never an open item again, and never repeat history.
    let (_, second) = get(&ctx, "window=all&limit=4&offset=4&enrich=0");
    let page2 = &second["meta"]["pagination"];
    assert_eq!(page2["open_returned"], 0);
    assert_eq!(page2["history_returned"], 4);
    assert_eq!(page2["next_offset"], 8);
    let (_, third) = get(&ctx, "window=all&limit=4&offset=8&enrich=0");
    assert_eq!(third["meta"]["pagination"]["history_returned"], 2);
    assert_eq!(third["meta"]["pagination"]["has_more"], false);
    assert!(third["meta"]["pagination"]["next_offset"].is_null());
    let mut history: Vec<String> = first_ids
        .iter()
        .filter(|i| i.starts_with("opr-done"))
        .cloned()
        .collect();
    history.extend(ids(&second));
    history.extend(ids(&third));
    let unique: std::collections::BTreeSet<_> = history.iter().collect();
    assert_eq!(
        unique.len(),
        10,
        "every completed item exactly once over the pages: {history:?}"
    );
}

#[test]
fn the_window_never_drops_work_that_needs_the_owner_through_the_ops_route() {
    let root = fixture("window-needs-you", 0);
    let ctx = context(&root);
    let (owner, conversation) = owner_and_conversation(&ctx);
    let old = now_s() - 10.0 * 86400.0;
    write_acts(
        &root,
        vec![
            request(
                "opr-oldowed000001",
                old,
                &owner,
                &conversation,
                Some(&owner),
                "An old ask that is owed to the owner",
            ),
            request(
                "opr-oldidle000001",
                old + 1.0,
                &owner,
                &conversation,
                Some("ent-somebodyelse"),
                "An old ask owed to somebody else",
            ),
        ],
    );
    let ctx = context(&root);
    for window in ["24h", "48h", "7d"] {
        let (status, snap) = get(&ctx, &format!("window={window}&enrich=0"));
        assert_eq!(status, 200, "{snap}");
        let ids = ids(&snap);
        assert!(
            ids.contains(&"opr-oldowed000001".to_owned()),
            "{window}: needs-you work dropped: {ids:?}"
        );
        assert!(
            !ids.contains(&"opr-oldidle000001".to_owned()),
            "{window}: idle work kept: {ids:?}"
        );
        assert!(
            snap["mentis"]["scope"]["left_out"].as_u64().unwrap() >= 1,
            "{window}: left-out work is counted"
        );
    }
    let (_, all) = get(&ctx, "window=all&enrich=0");
    assert!(ids(&all).contains(&"opr-oldidle000001".to_owned()));
}

#[test]
fn page_work_bounds_open_items_explicitly_and_never_silently() {
    use mentis_server::handlers::ops_board::{OPEN_MOST, page_work};
    // Native order: needs_you, in_flight, completed, returned, unknown.
    let mut all: Vec<Value> = (0..3)
        .map(|i| json!({"expectation":format!("ny-{i}"),"group":"needs_you"}))
        .collect();
    all.extend((0..OPEN_MOST).map(|i| json!({"expectation":format!("idle-{i}"),"group":"in_flight","stage":"not_started","state":"owed"})));
    all.extend((0..5).map(|i| json!({"expectation":format!("done-{i}"),"group":"completed"})));
    all.push(json!({"expectation":"returned-0","group":"returned","stage":"ended"}));
    all.push(json!({"expectation":"unknown-0","group":"unknown","stage":"unknown"}));
    let (items, page) = page_work(&all, 0, 2);
    assert_eq!(page["open_total"], OPEN_MOST + 5);
    assert_eq!(page["open_returned"], OPEN_MOST);
    assert_eq!(page["open_omitted"], 5, "the remainder is declared");
    assert_eq!(
        page["open_omitted_by_signal"],
        json!({"needs_you":0,"moving":0,"owed":0,"blocked":0,"returned_not_met":0,"ended":0,"not_started_or_parked":5}),
        "only the least signalling are left out, and the count says which"
    );
    assert_eq!(page["history_total"], 5);
    assert_eq!(items.len(), OPEN_MOST + 2);
    let ids: Vec<&str> = items
        .iter()
        .map(|i| i["expectation"].as_str().unwrap())
        .collect();
    for kept in ["ny-0", "ny-1", "ny-2", "returned-0", "unknown-0"] {
        assert!(ids.contains(&kept), "{kept} dropped");
    }
    // Emitted in native order: needs you, in flight, the completed page, returned, unknown.
    assert_eq!(&ids[..3], &["ny-0", "ny-1", "ny-2"]);
    assert_eq!(
        &ids[ids.len() - 4..],
        &["done-0", "done-1", "returned-0", "unknown-0"]
    );
    let (later, page) = page_work(&all, 4, 2);
    assert_eq!(page["open_returned"], 0);
    assert_eq!(page["open_omitted"], 0);
    assert_eq!(page["history_returned"], 1);
    assert_eq!(page["has_more"], false);
    assert_eq!(
        later,
        vec![json!({"expectation":"done-4","group":"completed"})]
    );
}

#[test]
fn the_open_bound_keeps_the_one_running_item_among_many_not_started() {
    use mentis_server::handlers::ops_board::{OPEN_MOST, page_work};
    // Newest first, as native: hundreds of not-started items, then the only running one, then a
    // blocked one and one owed a review, all in in_flight.
    let mut all: Vec<Value> = (0..OPEN_MOST + 40)
        .map(|i| json!({"expectation":format!("idle-{i}"),"group":"in_flight","stage":"not_started","state":"unassigned"}))
        .collect();
    all.push(json!({"expectation":"running","group":"in_flight","stage":"building","state":"running","executions":{"running":1}}));
    all.push(json!({"expectation":"blocked","group":"in_flight","stage":"blocked","state":"failed","executions":{"failed":1}}));
    all.push(json!({"expectation":"review","group":"in_flight","stage":"awaiting_review","state":"claim-pending"}));
    let (items, page) = page_work(&all, 0, 60);
    let ids: Vec<&str> = items
        .iter()
        .map(|i| i["expectation"].as_str().unwrap())
        .collect();
    for kept in ["running", "blocked", "review"] {
        assert!(ids.contains(&kept), "{kept} dropped by the bound");
    }
    assert_eq!(page["open_omitted"], 43);
    assert_eq!(page["open_omitted_by_signal"]["not_started_or_parked"], 43);
    assert_eq!(page["open_omitted_by_signal"]["moving"], 0);
    // What the board counts from these items: the running one is Active.
    let item = items
        .iter()
        .find(|i| i["expectation"] == "running")
        .unwrap();
    let (category, _, _) =
        mentis_ops::ops_view::classify_wait_state(item, None, &json!({}), &json!({}));
    assert_eq!(category, "active_execution");
}

#[test]
fn work_returned_without_its_outcome_ranks_as_returned_whatever_its_group() {
    use mentis_server::handlers::ops_board::{OPEN_MOST, open_signal, page_work};
    // At window=all the native list files returned work under in_flight.
    let returned = json!({"expectation":"ended-returned","group":"in_flight","stage":"ended","state":"returned"});
    let not_met = json!({"expectation":"not-met","group":"in_flight","stage":"ended","state":"claimed-not-met"});
    let ended = json!({"expectation":"ended","group":"in_flight","stage":"ended","state":"ended"});
    let parked = json!({"expectation":"parked-returned","group":"in_flight","stage":"parked","state":"returned"});
    let idle = json!({"expectation":"idle","group":"in_flight","stage":"not_started","state":"unassigned"});
    for v in [&returned, &not_met] {
        assert_eq!(open_signal(v), 4, "returned not met: {v}");
    }
    assert_eq!(open_signal(&json!({"group":"returned","stage":"ended"})), 4);
    assert_eq!(open_signal(&ended), 5, "ended");
    // The board shows a parked item as Queued/Parked, and it is ranked and worded so.
    assert_eq!(open_signal(&parked), 6);
    assert_eq!(open_signal(&idle), 6);
    let mut all: Vec<Value> = (0..OPEN_MOST)
        .map(|i| json!({"expectation":format!("idle-{i}"),"group":"in_flight","stage":"not_started","state":"unassigned"}))
        .collect();
    all.push(returned);
    all.push(ended);
    all.push(
        json!({"expectation":"parked-only","group":"in_flight","stage":"parked","state":"owed"}),
    );
    let (items, page) = page_work(&all, 0, 60);
    for kept in ["ended-returned", "ended"] {
        assert!(
            items.iter().any(|i| i["expectation"] == kept),
            "{kept} kept over not-started work"
        );
    }
    // What is left out is worded by what it is.
    assert_eq!(page["open_omitted"], 3);
    assert_eq!(page["open_omitted_by_signal"]["returned_not_met"], 0);
    assert_eq!(page["open_omitted_by_signal"]["ended"], 0);
    assert_eq!(page["open_omitted_by_signal"]["not_started_or_parked"], 3);
}

fn blocked_item(id: &str) -> Value {
    json!({"expectation":id,"group":"in_flight","stage":"blocked","state":"failed","executions":{"failed":1}})
}

#[test]
fn ended_work_never_outranks_blocked_work_at_the_bound() {
    use mentis_server::handlers::ops_board::{OPEN_MOST, page_work};
    // Native order: newest first, and ended work is newer than the one blocked item.
    let mut all: Vec<Value> = (0..OPEN_MOST + 20)
        .map(|i| json!({"expectation":format!("ended-{i}"),"group":"in_flight","stage":"ended","state":"returned"}))
        .collect();
    all.push(blocked_item("the-blocked-one"));
    let (items, page) = page_work(&all, 0, 60);
    assert!(
        items.iter().any(|i| i["expectation"] == "the-blocked-one"),
        "blocked work dropped"
    );
    assert_eq!(page["open_omitted"], 21);
    assert_eq!(page["open_omitted_by_signal"]["blocked"], 0);
    assert_eq!(page["open_omitted_by_signal"]["returned_not_met"], 21);
}

#[test]
fn every_item_a_narrow_board_shows_is_kept_when_the_bound_applies() {
    use mentis_ops::ops_view::classify_wait_state;
    use mentis_server::handlers::ops_board::{OPEN_MOST, page_work};
    // What a 48h board would show: the signalling open Work, a mix of every kind it counts.
    let mut shown = vec![
        json!({"expectation":"ny","group":"needs_you","stage":"awaiting_owner","state":"waiting-on-you","decisions_open":1}),
        json!({"expectation":"owner","group":"in_flight","stage":"awaiting_owner","state":"claimed-partly","decisions_open":1}),
        json!({"expectation":"active","group":"in_flight","stage":"building","state":"running","executions":{"running":1}}),
        json!({"expectation":"review","group":"returned","stage":"ended","state":"claim-pending"}),
        json!({"expectation":"dep","group":"in_flight","stage":"building","state":"waiting-on-child"}),
        json!({"expectation":"unknown","group":"unknown","stage":"unknown","state":"unknown"}),
    ];
    shown.extend((0..40).map(|i| blocked_item(&format!("blocked-{i}"))));
    // At `all`, far more: ended/returned work, and not-started, parked and unassigned work.
    let mut all: Vec<Value> = Vec::new();
    all.extend((0..700).map(|i| json!({"expectation":format!("ended-{i}"),"group":"in_flight","stage":"ended","state":"returned"})));
    all.extend((0..900).map(|i| json!({"expectation":format!("idle-{i}"),"group":"in_flight","stage":"not_started","state":"unassigned"})));
    all.extend((0..40).map(|i| json!({"expectation":format!("parked-{i}"),"group":"in_flight","stage":"parked","state":"owed"})));
    // Interleave the shown items at the end of native order, where a plain cut would drop them.
    all.extend(shown.iter().cloned());
    let (items, page) = page_work(&all, 0, 60);
    let kept: BTreeSet<&str> = items
        .iter()
        .map(|i| i["expectation"].as_str().unwrap())
        .collect();
    for v in &shown {
        let id = v["expectation"].as_str().unwrap();
        let (category, _, _) = classify_wait_state(v, None, &json!({}), &json!({}));
        assert_ne!(
            category, "completed_ended",
            "{id}: the fixture's shown items are open signals"
        );
        assert!(
            kept.contains(id),
            "{id} ({category}) shown at 48h but dropped at all"
        );
    }
    assert_eq!(page["open_returned"], OPEN_MOST);
    let by = &page["open_omitted_by_signal"];
    for signal in ["needs_you", "moving", "owed", "blocked"] {
        assert_eq!(by[signal], 0, "{signal} left out");
    }
    // 1686 open - 500 kept = 1186 left out: the 940 not started/parked and 246 of the ended ones.
    assert_eq!(page["open_omitted"], 1186);
    assert_eq!(by["not_started_or_parked"], 940);
    assert_eq!(by["returned_not_met"], 246);
}

#[test]
fn held_workflow_names_are_keyed_per_brain_and_item_expire_and_follow_the_stamp() {
    use mentis_server::handlers::ops_board::{WORKFLOW_HELD, WorkflowHold, workflow_stamp};
    let t0 = std::time::Instant::now();
    let item = json!({"expectation":"opr-a","last_activity_at":"2026-12-07T10:00:00+00:00","state":"running","stage":"building","origin":{"conversation":"ent-c"}});
    let stamp = workflow_stamp(&item);
    let names = vec!["Software change".to_owned()];
    let mut hold = WorkflowHold::new(10);
    hold.put("brain-1", "opr-a", stamp.clone(), &names, t0);
    assert_eq!(
        hold.get("brain-1", "opr-a", &stamp, t0),
        Some(names.clone())
    );
    // Per Brain and per item.
    assert_eq!(hold.get("brain-2", "opr-a", &stamp, t0), None);
    assert_eq!(hold.get("brain-1", "opr-b", &stamp, t0), None);
    // Expiry: never older than WORKFLOW_HELD, and using the hold does not extend it.
    let almost = t0 + WORKFLOW_HELD - Duration::from_millis(1);
    assert!(hold.get("brain-1", "opr-a", &stamp, almost).is_some());
    assert_eq!(
        hold.get("brain-1", "opr-a", &stamp, t0 + WORKFLOW_HELD),
        None
    );
    // Any change to the item's own record changes the stamp, so the names are read again.
    for (field, value) in [
        ("last_activity_at", json!("2026-12-07T10:05:00+00:00")),
        ("state", json!("waiting-on-you")),
        ("stage", json!("awaiting_owner")),
    ] {
        let mut changed = item.clone();
        changed[field] = value;
        assert_eq!(
            hold.get("brain-1", "opr-a", &workflow_stamp(&changed), t0),
            None,
            "{field}"
        );
    }
    let mut moved = item.clone();
    moved["origin"]["conversation"] = json!("ent-other");
    assert_eq!(
        hold.get("brain-1", "opr-a", &workflow_stamp(&moved), t0),
        None
    );
    // Bounded: at the bound, expired holds go first, then everything.
    let mut small = WorkflowHold::new(2);
    small.put("b", "x", "s".into(), &names, t0);
    small.put("b", "y", "s".into(), &names, t0 + WORKFLOW_HELD);
    small.put("b", "z", "s".into(), &names, t0 + WORKFLOW_HELD);
    assert_eq!(small.len(), 2, "the expired hold was dropped to make room");
    assert!(small.get("b", "x", "s", t0 + WORKFLOW_HELD).is_none());
}

#[test]
fn a_workflow_placed_on_the_item_changes_its_stamp_so_its_names_are_read_again() {
    use mentis_server::handlers::ops_board::workflow_stamp;
    let root = fixture("workflow-placed", 0);
    let ctx = context(&root);
    let (owner, conversation) = owner_and_conversation(&ctx);
    let now = now_s();
    write_acts(
        &root,
        vec![request(
            "opr-placewf00001",
            now,
            &owner,
            &conversation,
            Some(&owner),
            "Work to govern",
        )],
    );
    let ctx = context(&root);
    let stamp_of = |snap: &Value| {
        let item = snap["mentis"]["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["expectation"] == "opr-placewf00001")
            .unwrap()
            .clone();
        workflow_stamp(&item)
    };
    let (_, before) = get(&ctx, "window=48h&enrich=0");
    // Placing a Workflow is an expectation-assigned act under the item naming what governs it.
    write_acts(
        &root,
        vec![ActRecord {
            id: "opr-placewf-assign".into(),
            at: now + 5.0,
            actor: owner.clone(),
            act: "expectation-assigned".into(),
            conversation: Some(conversation.clone()),
            caused_by: Some("opr-placewf00001".into()),
            about: Some(Py::List(vec![Py::str(&owner)])),
            detail: Some(pyjson::loads(r#"{"governed":["ent-someworkflow"]}"#).unwrap()),
            ..ActRecord::default()
        }],
    );
    let ctx = context(&root);
    let (_, after) = get(&ctx, "window=48h&enrich=0");
    assert_ne!(
        stamp_of(&before),
        stamp_of(&after),
        "the hold cannot outlive a Workflow placed on the item"
    );
}

#[test]
fn an_open_decision_words_its_work_and_links_needs_you_to_it() {
    let root = fixture("decision-under-work", 0);
    let ctx = context(&root);
    let (owner, conversation) = owner_and_conversation(&ctx);
    let now = now_s();
    write_acts(
        &root,
        vec![
            request("opr-workwithask01", now, &owner, &conversation, Some("ent-somebodyelse"), "Work that asks the owner"),
            ActRecord {
                id: "opr-askowner00001".into(),
                at: now + 1.0,
                actor: owner.clone(),
                act: "expectation-recorded".into(),
                conversation: Some(conversation.clone()),
                caused_by: Some("opr-workwithask01".into()),
                turn: Some("ent-fixtureturn01".into()),
                about: Some(Py::List(vec![Py::str(&owner)])),
                detail: Some(pyjson::loads(&json!({"expects":"decision","question":"Ship the fixture now?","because":"fixture","options":["Yes","No"]}).to_string()).unwrap()),
                ..ActRecord::default()
            },
        ],
    );
    let ctx = context(&root);
    let (status, snap) = get(&ctx, "window=48h&enrich=0");
    assert_eq!(status, 200, "{snap}");
    let item = snap["mentis"]["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["expectation"] == "opr-workwithask01")
        .unwrap_or_else(|| panic!("{snap}"));
    assert_eq!(
        item["open_decisions"][0]["expectation"], "opr-askowner00001",
        "{item}"
    );
    assert_eq!(
        item["open_decisions"][0]["question"],
        "Ship the fixture now?"
    );
    assert!(
        item["blockers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|b| b["text"] == "Ship the fixture now?"),
        "{item}"
    );
    let hygiene = &snap["mentis"]["needs_you_hygiene"];
    let row = hygiene["buckets"]
        .as_object()
        .unwrap()
        .values()
        .flat_map(|b| b.as_array().unwrap())
        .find(|r| r["key"] == "opr-askowner00001")
        .unwrap_or_else(|| panic!("{hygiene}"));
    assert_eq!(row["work_expectation"], "opr-workwithask01", "{row}");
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
        server: Some(
            json!({"code":{"commit":"abc"},"release":{"release":"20261207-fixture","commit":"abc"},"draining":null,"credentials":"SECRET"}),
        ),
        jobs: Some(
            json!({"running":[{"operation":"opr-ops-armed","node":"node-a","cpus":2,"memory_mb":512,"env":{"token":"SECRET"},"workspace":"C:/SECRET"}],"queued":[],"held_for_owner":[]}),
        ),
        nodes: Some(vec![
            json!({"node":"node-a","label":"Build machine","linked":true,"facts":{"jobs":{"slots":4,"cpus":8,"memoryMb":4096,"platform":"windows-x64"},"secret":"SECRET"}}),
        ]),
        execution: Some(
            json!({"runtimes":[{"kind":"codex","present":true,"version":"2","credentials":"SECRET"}]}),
        ),
        pairing_error: None,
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
    // D5: the release the probe names (its `release` field) reaches the top bar and the host card.
    assert_eq!(snap["meta"]["server"]["release"], "20261207-fixture");
    assert_eq!(
        snap["mentis"]["machines_inventory"]["machines"][0]["release"]["version"],
        "20261207-fixture"
    );
    assert_eq!(
        snap["mentis"]["machines_inventory"]["node_labels"]["node-a"],
        "Build machine"
    );
    assert_eq!(
        snap["mentis"]["jobs"]["running"][0]["node_label"],
        "Build machine"
    );
    let said = snap.to_string();
    assert!(!said.contains("SECRET"), "{said}");
    // External activity is its own view beside Work, per machine; none is ever a zero.
    assert_eq!(snap["external"]["state"], "ready");
    assert_eq!(snap["external"]["machines"][0]["state"], "not_configured");
    assert_eq!(snap["external"]["machines"][1]["state"], "reported");
    assert_eq!(
        snap["external"]["sources"][0]["report"]["records"][0]["id"],
        "coord"
    );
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

#[test]
fn a_model_behind_the_moving_record_is_read_as_it_stands_with_its_lag_measured() {
    use mentis_ops::current_work::NotCurrent;
    use mentis_record::Position;
    use mentis_server::handlers::ops_board::settle_model_read;
    let at = |entry, operational, delivery| Position {
        entry,
        operational,
        delivery,
    };
    let behind = || NotCurrent::Behind {
        as_of: at(10, 100, 5),
        record_at: at(12, 140, 5),
    };
    // Caught up at once: the current read, no lag.
    assert_eq!(
        settle_model_read(
            || Ok::<_, NotCurrent>(1),
            || Some((9, at(0, 0, 0))),
            || None
        ),
        (Some(1), None)
    );
    // Behind once, caught up on the second wait: still current.
    let mut n = 0;
    let got = settle_model_read(
        || {
            n += 1;
            if n == 1 { Err(behind()) } else { Ok(2) }
        },
        || Some((9, at(0, 0, 0))),
        || None,
    );
    assert_eq!(got, (Some(2), None));
    // Behind twice: the model as it stands, its lag measured against the record now.
    let (value, lag) = settle_model_read(
        || Err::<i32, _>(behind()),
        || Some((7, at(10, 100, 5))),
        || Some(at(13, 150, 6)),
    );
    assert_eq!(value, Some(7));
    let lag = lag.unwrap();
    assert_eq!(lag.why, "behind");
    assert_eq!(lag.changes_behind(), Some(3 + 50 + 1));
    assert_eq!(
        lag.words(),
        "The record was moving faster than the Work model caught up; this snapshot shows the model as it stands, 54 record change(s) behind the record."
    );
    let j = lag.json();
    assert_eq!(j["behind"], true);
    assert_eq!(j["model_position"], "10.100.5");
    assert_eq!(j["record_position"], "13.150.6");
    assert_eq!(j["changes_behind"], 54);
    // The record position unreadable now: the position at the ask is used.
    let (_, lag) = settle_model_read(
        || Err::<i32, _>(behind()),
        || Some((7, at(10, 100, 5))),
        || None,
    );
    assert_eq!(lag.unwrap().changes_behind(), Some(2 + 40));
    // A failed update: the model as it stood, measured.
    let (value, lag) = settle_model_read(
        || Err::<i32, _>(NotCurrent::Failed("x".into())),
        || Some((5, at(1, 1, 1))),
        || Some(at(1, 4, 1)),
    );
    assert_eq!(value, Some(5));
    let lag = lag.unwrap();
    assert_eq!(lag.why, "failed");
    assert!(
        lag.words().contains("being rebuilt") && lag.words().contains("3 record change(s) behind")
    );
    // Never built: nothing to show, so Busy (None) and no invented snapshot.
    assert_eq!(
        settle_model_read(
            || Err::<i32, _>(NotCurrent::NotReady),
            || Some((5, at(0, 0, 0))),
            || None
        ),
        (None, None)
    );
    assert_eq!(
        settle_model_read(|| Err::<i32, _>(behind()), || None, || None),
        (None, None)
    );
}

#[test]
fn a_refused_record_position_read_is_unchecked_currency_never_a_failed_rebuilding_model() {
    // TEST live (N-1): idle, no agents, concurrent readers. The record's own position read was
    // refused (read path busy) and the board said {why:"failed"} / "being rebuilt".
    use mentis_ops::current_work::NotCurrent;
    use mentis_record::Position;
    use mentis_server::handlers::ops_board::settle_model_read;
    let at = |entry, operational, delivery| Position {
        entry,
        operational,
        delivery,
    };
    let refused = || Err::<i32, _>(NotCurrent::Unchecked("busy".into()));
    // Refused twice, and the record measured afterwards is where the model is: no lag at all.
    assert_eq!(
        settle_model_read(
            refused,
            || Some((7, at(10, 100, 5))),
            || Some(at(10, 100, 5))
        ),
        (Some(7), None)
    );
    // ...or the model past the position read (it moved on in between): still no lag.
    assert_eq!(
        settle_model_read(
            refused,
            || Some((7, at(10, 101, 5))),
            || Some(at(10, 100, 5))
        ),
        (Some(7), None)
    );
    // Refused once, current on the second try: the current read.
    let mut n = 0;
    let got = settle_model_read(
        || {
            n += 1;
            if n == 1 { refused() } else { Ok(2) }
        },
        || Some((9, at(0, 0, 0))),
        || None,
    );
    assert_eq!(got, (Some(2), None));
    // The model measured behind afterwards: its measured lag, as unchecked, never "failed".
    let (value, lag) = settle_model_read(
        refused,
        || Some((7, at(10, 100, 5))),
        || Some(at(10, 104, 5)),
    );
    assert_eq!(value, Some(7));
    let lag = lag.unwrap();
    assert_eq!(lag.why, "unchecked");
    assert_eq!(lag.changes_behind(), Some(4));
    let words = lag.words();
    assert!(words.contains("could not be confirmed"), "{words}");
    assert!(words.contains("4 record change(s) behind"), "{words}");
    assert!(
        !words.contains("rebuilt") && !words.contains("failed"),
        "{words}"
    );
    let j = lag.json();
    assert_eq!(j["why"], "unchecked");
    assert_eq!(j["changes_behind"], 4);
    // Nothing measurable afterwards either: "not confirmed current", no amount invented.
    let (value, lag) = settle_model_read(refused, || Some((7, at(10, 100, 5))), || None);
    assert_eq!(value, Some(7));
    let lag = lag.unwrap();
    assert_eq!(lag.why, "unchecked");
    assert_eq!(lag.changes_behind(), None);
    assert!(
        lag.words().contains("not confirmed current"),
        "{}",
        lag.words()
    );
    assert!(!lag.words().contains("rebuilt"));
    assert_eq!(lag.json()["changes_behind"], Value::Null);
    // Review F3: measured Behind on the first attempt, refused on the second and afterwards:
    // the measured amount is kept, worded as unchecked.
    let mut n = 0;
    let (value, lag) = settle_model_read(
        || {
            n += 1;
            if n == 1 {
                Err::<i32, _>(NotCurrent::Behind {
                    as_of: at(10, 100, 5),
                    record_at: at(10, 103, 5),
                })
            } else {
                refused()
            }
        },
        || Some((7, at(10, 100, 5))),
        || None,
    );
    assert_eq!(value, Some(7));
    let lag = lag.unwrap();
    assert_eq!((lag.why, lag.changes_behind()), ("unchecked", Some(3)));
    assert!(lag.words().contains("as last measured"), "{}", lag.words());
    // ...but where the model has since reached that earlier position, nothing is measured now:
    // no "0 behind", and no claim of currency either.
    let mut n = 0;
    let (_, lag) = settle_model_read(
        || {
            n += 1;
            if n == 1 {
                Err::<i32, _>(NotCurrent::Behind {
                    as_of: at(10, 100, 5),
                    record_at: at(10, 103, 5),
                })
            } else {
                refused()
            }
        },
        || Some((7, at(10, 103, 5))),
        || None,
    );
    let lag = lag.unwrap();
    assert_eq!((lag.why, lag.changes_behind()), ("unchecked", None));
    assert!(lag.words().contains("not confirmed current"));
    // A model ahead on one counter but behind on another is behind (positions are partly
    // ordered): measured lag, not "no lag".
    let (_, lag) = settle_model_read(
        refused,
        || Some((7, at(10, 105, 4))),
        || Some(at(10, 100, 5)),
    );
    assert_eq!(lag.unwrap().changes_behind(), Some(1));
    // Never built: still Busy, nothing invented.
    assert_eq!(
        settle_model_read(refused, || None, || Some(at(1, 1, 1))),
        (None, None)
    );
    // A genuine failed update keeps "failed" (Rebuilding), even when the record is measured at
    // the model's position.
    let (value, lag) = settle_model_read(
        || Err::<i32, _>(NotCurrent::Failed("pass failed".into())),
        || Some((5, at(1, 1, 1))),
        || Some(at(1, 1, 1)),
    );
    assert_eq!(value, Some(5));
    let lag = lag.unwrap();
    assert_eq!(lag.why, "failed");
    assert!(lag.words().contains("being rebuilt"));
}

#[test]
fn a_reconnected_node_link_log_reads_in_order_never_as_gone() {
    let root = fixture("machines-reconnected", 0);
    let ctx = context(&root);
    let live = LiveSources {
        server: Some(json!({"code":{"commit":"abc"},"draining":null})),
        jobs: Some(json!({"running":[],"queued":[],"held_for_owner":[]})),
        // The real relink order (Mars::attach then link_ended): the new link's time is set first
        // and the replaced link's end a few ms LATER. Node B has the same times but went away.
        nodes: Some(vec![
            json!({"node":"node-a","label":"Node A","linked":true,"facts":null,
                "link":{"links":2,"linked_at":1796600000.251,"gone_at":1796600000.257,"owed":false}}),
            json!({"node":"node-b","label":"Node B","linked":false,"facts":null,
                "link":{"links":1,"linked_at":1796600000.251,"gone_at":1796600000.259,"owed":false}}),
        ]),
        execution: None,
        capacity: None,
        external: None,
        pairing_error: None,
    };
    let (status, snap) = parsed(answer_with_live(&ctx, &ask("window=48h"), live));
    assert_eq!(status, 200);
    let machines = snap["mentis"]["machines_inventory"]["machines"]
        .as_array()
        .unwrap()
        .clone();
    let log = |id: &str| {
        machines.iter().find(|m| m["id"] == id).unwrap()["connectivity"]["log_tail"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let a = log("node-a");
    assert!(a.starts_with("previous link ended 2026-"), "{a}");
    assert!(a.contains(" · last linked 2026-"), "{a}");
    assert!(!a.contains("gone"), "{a}");
    let b = log("node-b");
    assert!(b.starts_with("last linked 2026-"), "{b}");
    assert!(b.contains(" · link ended 2026-"), "{b}");
}

#[test]
fn a_paired_node_not_linked_since_start_is_listed_as_such_without_re_pairing_advice() {
    let root = fixture("machines-unlinked", 0);
    let ctx = context(&root);
    let live = |pairing_error: Option<String>, unlinked: bool| LiveSources {
        server: Some(json!({"code":{"commit":"abc"},"draining":null})),
        jobs: Some(json!({"running":[],"queued":[],"held_for_owner":[]})),
        nodes: Some({
            let mut nodes = vec![json!({"node":"node-ok","label":"Laptop","linked":true,
                "facts":{"jobs":{"slots":2,"cpus":20,"platform":"windows-x64"},"machine":{"memory_total_mb":16077}},
                "link":{"links":3,"linked_at":1796600000.0,"gone_at":null,"owed":false,"server_started_at":1796590000.0}})];
            if unlinked {
                nodes.push(json!({"node":"node-wsl","label":"Laptop WSL","linked":false,"facts":null,
                    "link":{"not_linked_since_start":true,"server_started_at":1796590000.0,
                        "paired_at":"2026-12-04T18:56:43+00:00","expires":"2027-12-04T18:56:43+00:00"}}));
            }
            nodes
        }),
        execution: None,
        capacity: None,
        external: None,
        pairing_error,
    };
    let (status, snap) = parsed(answer_with_live(&ctx, &ask("window=48h"), live(None, true)));
    assert_eq!(status, 200);
    let machines = snap["mentis"]["machines_inventory"]["machines"]
        .as_array()
        .unwrap();
    assert_eq!(
        machines.len(),
        3,
        "host + both nodes: the unlinked one is not dropped"
    );
    let ok = machines.iter().find(|m| m["id"] == "node-ok").unwrap();
    assert_eq!(ok["connectivity"]["status"], "linked");
    assert_eq!(
        ok["hardware"]["memory_mb"], 16077,
        "node RAM size from its hello"
    );
    assert!(
        ok["connectivity"]["log_tail"]
            .as_str()
            .unwrap()
            .contains("last linked 2026-")
    );
    let wsl = machines.iter().find(|m| m["id"] == "node-wsl").unwrap();
    assert_eq!(wsl["name"], "Laptop WSL");
    assert_eq!(
        wsl["connectivity"]["status"],
        "not linked since this server started"
    );
    let log = wsl["connectivity"]["log_tail"].as_str().unwrap();
    assert!(
        log.contains("paired 2026-12-04") && !log.contains("last used"),
        "{log}"
    );
    assert!(
        log.contains("not linked since this server started (2026-"),
        "{log}"
    );
    assert!(
        !log.contains("never") && !log.contains("pair it again"),
        "no claim or advice without evidence: {log}"
    );
    assert_eq!(
        snap["mentis"]["machines_inventory"]["sources"]["paired_nodes_reported"],
        true
    );
    // The pairing file unreadable: said, and the paired nodes are unreported, not "no nodes".
    let (_, snap) = parsed(answer_with_live(
        &ctx,
        &ask("window=48h"),
        live(Some("access denied".into()), false),
    ));
    assert_eq!(
        snap["mentis"]["machines_inventory"]["sources"]["paired_nodes_reported"],
        false
    );
    assert!(
        snap["meta"]["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|w| w
                .as_str()
                .unwrap()
                .contains("pairing file could not be read; paired nodes")),
        "{}",
        snap["meta"]["warnings"]
    );
}
