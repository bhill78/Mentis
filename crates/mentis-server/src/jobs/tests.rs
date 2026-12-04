//! What a job may ask for, and what of its end the record keeps.

use serde_json::{Value, json};

use super::*;

fn asked(more: Value) -> Map<String, Value> {
    let mut args = json!({"what": "test mentis-ops", "steps": [{"argv": ["cargo", "test", "-p", "mentis-ops"]}],
                          "wall_clock_s": 600});
    for (k, v) in more.as_object().unwrap() {
        args[k] = v.clone();
    }
    args.as_object().unwrap().clone()
}

#[test]
fn a_job_is_normalized() {
    let job = spec(&asked(
        json!({"workspace": {"repo": "mentis", "commit": "551F5BE8"}}),
    ))
    .unwrap();
    assert_eq!(job["steps"][0]["cwd"], ".");
    assert_eq!(job["steps"][0]["name"], "step 1");
    assert_eq!(job["workspace"]["commit"], "551f5be8");
    assert_eq!(job["cpus"], 1);
    assert_eq!(job["memory_mb"], 0);
    assert_eq!(job["wall_clock_s"], 600);
    assert_eq!(job["node"], Value::Null);
    let default_wall = spec(&asked(json!({"wall_clock_s": null}))).unwrap();
    assert_eq!(default_wall["wall_clock_s"], 1800);
}

#[test]
fn what_a_job_may_not_ask_is_refused() {
    let cases = [
        json!({"what": " "}),
        json!({"steps": []}),
        json!({"steps": [{"argv": []}]}),
        json!({"steps": [{"argv": ["x"], "cwd": "../up"}]}),
        json!({"steps": [{"argv": ["x"], "cwd": "/etc"}]}),
        json!({"steps": [{"argv": ["x"], "cwd": "C:/Windows"}]}),
        json!({"wall_clock_s": 0}),
        json!({"wall_clock_s": WALL_MOST_S + 1}),
        json!({"workspace": {"repo": "mentis", "commit": "--upload-pack=x"}}),
        json!({"workspace": {"repo": "../etc", "commit": "abcdef1"}}),
        json!({"workspace": {"repo": "https://x/y", "commit": "abcdef1"}}),
        json!({"env": {"A B": "x"}}),
        json!({"requires": ["fine", "-bad"]}),
        json!({"cpus": 0}),
        json!({"node": "../x"}),
    ];
    for case in cases {
        assert!(spec(&asked(case.clone())).is_err(), "accepted {case}");
    }
    let many: Vec<Value> = (0..=MOST_STEPS).map(|_| json!({"argv": ["x"]})).collect();
    assert!(
        spec(&asked(json!({"steps": many})))
            .unwrap_err()
            .contains("steps")
    );
}

#[test]
fn the_record_keeps_exits_and_the_last_steps_tail_only() {
    let long = "x".repeat(TAIL_KEPT * 3);
    let end = JobEnd {
        result: "failed",
        summary: "the job failed at test".into(),
        node: Some("node-a".into()),
        said: json!({
            "outcome": "failed", "durationMs": 1200,
            "steps": [
                {"name": "build", "program": "cargo", "exitCode": 0, "durationMs": 1000,
                 "stdout": {"tail": long, "bytes": 99999}, "stderr": {"tail": "", "bytes": 0}},
                {"name": "test", "program": "cargo", "exitCode": 101, "durationMs": 200,
                 "stdout": {"tail": "running 3 tests", "bytes": 15}, "stderr": {"tail": long, "bytes": 99999}},
            ],
            "node": {"slot": 0, "log": "/srv/jobs/logs/j.log",
                     "artifacts": [{"path": "out/r.txt", "bytes": 9, "sha256": "ab"}, {"path": "gone", "missing": "not found"}]},
        }),
    };
    let kept = kept(&end);
    assert!(
        kept["steps"][0].get("stdoutTail").is_none(),
        "only the last step's tails are kept"
    );
    assert_eq!(kept["steps"][1]["exitCode"], 101);
    assert!(kept["steps"][1]["stderrTail"].as_str().unwrap().len() <= TAIL_KEPT + 3);
    let said = words("opr-1", "exp-1", &end, &kept);
    assert!(said.contains("Job opr-1 on request exp-1: failed"));
    assert!(said.contains("- test: exit 101"));
    assert!(said.contains("running 3 tests"));
    let evidence = evidence(&end);
    assert_eq!(evidence[0], "job log on node node-a: /srv/jobs/logs/j.log");
    assert!(evidence[1].contains("sha256 ab, 9 bytes"));
    assert!(evidence[2].contains("not found"));
}

#[test]
fn runs_are_taken_out_of_the_answer() {
    let mut body = pyjson::loads(
        r#"{"ok": true, "run_jobs": [{"operation": "opr-1", "job": {"what": "x"}}]}"#,
    )
    .unwrap();
    let runs = take_runs(&mut body);
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0]["operation"], "opr-1");
    assert!(body.get(RUN_JOBS).is_none());
    assert!(take_runs(&mut body).is_empty());
}
