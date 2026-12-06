//! Placing and queueing jobs over what nodes declare, without a node.

use serde_json::{Value, json};

use super::*;

fn node(id: &str, slots: u64, cpus: u64, memory: u64, repos: &[&str], caps: &[&str]) -> NodeJobs {
    NodeJobs::of(
        id,
        &json!({"jobs": {"slots": slots, "cpus": cpus, "memoryMb": memory, "repos": repos, "diskFloorGb": 10},
                "capabilities": caps, "commit": crate::mars::build_commit()}),
    )
    .unwrap()
}

fn job(more: Value) -> Value {
    let mut j = json!({"what": "t", "steps": [{"argv": ["x"]}], "cpus": 1, "memory_mb": 0, "requires": [],
                       "workspace": null, "node": null, "wall_clock_s": 60});
    for (k, v) in more.as_object().unwrap() {
        j[k] = v.clone();
    }
    j
}

#[test]
fn a_hello_without_jobs_takes_none() {
    assert_eq!(NodeJobs::of("n", &json!({"capabilities": []})), None);
    assert_eq!(NodeJobs::of("n", &json!({"jobs": {"slots": 0}})), None);
    assert_eq!(NodeJobs::of("n", &json!({"jobs": null})), None);
}

#[test]
fn what_a_node_could_ever_take() {
    let n = node("legion", 2, 8, 16_000, &["mentis"], &["build:rust"]);
    assert!(n.could_take(&job(json!({}))).is_ok());
    assert!(
        n.could_take(&job(
            json!({"workspace": {"repo": "mentis", "commit": "abcdef1"}})
        ))
        .is_ok()
    );
    assert!(
        n.could_take(&job(
            json!({"workspace": {"repo": "mars", "commit": "abcdef1"}})
        ))
        .unwrap_err()
        .contains("no repository mars")
    );
    assert!(
        n.could_take(&job(json!({"requires": ["build:rust"]})))
            .is_ok()
    );
    assert!(
        n.could_take(&job(json!({"requires": ["brain-data"]})))
            .unwrap_err()
            .contains("brain-data")
    );
    assert!(
        n.could_take(&job(json!({"cpus": 9})))
            .unwrap_err()
            .contains("8 cpus")
    );
    assert!(n.could_take(&job(json!({"memory_mb": 20_000}))).is_err());
    assert!(
        n.could_take(&job(json!({"node": "devbox"})))
            .unwrap_err()
            .contains("not the node asked for")
    );
    let undeclared = node("x", 1, 4, 0, &[], &[]);
    assert!(
        undeclared
            .could_take(&job(json!({"memory_mb": 100})))
            .unwrap_err()
            .contains("declares no memory")
    );
    assert!(
        undeclared.could_take(&job(json!({}))).is_ok(),
        "a job asking no memory needs none declared"
    );
}

#[test]
fn a_job_needing_a_platform_goes_only_to_a_node_declaring_it() {
    let declared = |platform: &str| {
        NodeJobs::of(
            "n",
            &json!({"jobs": {"slots": 1, "cpus": 4, "memoryMb": 0, "repos": [], "platform": platform},
                    "commit": crate::mars::build_commit()}),
        )
        .unwrap()
    };
    let windows = job(json!({"platform": "windows-x86_64"}));
    assert!(declared("windows-x86_64").could_take(&windows).is_ok());
    assert!(
        declared("linux-x86_64")
            .could_take(&windows)
            .unwrap_err()
            .contains("is linux-x86_64, the job needs windows-x86_64")
    );
    let silent = node("old", 1, 4, 0, &[], &[]);
    assert!(
        silent
            .could_take(&windows)
            .unwrap_err()
            .contains("declares no platform")
    );
    assert!(
        silent.could_take(&job(json!({}))).is_ok(),
        "a job naming no platform runs on any"
    );
}

#[test]
fn never_more_at_once_than_a_node_declares_and_the_rest_wait() {
    let jobs = Jobs::default();
    let nodes = [node("devbox", 2, 6, 0, &["mentis"], &[])];
    for op in ["a", "b", "c"] {
        jobs.enqueue(op, job(json!({"cpus": 2})));
    }
    let first = jobs.decide(&nodes);
    let started: Vec<&str> = first.start.iter().map(|(op, _, _)| op.as_str()).collect();
    assert_eq!(started, ["a", "b"], "two slots");
    assert!(first.unplaceable.is_empty());
    // Deciding again starts nothing more: both slots are held.
    assert!(jobs.decide(&nodes).start.is_empty());
    assert_eq!(
        jobs.view()["queued"].as_array().unwrap().len(),
        1,
        "c waits; it is not refused"
    );
    jobs.ended("a");
    let next = jobs.decide(&nodes);
    assert_eq!(next.start.len(), 1);
    assert_eq!(next.start[0].0, "c");
}

#[test]
fn cpus_and_memory_bound_what_runs_together() {
    let jobs = Jobs::default();
    let nodes = [node("legion", 4, 8, 16_000, &[], &[])];
    jobs.enqueue("big", job(json!({"cpus": 6, "memory_mb": 12_000})));
    jobs.enqueue("small-cpu", job(json!({"cpus": 4})));
    jobs.enqueue("small-mem", job(json!({"cpus": 1, "memory_mb": 8_000})));
    jobs.enqueue("tiny", job(json!({"cpus": 2, "memory_mb": 1_000})));
    let decided = jobs.decide(&nodes);
    let started: Vec<&str> = decided.start.iter().map(|(op, _, _)| op.as_str()).collect();
    // big takes 6 cpus and 12 GB; small-cpu would need 10 cpus; small-mem 20 GB; tiny fits.
    assert_eq!(started, ["big", "tiny"]);
}

#[test]
fn a_job_goes_where_there_is_most_room() {
    let jobs = Jobs::default();
    let nodes = [node("a", 1, 4, 0, &[], &[]), node("b", 3, 4, 0, &[], &[])];
    jobs.enqueue("one", job(json!({})));
    let decided = jobs.decide(&nodes);
    assert_eq!(decided.start[0].1, "b");
}

#[test]
fn a_job_no_node_could_take_is_reported_not_queued() {
    let jobs = Jobs::default();
    jobs.enqueue("nowhere", job(json!({"requires": ["gpu"]})));
    let decided = jobs.decide(&[node("a", 1, 4, 0, &[], &[])]);
    assert_eq!(decided.unplaceable.len(), 1);
    assert!(decided.unplaceable[0].1.contains("does not declare gpu"));
    jobs.enqueue("no-node", job(json!({})));
    let none = jobs.decide(&[]);
    assert!(none.unplaceable[0].1.contains("--job-root"));
    assert_eq!(jobs.view()["queued"], json!([]));
}

/// F-L2-R1: a job found unplaceable at submission stays unplaceable even where a node that could
/// now take it has connected since -- the submission-time finding is sticky, not re-judged, so a
/// job whose consent was never judged against the live catalogue can never be started by it.
#[test]
fn a_forced_unplaceable_job_is_never_started_even_by_a_node_that_could_now_take_it() {
    let jobs = Jobs::default();
    jobs.enqueue_for(
        "sticky",
        None,
        job(json!({"requires": ["gpu"]})),
        Some("no linked node can take it: nope declares no gpu".to_owned()),
    );
    // A node that newly connected could take the job; `decide` must not consult it for "sticky".
    let able_now = [node("newcomer", 1, 4, 0, &[], &["gpu"])];
    let decided = jobs.decide(&able_now);
    assert!(decided.start.is_empty(), "never started, however it looks now");
    assert_eq!(decided.unplaceable.len(), 1);
    assert_eq!(decided.unplaceable[0].0, "sticky");
    assert_eq!(
        decided.unplaceable[0].1,
        "no linked node can take it: nope declares no gpu",
        "the original reason stands, not a reason recomputed against the new node"
    );
    assert!(jobs.view()["queued"].as_array().unwrap().is_empty());
}

/// F-L2: `unplaceable_reason` is `decide`'s own basis (above) and `submit_job`'s, read ahead of
/// any owner question (`jobs.rs::submit_job`), so it must agree with `decide` on the same nodes.
#[test]
fn unplaceable_reason_says_each_nodes_reason_or_none_if_one_could_take_it() {
    let declared = |platform: &str| {
        NodeJobs::of(
            "n",
            &json!({"jobs": {"slots": 1, "cpus": 4, "memoryMb": 0, "repos": [], "platform": platform},
                    "commit": crate::mars::build_commit()}),
        )
        .unwrap()
    };
    let needs_mac = job(json!({"platform": "macos-aarch64"}));
    let nodes = [declared("linux-x86_64"), declared("windows-x86_64")];
    let why = unplaceable_reason(&nodes, &needs_mac).expect("no node declares macos-aarch64");
    assert!(why.contains("no linked node can take it"), "{why}");
    assert!(why.contains("is linux-x86_64, the job needs macos-aarch64"), "{why}");
    assert!(why.contains("is windows-x86_64, the job needs macos-aarch64"), "{why}");
    assert!(unplaceable_reason(&[], &needs_mac).unwrap().contains("--job-root"));

    // One of two nodes could take it: no reason at all, whether or not it has room now.
    let mixed = [declared("macos-aarch64"), declared("linux-x86_64")];
    assert_eq!(unplaceable_reason(&mixed, &needs_mac), None);
    assert_eq!(unplaceable_reason(&mixed, &job(json!({}))), None);
}

#[test]
fn a_job_turned_away_for_room_goes_first_and_gives_up_in_the_end() {
    let jobs = Jobs::default();
    let nodes = [node("a", 1, 4, 0, &[], &[])];
    jobs.enqueue("first", job(json!({})));
    jobs.enqueue("second", job(json!({})));
    assert_eq!(jobs.decide(&nodes).start[0].0, "first");
    assert!(jobs.turned_away("first", job(json!({}))));
    assert_eq!(
        jobs.decide(&nodes).start[0].0,
        "first",
        "it keeps its place at the head"
    );
    for _ in 1..MOST_TRIES - 1 {
        assert!(jobs.turned_away("first", job(json!({}))));
        jobs.decide(&nodes);
    }
    assert!(
        !jobs.turned_away("first", job(json!({}))),
        "given up after MOST_TRIES"
    );
    assert_eq!(jobs.decide(&nodes).start[0].0, "second");
}

#[test]
fn a_job_is_queued_once() {
    let jobs = Jobs::default();
    jobs.enqueue("same", job(json!({})));
    jobs.enqueue("same", job(json!({})));
    assert_eq!(jobs.view()["queued"].as_array().unwrap().len(), 1);
}

#[test]
fn how_a_job_ended_is_said_plainly() {
    let ok = ended(
        "n",
        60,
        json!({"outcome": "succeeded", "durationMs": 4200, "steps": []}),
    );
    assert_eq!(ok.result, "succeeded");
    assert!(ok.summary.contains("succeeded on node n"));
    let failed = ended(
        "n",
        60,
        json!({"outcome": "failed", "steps": [{"name": "test", "exitCode": 101}]}),
    );
    assert_eq!(failed.result, "failed");
    assert!(failed.summary.contains("at test (exit 101)"));
    let slow = ended(
        "n",
        60,
        json!({"outcome": "timed_out", "steps": [{"name": "test"}]}),
    );
    assert_eq!(slow.result, "failed");
    assert!(slow.summary.contains("wall-clock limit of 60 s"));
    assert_eq!(
        ended("n", 60, json!({"outcome": "cancelled"})).result,
        "unknown"
    );
}

#[test]
fn a_stopped_requests_jobs_leave_the_queue_or_are_named_for_cancelling() {
    let jobs = Jobs::default();
    let nodes = [node("a", 1, 4, 0, &[], &[])];
    jobs.enqueue_for("runs", Some("req-stopped"), job(json!({})), None);
    jobs.enqueue_for("waits", Some("req-stopped"), job(json!({})), None);
    jobs.enqueue_for("other", Some("req-going-on"), job(json!({})), None);
    assert_eq!(jobs.decide(&nodes).start[0].0, "runs");
    let (dropped, running) = jobs.of_requests(&["req-stopped".to_owned()]);
    assert_eq!(dropped, ["waits"]);
    assert_eq!(running, [("runs".to_owned(), "a".to_owned())]);
    let view = jobs.view();
    let queued: Vec<&str> = view["queued"]
        .as_array()
        .unwrap()
        .iter()
        .map(|q| q["operation"].as_str().unwrap())
        .collect::<Vec<_>>()
        .leak()
        .to_vec();
    assert_eq!(
        queued,
        ["other"],
        "only the stopped request's jobs leave the queue"
    );
    // A turned-away job keeps whose it is.
    assert!(jobs.turned_away("runs", job(json!({}))));
    let (dropped, _) = jobs.of_requests(&["req-stopped".to_owned()]);
    assert_eq!(dropped, ["runs"]);
}

/// rev2 F1: a job the owner is asked about is held, not queued: no node is given it until the
/// owner allows it; a stop of its request takes it out of the hold (to be retired and reported),
/// and once out of the hold the waiter does nothing more with it.
#[test]
fn a_job_held_for_the_owner_is_never_placed_until_allowed() {
    let jobs = Jobs::default();
    let held = json!({"form": "opr-f", "expectation": "opr-q", "requested": "opr-r",
                      "run": {"run": "opr-run", "at": 1.5, "actor": "ent-a", "conversation": "ent-c",
                              "turn": "ent-t", "execution": "exe-1", "runtime": "claude"}});
    jobs.hold("opr-j1", Some("opr-req"), held.clone());
    let n = [node("n", 2, 8, 0, &[], &[])];
    assert_eq!(
        jobs.decide(&n),
        Decided::default(),
        "a held job is not placed"
    );
    assert_eq!(jobs.view()["held_for_owner"][0]["form"], "opr-f");
    let (opened, run) = question_of(&held).expect("the question reads back");
    assert_eq!(
        (opened.form.as_str(), run.run.as_str(), run.at),
        ("opr-f", "opr-run", 1.5)
    );
    assert!(question_of(&json!({"form": "opr-f"})).is_none());

    // Allowed: out of the hold and queued, then placed.
    assert!(jobs.unhold("opr-j1"));
    jobs.enqueue_for("opr-j1", Some("opr-req"), job(json!({})), None);
    assert_eq!(jobs.decide(&n).start.len(), 1);

    // A stopped request's held job is taken out for retiring; its waiter then finds nothing.
    jobs.hold("opr-j2", Some("opr-req2"), held.clone());
    jobs.hold("opr-j3", Some("opr-other"), held);
    let stopped = jobs.held_of_requests(&["opr-req2".to_owned()]);
    assert_eq!(
        stopped
            .iter()
            .map(|(op, _)| op.as_str())
            .collect::<Vec<_>>(),
        vec!["opr-j2"]
    );
    assert!(!jobs.unhold("opr-j2"));
    assert!(jobs.unhold("opr-j3"));
}

/// accept6 D8 for jobs: a node whose binaries are another release's, or too old to say their
/// commit, is given no job, and the job that only it could take is reported with the reason.
#[test]
fn a_node_of_another_release_takes_no_job() {
    let server = "a".repeat(40);
    let hello = |commit: Option<&str>| json!({"jobs": {"slots": 2, "cpus": 4, "memoryMb": 0, "repos": ["mentis"]}, "commit": commit});
    let same = NodeJobs::of_server(Some(&server), "same", &hello(Some(&server))).unwrap();
    let other = NodeJobs::of_server(Some(&server), "other", &hello(Some(&"b".repeat(40)))).unwrap();
    let silent = NodeJobs::of_server(Some(&server), "silent", &hello(None)).unwrap();
    let any = job(json!({}));
    assert!(same.could_take(&any).is_ok());
    assert!(same.build_differs.is_none());
    let why = other.could_take(&any).unwrap_err();
    assert!(
        why.contains("runs build bbbbbbbbbbbb but this server is build aaaaaaaaaaaa"),
        "{why}"
    );
    assert!(
        why.contains("update the node's binaries with this release"),
        "{why}"
    );
    let why = silent.could_take(&any).unwrap_err();
    assert!(why.contains("does not report its commit"), "{why}");
    // A server built without a checkout has nothing to compare.
    assert!(
        NodeJobs::of_server(None, "other", &hello(Some("b")))
            .unwrap()
            .could_take(&any)
            .is_ok()
    );

    // Beside a node of this release, the job goes there; alone, it is not run, and says why.
    let jobs = Jobs::default();
    jobs.enqueue("op-1", any.clone());
    let started = jobs.decide(&[other.clone(), same.clone()]).start;
    assert_eq!(
        started
            .iter()
            .map(|(_, n, _)| n.as_str())
            .collect::<Vec<_>>(),
        vec!["same"]
    );
    jobs.enqueue("op-2", any.clone());
    let decided = jobs.decide(&[other.clone()]);
    assert!(decided.start.is_empty());
    assert!(
        decided.unplaceable[0]
            .1
            .contains("update the node's binaries"),
        "{:?}",
        decided.unplaceable
    );
    // Named, it is refused with the reason, never put elsewhere.
    jobs.enqueue("op-3", job(json!({"node": "other"})));
    let decided = jobs.decide(&[other, same]);
    assert!(decided.start.is_empty());
    assert!(
        decided.unplaceable[0].1.contains("runs build bbbbbbbbbbbb"),
        "{:?}",
        decided.unplaceable
    );
}

fn on(platform: &str, env: &[&str]) -> NodeJobs {
    NodeJobs::of(
        &format!("n-{platform}"),
        &json!({"jobs": {"slots": 1, "cpus": 4, "memoryMb": 0, "repos": ["mentis"], "platform": platform,
                         "env": env},
                "commit": crate::mars::build_commit()}),
    )
    .unwrap()
}

/// distaccept E-9: a job whose env names a path of one kind of machine goes only to that kind of
/// node; the variables a node gives its jobs itself are its own, whatever the job sent.
#[test]
fn a_job_with_paths_in_its_env_goes_only_where_they_are_paths() {
    let windows = on("windows-x86_64", &[]);
    let linux = on("linux-x86_64", &[]);
    let with_windows_path = job(json!({"env": {"MENTIS_R1_FIXTURES": r"C:\Work\fixtures"}}));
    assert!(windows.could_take(&with_windows_path).is_ok());
    assert_eq!(
        linux.could_take(&with_windows_path).unwrap_err(),
        "n-linux-x86_64 is linux-x86_64, and the job's env MENTIS_R1_FIXTURES is a Windows path"
    );
    let with_posix_path = job(json!({"env": {"MENTIS_R1_FIXTURES": "/srv/fixtures"}}));
    assert!(linux.could_take(&with_posix_path).is_ok());
    assert!(windows.could_take(&with_posix_path).is_err());
    let plain = job(json!({"env": {"RUSTFLAGS": "-Dwarnings", "URL": "https://x/y"}}));
    assert!(windows.could_take(&plain).is_ok() && linux.could_take(&plain).is_ok());
    // The node's own variable: the job's value for it never decides.
    let own = on("linux-x86_64", &["MENTIS_R1_FIXTURES"]);
    assert!(own.could_take(&with_windows_path).is_ok());
    // Nor does a place the node writes itself: its job places always, the build cache with a
    // checkout (without one the job's own CARGO_TARGET_DIR stands, so it is judged).
    let places = job(json!({"env": {"MENTIS_JOB_CACHE": r"C:\x", "CARGO_TARGET_DIR": r"C:\t"},
                            "workspace": {"repo": "mentis", "commit": "abcdef1"}}));
    assert!(linux.could_take(&places).is_ok());
    let no_checkout = job(json!({"env": {"CARGO_TARGET_DIR": r"C:\t"}}));
    assert!(linux.could_take(&no_checkout).is_err());
    // A node that declares no platform takes no job with a path in its env.
    let silent = node("old", 1, 4, 0, &[], &[]);
    assert!(silent.could_take(&with_posix_path).is_err());
    // The scheduler places it where it fits.
    let jobs = Jobs::default();
    jobs.enqueue("j", with_windows_path);
    let decided = jobs.decide(&[linux, windows]);
    assert_eq!(decided.start[0].1, "n-windows-x86_64");
}

/// distaccept E-11: a variable a node gives its jobs is its capability `env:NAME`, so a job that
/// needs the oracle is placed only where the node provides it.
#[test]
fn a_job_needing_a_nodes_variable_goes_only_where_it_is_given() {
    let oracle = on("linux-x86_64", &["MENTIS_PARITY_PYTHON"]);
    let bare = on("windows-x86_64", &[]);
    let needs = job(json!({"requires": ["env:MENTIS_PARITY_PYTHON"]}));
    assert!(oracle.could_take(&needs).is_ok());
    assert_eq!(
        bare.could_take(&needs).unwrap_err(),
        "n-windows-x86_64 does not declare env:MENTIS_PARITY_PYTHON"
    );
    let jobs = Jobs::default();
    jobs.enqueue("j", needs);
    assert_eq!(jobs.decide(&[bare, oracle]).start[0].1, "n-linux-x86_64");
}

/// distaccept E-9: a node whose source lacks the job's commit is not tried again for it; the job
/// goes to another node that declares the repository, or is reported with every node's reason.
#[test]
fn a_job_whose_commit_a_node_lacks_is_placed_elsewhere_or_reported() {
    let pinned = job(json!({"workspace": {"repo": "mentis", "commit": "abcdef1"}}));
    let failed_at = |step: &str| {
        json!({"outcome": "failed", "steps": [
            {"name": "workspace: fetch", "exitCode": 0},
            {"name": step, "exitCode": 128}]})
    };
    assert_eq!(
        unreached("n-a", &pinned, &failed_at(crate::mars::node_jobs::REACH_STEP)).unwrap(),
        "n-a's source of mentis does not have commit abcdef1 (fetched; push it where that node \
         fetches)"
    );
    assert_eq!(unreached("n-a", &pinned, &failed_at("test")), None);
    assert_eq!(
        unreached("n-a", &pinned, &json!({"outcome": "succeeded", "steps": []})),
        None
    );

    let a = NodeJobs::of(
        "n-a",
        &json!({"jobs": {"slots": 2, "cpus": 4, "memoryMb": 0, "repos": ["mentis"]},
                "commit": crate::mars::build_commit()}),
    )
    .unwrap();
    let b = node("n-b", 1, 4, 0, &["mentis"], &[]);
    let jobs = Jobs::default();
    jobs.enqueue("j", pinned.clone());
    let first = jobs.decide(&[a.clone(), b.clone()]);
    assert_eq!(first.start[0].1, "n-a", "the most free slots first");
    let why = unreached("n-a", &pinned, &failed_at(crate::mars::node_jobs::REACH_STEP)).unwrap();
    jobs.not_on("j", "n-a", why.clone(), first.start[0].2.clone());
    let second = jobs.decide(&[a.clone(), b.clone()]);
    assert_eq!(second.start[0].1, "n-b", "never the node that lacks it again");
    let why_b = "n-b's source of mentis does not have commit abcdef1".to_owned();
    jobs.not_on("j", "n-b", why_b.clone(), second.start[0].2.clone());
    let last = jobs.decide(&[a, b]);
    assert!(last.start.is_empty());
    assert_eq!(
        last.unplaceable,
        vec![(
            "j".to_owned(),
            format!("no linked node can take it: {why}; {why_b}")
        )]
    );
}

/// distaccept E-10: a node whose link has ended is listed with that reason, so a job that needs it
/// is reported at once saying the node went (never left waiting), and other jobs go elsewhere.
#[test]
fn a_job_needing_a_node_that_went_is_reported_saying_so() {
    assert_eq!(
        gone_words("node-legion", Some(1000.0), 1000.0 + 7.0 * 60.0),
        "node-legion is not linked now: its link ended 7 minutes ago, and it takes nothing \
         until it links again (restart the node there)"
    );
    assert!(gone_words("n", Some(10.0), 20.0).contains("ended under a minute ago"));
    let gone = NodeJobs::unlinked("node-legion", gone_words("node-legion", Some(0.0), 120.0));
    let here = node("node-devbox", 1, 4, 0, &["mentis"], &[]);
    let jobs = Jobs::default();
    jobs.enqueue("pinned", job(json!({"node": "node-legion"})));
    jobs.enqueue("free", job(json!({})));
    let decided = jobs.decide(&[here, gone]);
    assert_eq!(
        decided.unplaceable,
        vec![(
            "pinned".to_owned(),
            "no linked node can take it: node-devbox is not the node asked for (node-legion); \
             node-legion is not linked now: its link ended 2 minutes ago, and it takes nothing \
             until it links again (restart the node there)"
                .to_owned()
        )]
    );
    assert_eq!(decided.start.len(), 1);
    assert_eq!(decided.start[0].0, "free");
    assert_eq!(decided.start[0].1, "node-devbox");
}

#[test]
fn owner_refusal_summary_carries_the_owners_words_when_there_are_any() {
    assert_eq!(
        owner_refusal_summary(None),
        "the owner refused the steps it asked permission for"
    );
    assert_eq!(
        owner_refusal_summary(Some("")),
        "the owner refused the steps it asked permission for"
    );
    assert_eq!(
        owner_refusal_summary(Some("because it touches prod")),
        "the owner refused the steps it asked permission for: because it touches prod"
    );
}
