//! `orient` of the whole Brain at the agent door, against Python's answer for the same grant: the
//! same bytes, but for the moment the Kinds are said to be read at.

use std::path::{Path, PathBuf};
use std::process::Command;

use mentis_record::{Brain, BrainOpener};
use mentis_ops::rules::permitted::permitted;
use mentis_server::orient::{self, Caller};
use mentis_server::worker_reads::Read;
use serde_json::{Map, Value, json};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

fn side(args: &[&str]) -> String {
    let executable =
        std::env::var_os("MENTIS_PARITY_PYTHON").expect("MENTIS_PARITY_PYTHON names the oracle");
    let done = Command::new(executable)
        .current_dir(repo_root())
        .env("PYTHONPATH", repo_root())
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .env("PYTHONIOENCODING", "utf-8")
        .arg(repo_root().join("crates/mentis-server/tests/support/orient_side.py"))
        .args(args)
        .output()
        .expect("Python starts");
    assert!(
        done.status.success(),
        "Python failed: {}",
        String::from_utf8_lossy(&done.stderr)
    );
    String::from_utf8(done.stdout)
        .expect("Python's output is UTF-8")
        .trim()
        .to_owned()
}

/// The answer with the second its Kinds were read at taken out (a refusal reads no Kinds).
fn unclocked(answer: &str) -> String {
    const KEY: &str = "\"as_read_at\": \"";
    let Some(at) = answer.find(KEY) else {
        return answer.to_owned();
    };
    let at = at + KEY.len();
    let end = at + answer[at..].find('"').expect("its end");
    format!("{}{}", &answer[..at], &answer[end..])
}

#[test]
fn orient_of_the_whole_brain_is_python_s_answer() {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("orient-whole-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let brain = root.to_str().unwrap();
    let seeded: Value = serde_json::from_str(&side(&["seed", brain])).unwrap();
    let record = Brain::open(&root).unwrap();

    let cases: [(&str, Option<&[&str]>, Value); 11] = [
        ("worker", Some(&[]), json!({})),
        // A page at a time, most recent activity first (agent access D4).
        ("worker", Some(&[]), json!({"limit": 2})),
        ("manual-session", None, json!({"limit": 1, "before": seeded["turns"]})),
        ("worker", None, json!({"before": "ent-no-such-conversation"})),
        ("organising", None, json!({"limit": -3, "before": ""})),
        ("organising", Some(&["open_topic", "respond", "coordinate"]), json!({"conversation": ""})),
        ("organising", None, json!({"conversation": null})),
        ("intake", None, json!({"conversation": false})),
        ("manual-session", None, json!({})),
        ("manual-session", Some(&["respond"]), json!({})),
        ("transient-read", None, json!({})),
    ];
    for (scope, operations, args) in &cases {
        let grant = json!({"scope": scope, "operations": operations});
        let expected = side(&["answer", brain, &grant.to_string(), &args.to_string()]);
        let arguments: Map<String, Value> = args.as_object().unwrap().clone();
        assert!(orient::asks_whole(&arguments), "{args}");
        let held: Option<Vec<String>> =
            operations.map(|ops| ops.iter().map(|op| (*op).to_owned()).collect());
        let caller = Caller {
            path: brain.to_owned(),
            may: permitted(Some(scope), held.as_deref()),
            session: *scope == "manual-session",
        };
        let got = match orient::read_whole(&record, &caller, &arguments, 1_800_000_000.5) {
            Read::Body(got) => String::from_utf8(got).unwrap(),
            other => panic!("orient {scope} is native ({other:?}): Python says {expected}"),
        };
        let (got, expected) = (unclocked(&got), unclocked(&expected));
        if got != expected {
            let at = got.bytes().zip(expected.bytes()).take_while(|(a, b)| a == b).count();
            let from = got.floor_char_boundary(at.saturating_sub(200));
            eprintln!("RUST  {}", &got[from..got.floor_char_boundary((at + 400).min(got.len()))]);
            eprintln!(
                "PY    {}",
                &expected[expected.floor_char_boundary(at.saturating_sub(200))
                    ..expected.floor_char_boundary((at + 400).min(expected.len()))]
            );
        }
        assert_eq!(got, expected, "{scope} {operations:?}");
    }

    // The fixture's shapes are there to be answered: this is not two empty lists agreeing.
    let caller = Caller { path: brain.to_owned(), may: Vec::new(), session: false };
    let Read::Body(got) = orient::read_whole(&record, &caller, &Map::new(), 0.0) else {
        panic!("native");
    };
    let got: Value = serde_json::from_slice(&got).unwrap();
    assert_eq!(got["you_may"], Value::Null);
    assert_eq!(got["conversations"].as_array().unwrap().len(), 4, "{got}");
    assert_eq!(got["conversations_page"]["total"], 4, "{got}");
    assert_eq!(got["conversations_page"]["next"], Value::Null, "{got}");
    // Most recent activity first.
    let times: Vec<f64> = got["conversations"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["last_active_at"].as_f64().unwrap())
        .collect();
    assert!(times.windows(2).all(|pair| pair[0] >= pair[1]), "{got}");
    assert!(!got.to_string().contains("Mark IV"), "{got}");
    let two = Map::from_iter([("limit".to_owned(), json!(2))]);
    let Read::Body(paged) = orient::read_whole(&record, &caller, &two, 0.0) else {
        panic!("native");
    };
    let paged: Value = serde_json::from_slice(&paged).unwrap();
    assert_eq!(paged["conversations"].as_array().unwrap().len(), 2, "{paged}");
    assert_eq!(paged["conversations_page"]["omitted"], 2, "{paged}");
    assert_eq!(paged["conversations_page"]["next"], paged["conversations"][1]["conversation"]);
    assert_eq!(got["participants"], 3, "{got}");
    let governing: Vec<&str> = got["standing_governance"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["id"].as_str().unwrap())
        .collect();
    assert_eq!(governing.len(), 7, "{got}");
    for held in ["long", "formed", "untitled", "switched"] {
        assert!(governing.contains(&seeded[held].as_str().unwrap()), "{held}: {got}");
    }
    // A named Conversation is the other composer's.
    let named = Map::from_iter([("conversation".to_owned(), seeded["turns"].clone())]);
    assert!(!orient::asks_whole(&named));

    drop(record);
    let _ = std::fs::remove_dir_all(root);
}
