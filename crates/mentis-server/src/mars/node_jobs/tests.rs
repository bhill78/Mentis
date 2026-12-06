//! Placing jobs on a node: slots, the disk floor, workspaces and what the answer says.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::{Value, json};

use super::*;

struct Root(PathBuf);

impl Root {
    fn new(tag: &str) -> Root {
        static N: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "mentis-node-jobs-{tag}-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        Root(dir)
    }
}

impl Drop for Root {
    fn drop(&mut self) {
        let _ = remove_tree(&self.0);
    }
}

fn config(root: &Root, slots: u32) -> JobsConfig {
    JobsConfig {
        root: root.0.clone(),
        slots,
        cpus: 4,
        memory_mb: 8192,
        disk_floor_gb: 10,
        repos: [(
            "mentis".to_string(),
            "https://example.invalid/mentis.git".to_string(),
        )]
        .into(),
        env: Default::default(),
    }
}

/// Free space as the test says: plenty.
fn plenty(_: &Path) -> Result<u64, String> {
    Ok(1 << 50)
}

fn asked(id: u64, job: &str, wants: Value, steps: Value) -> Vec<u8> {
    let mut line = json!({"jsonrpc": "2.0", "id": id, "method": JOB_METHOD, "params": {
        "jobId": job, "steps": steps, "limits": {"wallClockSeconds": 60},
        "env": {"RUSTFLAGS": "-Dwarnings"},
        "_meta": {JOB_META: wants},
    }})
    .to_string()
    .into_bytes();
    line.push(b'\n');
    line
}

fn forwarded(placed: Placed) -> Value {
    match placed {
        Placed::Forward(line) => serde_json::from_slice(&line).unwrap(),
        Placed::Pass(_) => panic!("passed through unplaced"),
        Placed::Answer(line) => panic!("refused: {}", String::from_utf8_lossy(&line)),
    }
}

fn refused(placed: Placed) -> Value {
    match placed {
        Placed::Answer(line) => serde_json::from_slice(&line).unwrap(),
        _ => panic!("not refused"),
    }
}

#[test]
fn flags_declare_jobs_or_none() {
    let mut named: HashMap<&str, Vec<String>> = HashMap::new();
    assert_eq!(JobsConfig::from_flags(&named).unwrap(), None);
    named.insert("--job-slots", vec!["2".into()]);
    assert!(
        JobsConfig::from_flags(&named)
            .unwrap_err()
            .contains("--job-root")
    );
    let root = if cfg!(windows) {
        "C:\\jobs"
    } else {
        "/srv/jobs"
    };
    named.insert("--job-root", vec![root.into()]);
    named.insert(
        "--job-repo",
        vec![
            "mentis=https://example.invalid/m.git".into(),
            "mars=/src/mars".into(),
        ],
    );
    let jobs = JobsConfig::from_flags(&named).unwrap().unwrap();
    assert_eq!(jobs.slots, 2);
    assert_eq!(jobs.disk_floor_gb, 10);
    assert_eq!(jobs.repos.len(), 2);
    let facts = jobs.facts();
    assert_eq!(facts["repos"], json!(["mars", "mentis"]));
    assert_eq!(facts["platform"], json!(platform()));
    assert!(platform().contains('-') && !platform().contains(' '));
    assert!(
        !facts.to_string().contains("jobs\""),
        "no path in the facts: {facts}"
    );
    assert!(
        !facts.to_string().contains(root.trim_start_matches("C:")),
        "no path in the facts: {facts}"
    );
    named.insert("--job-repo", vec!["../x=/src".into()]);
    assert!(JobsConfig::from_flags(&named).is_err());
    named.insert("--job-repo", vec!["ok=-upload-pack=evil".into()]);
    assert!(JobsConfig::from_flags(&named).is_err());
    named.remove("--job-repo");
    named.insert("--job-root", vec!["relative".into()]);
    assert!(
        JobsConfig::from_flags(&named)
            .unwrap_err()
            .contains("absolute")
    );
    named.insert("--job-root", vec![root.into()]);
    named.insert("--job-slots", vec!["0".into()]);
    assert!(JobsConfig::from_flags(&named).is_err());
}

#[tokio::test]
async fn other_lines_pass_untouched() {
    let root = Root::new("pass");
    let placer = Placer::new(config(&root, 1)).with_free(plenty);
    let line =
        b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"session/new\",\"params\":{}}\n".to_vec();
    match placer.apply(line.clone()).await {
        Placed::Pass(same) => assert_eq!(same, line),
        _ => panic!("a session was taken for a job"),
    }
    assert_eq!(placer.answer(line.clone()).await, line);
}

#[tokio::test]
async fn a_job_is_placed_in_a_slot_workspace_with_its_checkout_first() {
    let root = Root::new("place");
    let placer = Placer::new(config(&root, 2)).with_free(plenty);
    let wants = json!({"workspace": {"repo": "mentis", "commit": "551f5be8"}, "artifacts": ["out/report.txt"]});
    let steps = json!([{"name": "test", "argv": ["cargo", "test"], "cwd": "crates/mentis-ops"}]);
    let sent = forwarded(placer.apply(asked(7, "job-a", wants, steps)).await);
    let p = &sent["params"];
    assert!(
        p.get("_meta").is_none(),
        "the node's own meta is not MARS's: {p}"
    );
    let names: Vec<&str> = p["steps"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        [
            "workspace: clone",
            "workspace: fetch",
            REACH_STEP,
            "workspace: checkout",
            "workspace: clean",
            "test"
        ]
    );
    let ws = root.0.join("slot-0").join("ws").join("mentis");
    assert_eq!(
        p["steps"][5]["cwd"],
        json!(ws.join("crates").join("mentis-ops").display().to_string())
    );
    assert_eq!(
        p["steps"][3]["argv"].as_array().unwrap().last().unwrap(),
        "551f5be8"
    );
    assert_eq!(
        p["steps"][0]["argv"][4], "--",
        "the source can never be read as an option"
    );
    assert_eq!(p["env"]["RUSTFLAGS"], "-Dwarnings");
    assert_eq!(
        p["env"]["CARGO_TARGET_DIR"],
        json!(
            root.0
                .join("slot-0")
                .join("target")
                .join("mentis")
                .display()
                .to_string()
        )
    );
    assert_eq!(
        p["logFile"],
        json!(root.0.join("logs").join("job-a.log").display().to_string())
    );
    // The second job takes the other slot.
    let wants = json!({"workspace": {"repo": "mentis", "commit": "551f5be8"}});
    let other = forwarded(
        placer
            .apply(asked(8, "job-b", wants.clone(), json!([{"argv": ["x"]}])))
            .await,
    );
    assert!(
        other["params"]["steps"][1]["cwd"]
            .as_str()
            .unwrap()
            .contains("slot-1")
    );
    // A third finds none free.
    let busy = refused(
        placer
            .apply(asked(9, "job-c", wants.clone(), json!([{"argv": ["x"]}])))
            .await,
    );
    assert_eq!(busy["id"], 9);
    assert_eq!(busy["error"]["data"]["mentis/job"], "busy");
    // The first ends: its answer says where it ran, and its slot is free again.
    let ws_file = ws.join("out").join("report.txt");
    std::fs::create_dir_all(ws_file.parent().unwrap()).unwrap();
    std::fs::write(&ws_file, b"all green").unwrap();
    let answer =
        json!({"jsonrpc": "2.0", "id": 7, "result": {"jobId": "job-a", "outcome": "succeeded"}})
            .to_string();
    let answered: Value =
        serde_json::from_slice(&placer.answer(answer.into_bytes()).await).unwrap();
    let node = &answered["result"]["node"];
    assert_eq!(node["slot"], 0);
    assert_eq!(node["artifacts"][0]["bytes"], 9);
    use sha2::Digest;
    assert_eq!(
        node["artifacts"][0]["sha256"],
        hex(&sha2::Sha256::digest(b"all green"))
    );
    assert_eq!(
        node["log"],
        json!(root.0.join("logs").join("job-a.log").display().to_string())
    );
    let again = forwarded(
        placer
            .apply(asked(10, "job-d", wants, json!([{"argv": ["x"]}])))
            .await,
    );
    assert!(
        again["params"]["steps"][1]["cwd"]
            .as_str()
            .unwrap()
            .contains("slot-0")
    );
}

#[tokio::test]
async fn small_records_come_back_whole_and_the_rest_say_why_not() {
    let root = Root::new("records");
    let placer = Placer::new(config(&root, 1)).with_free(plenty);
    let wants =
        json!({"records": ["ci/result.json", "big.json", "bin.dat", "gone.json", "../out.json"]});
    // Five is more than a job may declare.
    let too_many = refused(
        placer
            .apply(asked(1, "j0", wants, json!([{"argv": ["x"]}])))
            .await,
    );
    assert_eq!(too_many["error"]["data"]["mentis/job"], "invalid");
    let wants = json!({"records": ["ci/result.json", "big.json", "bin.dat", "../out.json"]});
    forwarded(
        placer
            .apply(asked(2, "j1", wants, json!([{"argv": ["x"]}])))
            .await,
    );
    let scratch = root.0.join("slot-0").join("scratch");
    std::fs::create_dir_all(scratch.join("ci")).unwrap();
    let record =
        r#"{"commit":"abc","platform":"windows-x86_64","steps":[{"name":"test","exit":0}]}"#;
    std::fs::write(scratch.join("ci").join("result.json"), record).unwrap();
    std::fs::write(
        scratch.join("big.json"),
        vec![b'x'; RECORD_MOST_BYTES as usize + 1],
    )
    .unwrap();
    std::fs::write(scratch.join("bin.dat"), [0xffu8, 0xfe, 0x00]).unwrap();
    let answer = json!({"jsonrpc": "2.0", "id": 2, "result": {"outcome": "succeeded"}}).to_string();
    let answered: Value =
        serde_json::from_slice(&placer.answer(answer.into_bytes()).await).unwrap();
    let records = answered["result"]["node"]["records"]
        .as_array()
        .unwrap()
        .clone();
    assert_eq!(records.len(), 4);
    assert_eq!(records[0]["text"], record);
    use sha2::Digest;
    assert_eq!(
        records[0]["sha256"],
        hex(&sha2::Sha256::digest(record.as_bytes()))
    );
    assert!(records[1]["missing"].as_str().unwrap().contains("larger"));
    assert!(records[1].get("text").is_none());
    assert_eq!(records[2]["missing"], "not UTF-8 text");
    assert_eq!(records[3]["missing"], "the path leaves the job's workspace");
}

#[tokio::test]
async fn a_slot_keeps_its_checkout_and_clones_only_once() {
    let root = Root::new("reuse");
    let placer = Placer::new(config(&root, 1)).with_free(plenty);
    let git = root.0.join("slot-0").join("ws").join("mentis").join(".git");
    // A pre-existing checkout with no recorded source is reset and cloned fresh.
    std::fs::create_dir_all(&git).unwrap();
    let wants = json!({"workspace": {"repo": "mentis", "commit": "abcdef1"}});
    let first = forwarded(
        placer
            .apply(asked(1, "j1", wants.clone(), json!([{"argv": ["x"]}])))
            .await,
    );
    assert_eq!(first["params"]["steps"][0]["name"], "workspace: clone");
    // Simulate `workspace: clone` completing, then finish the first job so the slot is free.
    std::fs::create_dir_all(&git).unwrap();
    let done = json!({"jsonrpc": "2.0", "id": 1, "result": {"jobId": "j1", "outcome": "succeeded"}})
        .to_string();
    let _ = placer.answer(done.into_bytes()).await;
    // The next job for the same declared source keeps the checkout and skips cloning.
    let sent = forwarded(
        placer
            .apply(asked(2, "j2", wants, json!([{"argv": ["x"]}])))
            .await,
    );
    assert_eq!(sent["params"]["steps"][0]["name"], "workspace: fetch");
}

#[tokio::test]
async fn what_a_job_may_not_ask_is_refused_here() {
    let root = Root::new("refuse");
    let placer = Placer::new(config(&root, 1)).with_free(plenty);
    let ok_steps = json!([{"argv": ["x"]}]);
    let cases = [
        (
            json!({"workspace": {"repo": "secret", "commit": "abcdef1"}}),
            ok_steps.clone(),
            "unplaceable",
        ),
        (
            json!({"workspace": {"repo": "mentis", "commit": "--upload-pack=x"}}),
            ok_steps.clone(),
            "invalid",
        ),
        (
            json!({"workspace": {"repo": "mentis", "commit": "abcdef1"}}),
            json!([{"argv": ["x"], "cwd": "../.."}]),
            "invalid",
        ),
        (
            json!({}),
            json!([{"argv": ["x"], "cwd": "/etc"}]),
            "invalid",
        ),
    ];
    for (n, (wants, steps, kind)) in cases.into_iter().enumerate() {
        let answer = refused(placer.apply(asked(n as u64, "j", wants, steps)).await);
        assert_eq!(
            answer["error"]["data"]["mentis/job"], kind,
            "case {n}: {answer}"
        );
    }
    // A job with no meta is not run at a path the server chose.
    let raw = json!({"jsonrpc": "2.0", "id": 99, "method": JOB_METHOD, "params": {
        "jobId": "raw", "steps": [{"argv": ["x"], "cwd": "/"}], "limits": {"wallClockSeconds": 5}}})
    .to_string();
    let answer = refused(placer.apply(raw.into_bytes()).await);
    assert_eq!(answer["error"]["data"]["mentis/job"], "invalid");
    // Every refusal left the slot free.
    let fine = forwarded(placer.apply(asked(100, "fine", json!({}), ok_steps)).await);
    assert!(
        fine["params"]["steps"][0]["cwd"]
            .as_str()
            .unwrap()
            .ends_with("scratch")
    );
}

#[tokio::test]
async fn the_disk_floor_removes_idle_caches_and_never_an_active_slots() {
    let root = Root::new("floor");
    let tight = Arc::new(std::sync::atomic::AtomicBool::new(false));
    // Free space: plenty, until the test tightens it; then under the floor while more than one
    // idle cache is left.
    let caches = root.0.clone();
    let tightened = tight.clone();
    let free = move |_: &Path| {
        if !tightened.load(Ordering::Relaxed) {
            return Ok(1 << 50);
        }
        let left = ["slot-1", "slot-2"]
            .iter()
            .flat_map(|s| {
                std::fs::read_dir(caches.join(s).join("target"))
                    .into_iter()
                    .flatten()
            })
            .count() as u64;
        Ok(if left <= 1 { 20 * GIB } else { 5 * GIB })
    };
    let placer = Placer::new(config(&root, 3)).with_free(free);
    for (slot, repo) in [(0, "mentis"), (1, "old"), (1, "newer"), (2, "older")] {
        std::fs::create_dir_all(
            root.0
                .join(format!("slot-{slot}"))
                .join("target")
                .join(repo),
        )
        .unwrap();
    }
    // Slot 0 is busy with a job.
    let first = forwarded(
        placer
            .apply(asked(1, "busy", json!({}), json!([{"argv": ["x"]}])))
            .await,
    );
    assert!(
        first["params"]["steps"][0]["cwd"]
            .as_str()
            .unwrap()
            .contains("slot-0")
    );
    tight.store(true, Ordering::Relaxed);
    let second = forwarded(
        placer
            .apply(asked(2, "next", json!({}), json!([{"argv": ["x"]}])))
            .await,
    );
    assert!(
        second["params"]["steps"][0]["cwd"]
            .as_str()
            .unwrap()
            .contains("slot-1")
    );
    assert!(
        root.0.join("slot-0").join("target").join("mentis").exists(),
        "an active slot's cache was removed"
    );
    let left: usize = ["slot-1", "slot-2"]
        .iter()
        .map(|s| std::fs::read_dir(root.0.join(s).join("target")).map_or(0, |d| d.count()))
        .sum();
    assert_eq!(
        left, 1,
        "idle caches are removed only until the floor holds"
    );
}

#[tokio::test]
async fn below_the_floor_with_nothing_idle_a_job_is_refused() {
    let root = Root::new("full");
    let placer = Placer::new(config(&root, 1)).with_free(|_: &Path| Ok(GIB));
    let answer = refused(
        placer
            .apply(asked(1, "j", json!({}), json!([{"argv": ["x"]}])))
            .await,
    );
    assert_eq!(answer["error"]["data"]["mentis/job"], "disk_floor");
    assert!(
        answer["error"]["message"]
            .as_str()
            .unwrap()
            .contains("floor of 10 GiB")
    );
}

#[tokio::test]
async fn a_slot_keeps_a_cache_folder_and_steps_may_name_the_nodes_places() {
    let root = Root::new("places");
    let placer = Placer::new(config(&root, 1)).with_free(plenty);
    let wants = json!({"workspace": {"repo": "mentis", "commit": "551f5be8"}});
    let steps = json!([{"name": "ci", "argv": [
        "python", "ci/local_ci.py", "run", "--work", "${MENTIS_JOB_CACHE}/local-ci",
        "--target-dir=${CARGO_TARGET_DIR}", "--id", "${MENTIS_JOB_ID}", "${HOME}", "${MENTIS_JOB_WORKSPACE}"
    ]}]);
    let sent = forwarded(placer.apply(asked(1, "job-ci", wants, steps)).await);
    let p = &sent["params"];
    let slot = root.0.join("slot-0");
    let cache = slot.join("cache").join("mentis");
    assert!(cache.is_dir(), "the slot's cache folder is made");
    assert_eq!(
        p["env"]["MENTIS_JOB_CACHE"],
        json!(cache.display().to_string())
    );
    let argv = p["steps"][5]["argv"].as_array().unwrap();
    assert_eq!(argv[4], json!(format!("{}/local-ci", cache.display())));
    assert_eq!(
        argv[5],
        json!(format!(
            "--target-dir={}",
            slot.join("target").join("mentis").display()
        ))
    );
    assert_eq!(argv[7], "job-ci");
    assert_eq!(
        argv[8], "${HOME}",
        "only the node's own places are written in"
    );
    assert_eq!(
        argv[9],
        json!(slot.join("ws").join("mentis").display().to_string())
    );
    // The cache folder is outside the checkout, so the checkout's clean leaves it alone.
    assert!(!cache.starts_with(slot.join("ws")));
}

#[tokio::test]
async fn a_job_without_a_checkout_names_no_build_cache_even_if_its_env_says_one() {
    let root = Root::new("noplace");
    let placer = Placer::new(config(&root, 1)).with_free(plenty);
    let mut line: Value = serde_json::from_slice(&asked(
        1,
        "job-x",
        json!({}),
        json!([{"argv": ["tool", "${CARGO_TARGET_DIR}", "${MENTIS_JOB_CACHE}"]}]),
    ))
    .unwrap();
    line["params"]["env"]["CARGO_TARGET_DIR"] = json!("/somewhere/the/server/chose");
    line["params"]["env"]["MENTIS_JOB_CACHE"] = json!("/also/not/the/node");
    let mut bytes = line.to_string().into_bytes();
    bytes.push(b'\n');
    let sent = forwarded(placer.apply(bytes).await);
    let argv = &sent["params"]["steps"][0]["argv"];
    assert_eq!(argv[1], "${CARGO_TARGET_DIR}");
    let cache = root.0.join("slot-0").join("cache").join("scratch");
    assert_eq!(argv[2], json!(cache.display().to_string()));
    assert_eq!(
        sent["params"]["env"]["MENTIS_JOB_CACHE"],
        json!(cache.display().to_string()),
        "the node's place, not the job's"
    );
}

#[tokio::test]
async fn the_disk_floor_removes_idle_cache_folders_too() {
    let root = Root::new("floorcache");
    let tight = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let tightened = tight.clone();
    let dir = root.0.clone();
    let free = move |_: &Path| {
        if !tightened.load(Ordering::Relaxed) {
            return Ok(1 << 50);
        }
        let left = std::fs::read_dir(dir.join("slot-1").join("cache")).map_or(0, |d| d.count());
        Ok(if left == 0 { 20 * GIB } else { 5 * GIB })
    };
    let placer = Placer::new(config(&root, 2)).with_free(free);
    std::fs::create_dir_all(root.0.join("slot-1").join("cache").join("mentis")).unwrap();
    // Slot 0 is busy with a job (its cache folder made for it).
    let first = forwarded(
        placer
            .apply(asked(1, "first", json!({}), json!([{"argv": ["x"]}])))
            .await,
    );
    assert!(
        first["params"]["steps"][0]["cwd"]
            .as_str()
            .unwrap()
            .contains("slot-0")
    );
    let busy_cache = root.0.join("slot-0").join("cache").join("scratch");
    assert!(busy_cache.is_dir());
    tight.store(true, Ordering::Relaxed);
    let second = forwarded(
        placer
            .apply(asked(2, "second", json!({}), json!([{"argv": ["x"]}])))
            .await,
    );
    assert!(
        second["params"]["steps"][0]["cwd"]
            .as_str()
            .unwrap()
            .contains("slot-1")
    );
    assert!(
        busy_cache.exists(),
        "an active slot's cache folder was removed"
    );
    assert!(
        !root.0.join("slot-1").join("cache").join("mentis").exists(),
        "the idle slot's cache folder is removed for the floor"
    );
}

#[tokio::test]
async fn below_the_floor_finished_jobs_logs_go_and_never_a_running_jobs() {
    // Live on TEST (12-04): `logs/` was never pruned (a 40 s `git log -p` job left 144 MB), so
    // finished logs alone could hold a node under its floor and refuse every job.
    let root = Root::new("logfloor");
    let tight = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let logs = root.0.join("logs");
    let tightened = tight.clone();
    let seen = logs.clone();
    let free = move |_: &Path| {
        if !tightened.load(Ordering::Relaxed) {
            return Ok(1 << 50);
        }
        let finished = std::fs::read_dir(&seen)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.file_name() != "busy.log")
            .count() as u64;
        Ok(if finished == 0 { 20 * GIB } else { 5 * GIB })
    };
    let placer = Placer::new(config(&root, 2)).with_free(free);
    let first = forwarded(
        placer
            .apply(asked(1, "busy", json!({}), json!([{"argv": ["x"]}])))
            .await,
    );
    assert!(first["params"]["logFile"].as_str().unwrap().ends_with("busy.log"));
    std::fs::create_dir_all(&logs).unwrap();
    for name in ["busy.log", "older.log", "old.log"] {
        std::fs::write(logs.join(name), b"output").unwrap();
    }
    tight.store(true, Ordering::Relaxed);
    let second = forwarded(
        placer
            .apply(asked(2, "next", json!({}), json!([{"argv": ["x"]}])))
            .await,
    );
    assert!(
        second["params"]["steps"][0]["cwd"]
            .as_str()
            .unwrap()
            .contains("slot-1")
    );
    assert!(logs.join("busy.log").exists(), "a running job's log was removed");
    assert!(!logs.join("older.log").exists() && !logs.join("old.log").exists());
}

/// distaccept E-11: a node gives its jobs its own places (an oracle interpreter, fixtures) by
/// `--job-env`; the hello names them only, and the node's value is the one a job gets, also as
/// `${NAME}` in an argument.
#[tokio::test]
async fn a_node_gives_its_jobs_its_own_environment() {
    let mut named: HashMap<&str, Vec<String>> = HashMap::new();
    named.insert("--job-root", vec![std::env::temp_dir().display().to_string()]);
    named.insert(
        "--job-env",
        vec!["MENTIS_PARITY_PYTHON=/opt/oracle/bin/python".into()],
    );
    let declared = JobsConfig::from_flags(&named).unwrap().unwrap();
    assert_eq!(declared.facts()["env"], json!(["MENTIS_PARITY_PYTHON"]));
    assert!(
        !declared.facts().to_string().contains("/opt/oracle"),
        "the hello names the variable, never its value"
    );
    for bad in [
        "lower=x",
        "MENTIS_JOB_CACHE=/x",
        "CARGO_TARGET_DIR=/x",
        "EMPTY=",
        "NOVALUE",
    ] {
        named.insert("--job-env", vec![bad.into()]);
        assert!(JobsConfig::from_flags(&named).is_err(), "{bad}");
    }

    let root = Root::new("nodeenv");
    let mut config = config(&root, 1);
    config.env = [(
        "MENTIS_PARITY_PYTHON".to_owned(),
        "/opt/oracle/bin/python".to_owned(),
    )]
    .into();
    let placer = Placer::new(config).with_free(plenty);
    let wants = json!({"workspace": {"repo": "mentis", "commit": "551f5be8"}});
    let steps = json!([{"name": "oracle", "argv": ["${MENTIS_PARITY_PYTHON}", "-V"]}]);
    let mut line: Value = serde_json::from_slice(&asked(1, "job-oracle", wants, steps)).unwrap();
    line["params"]["env"]["MENTIS_PARITY_PYTHON"] = json!(r"C:\server\venv\python.exe");
    let mut bytes = line.to_string().into_bytes();
    bytes.push(b'\n');
    let sent = forwarded(placer.apply(bytes).await);
    let p = &sent["params"];
    assert_eq!(
        p["env"]["MENTIS_PARITY_PYTHON"], "/opt/oracle/bin/python",
        "the node's own value, over the server's path"
    );
    assert_eq!(p["env"]["RUSTFLAGS"], "-Dwarnings", "the job's other variables stay");
    let last = p["steps"].as_array().unwrap().last().unwrap().clone();
    assert_eq!(last["argv"][0], "/opt/oracle/bin/python");
}

/// distaccept E-9: a job's checkout first says whether this node's source has its commit, by a
/// step of its own the server reads.
#[tokio::test]
async fn a_checkout_first_says_whether_the_commit_is_here() {
    let root = Root::new("reach");
    let placer = Placer::new(config(&root, 1)).with_free(plenty);
    let wants = json!({"workspace": {"repo": "mentis", "commit": "551f5be8"}});
    let sent = forwarded(
        placer
            .apply(asked(1, "j", wants, json!([{"argv": ["x"]}])))
            .await,
    );
    let steps = sent["params"]["steps"].as_array().unwrap();
    let reach = steps.iter().position(|s| s["name"] == REACH_STEP).unwrap();
    let fetch = steps
        .iter()
        .position(|s| s["name"] == "workspace: fetch")
        .unwrap();
    let checkout = steps
        .iter()
        .position(|s| s["name"] == "workspace: checkout")
        .unwrap();
    assert!(fetch < reach && reach < checkout);
    assert_eq!(
        steps[reach]["argv"],
        json!(["git", "cat-file", "-e", "551f5be8^{commit}"])
    );
}

/// A node installing its server's release takes no new job; the ones it holds run to their end
/// and are counted until they report (`node_update.rs` waits for none).
#[tokio::test]
async fn a_draining_node_takes_no_new_job_and_counts_the_held_ones_to_their_end() {
    let root = Root::new("drain");
    let placer = Placer::new(config(&root, 2)).with_free(plenty);
    let wants = json!({"workspace": {"repo": "mentis", "commit": "551f5be8"}});
    let steps = json!([{"name": "test", "argv": ["cargo", "test"]}]);
    forwarded(placer.apply(asked(7, "job-a", wants.clone(), steps.clone())).await);
    assert_eq!(placer.active(), 1);
    placer.drain();
    let refusal = refused(placer.apply(asked(8, "job-b", wants, steps)).await);
    assert_eq!(refusal["error"]["data"]["mentis/job"], "unplaceable", "{refusal}");
    assert!(
        refusal["error"]["message"].as_str().unwrap().contains("installing"),
        "{refusal}"
    );
    assert_eq!(placer.active(), 1);
    let done = json!({"jsonrpc": "2.0", "id": 7, "result": {"state": "succeeded", "steps": []}});
    placer.answer(format!("{done}\n").into_bytes()).await;
    assert_eq!(placer.active(), 0);
}

fn git_in(dir: &Path, args: &[&str]) -> String {
    let out = std::process::Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@t", "-c", "init.defaultBranch=main"])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

/// Run a placed job's own workspace steps (as MARS would, in order), stopping at the first
/// failure: which step failed, or `None`.
fn run_workspace_steps(sent: &Value) -> Option<String> {
    for step in sent["params"]["steps"].as_array().unwrap() {
        let name = step["name"].as_str().unwrap_or("");
        if !name.starts_with("workspace:") {
            continue;
        }
        let argv: Vec<&str> = step["argv"].as_array().unwrap().iter().map(|a| a.as_str().unwrap()).collect();
        let ok = std::process::Command::new(argv[0])
            .args(&argv[1..])
            .current_dir(step["cwd"].as_str().unwrap())
            .output()
            .unwrap()
            .status
            .success();
        if !ok {
            return Some(name.to_owned());
        }
    }
    None
}

/// B4c: a slot's checkout kept from an earlier `--job-repo` declaration fetches from the source
/// the node declares now, so a commit only there is reachable (the old `origin` never had it).
#[tokio::test]
async fn a_kept_checkout_fetches_from_the_source_declared_now_not_its_old_origin() {
    let root = Root::new("redeclared");
    let sources = root.0.join("sources");
    let a = sources.join("a");
    std::fs::create_dir_all(&a).unwrap();
    git_in(&a, &["init", "-q"]);
    std::fs::write(a.join("f"), "1").unwrap();
    git_in(&a, &["add", "f"]);
    git_in(&a, &["commit", "-qm", "one"]);
    let first = git_in(&a, &["rev-parse", "HEAD"]);
    git_in(&sources, &["clone", "-q", "a", "b"]);
    let b = sources.join("b");
    std::fs::write(b.join("f"), "2").unwrap();
    git_in(&b, &["commit", "-qam", "two"]);
    let second = git_in(&b, &["rev-parse", "HEAD"]);

    let declared = |source: &Path| {
        let mut config = config(&root, 1);
        config.repos = [("mentis".to_string(), source.display().to_string())].into();
        Placer::new(config).with_free(plenty)
    };
    let job = |commit: &str| {
        asked(1, "j", json!({"workspace": {"repo": "mentis", "commit": commit}}), json!([{"argv": ["x"]}]))
    };
    let sent = forwarded(declared(&a).apply(job(&first)).await);
    assert_eq!(run_workspace_steps(&sent), None, "{sent}");
    // The node now declares B; the checkout is reset and cloned from B so `second` is reachable.
    let sent = forwarded(declared(&b).apply(job(&second)).await);
    let steps = sent["params"]["steps"].as_array().unwrap();
    assert!(steps.iter().any(|s| s["name"] == "workspace: clone"), "{sent}");
    assert_eq!(run_workspace_steps(&sent), None, "{sent}");
    // A subsequent job for B keeps B's checkout without cloning again.
    let again = forwarded(declared(&b).apply(job(&second)).await);
    let again_steps = again["params"]["steps"].as_array().unwrap();
    assert!(again_steps.iter().all(|s| s["name"] != "workspace: clone"), "{again}");
    assert_eq!(run_workspace_steps(&again), None, "{again}");
}

/// B4c (rev3 finding): after `--job-repo` changes from A to B, the current declaration is
/// authoritative — a commit that existed only in A must be refused at `workspace: commit reachable`
/// rather than accepted from objects retained in the old checkout.
#[tokio::test]
async fn a_redeclared_source_rejects_a_commit_that_existed_only_in_the_old_source() {
    let root = Root::new("redeclared-old-only");
    let sources = root.0.join("sources");
    let a = sources.join("a");
    std::fs::create_dir_all(&a).unwrap();
    git_in(&a, &["init", "-q"]);
    std::fs::write(a.join("f"), "common").unwrap();
    git_in(&a, &["add", "f"]);
    git_in(&a, &["commit", "-qm", "common"]);
    git_in(&sources, &["clone", "-q", "a", "b"]);
    let b = sources.join("b");

    // Diverge A and B: `a_only` exists only in A, `b_only` exists only in B.
    std::fs::write(a.join("f"), "a-only").unwrap();
    git_in(&a, &["commit", "-qam", "a-only"]);
    let a_only = git_in(&a, &["rev-parse", "HEAD"]);
    // Pack A so Windows read-only `.git/objects/pack/*` files are exercised on checkout reset.
    git_in(&a, &["gc", "--quiet"]);

    std::fs::write(b.join("f"), "b-only").unwrap();
    git_in(&b, &["commit", "-qam", "b-only"]);
    let b_only = git_in(&b, &["rev-parse", "HEAD"]);

    let declared = |source: &Path| {
        let mut config = config(&root, 1);
        config.repos = [("mentis".to_string(), source.display().to_string())].into();
        Placer::new(config).with_free(plenty)
    };
    let job = |commit: &str| {
        asked(
            1,
            "j",
            json!({"workspace": {"repo": "mentis", "commit": commit}}),
            json!([{"argv": ["x"]}]),
        )
    };

    // First job clones and checks out `a_only` from A.
    let sent = forwarded(declared(&a).apply(job(&a_only)).await);
    assert_eq!(run_workspace_steps(&sent), None, "{sent}");

    // Redeclare the repository to B: requesting the A-only commit must stop at REACH_STEP.
    let sent = forwarded(declared(&b).apply(job(&a_only)).await);
    assert_eq!(
        run_workspace_steps(&sent).as_deref(),
        Some(REACH_STEP),
        "A-only commit {a_only} must not survive redeclaration to B: {sent}"
    );

    // A commit in B succeeds, reusing B's checkout without cloning again.
    let sent = forwarded(declared(&b).apply(job(&b_only)).await);
    let steps = sent["params"]["steps"].as_array().unwrap();
    assert!(
        steps.iter().all(|s| s["name"] != "workspace: clone"),
        "subsequent job on the same declared source keeps the checkout: {sent}"
    );
    assert_eq!(run_workspace_steps(&sent), None, "{sent}");

    // Requesting the A-only commit again on B is still refused at REACH_STEP.
    let sent = forwarded(declared(&b).apply(job(&a_only)).await);
    assert_eq!(
        run_workspace_steps(&sent).as_deref(),
        Some(REACH_STEP),
        "A-only commit {a_only} remains unreachable on B: {sent}"
    );
}
