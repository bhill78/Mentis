use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use mentis_record::Flow;
use mentis_record::pyjson::{self, Py};
use mentis_record::write::{ActRecord, Writer, WriterConfig};
use mentis_server::mars::model::{self, Need};
use serde_json::{Value, json};

fn python(cases: &Value) -> Value {
    let exe = std::env::var_os("MENTIS_PARITY_PYTHON")
        .expect("MENTIS_PARITY_PYTHON names the Python dispatcher oracle");
    let side =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/support/native_model_side.py");
    let mut child = Command::new(exe)
        .arg("-I")
        .arg(side)
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("the model-selection oracle starts");
    child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(cases.to_string().as_bytes())
        .unwrap();
    let done = child.wait_with_output().unwrap();
    assert!(
        done.status.success(),
        "model-selection oracle failed: {}",
        String::from_utf8_lossy(&done.stderr)
    );
    serde_json::from_slice(&done.stdout).unwrap()
}

fn brain() -> PathBuf {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!(
        "native-model-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let made = Command::new(
        std::env::var_os("MENTIS_PARITY_PYTHON")
            .expect("MENTIS_PARITY_PYTHON names the corpus-creating oracle"),
    )
    .current_dir(&repo)
    .env("PYTHONPATH", &repo)
    .env("PYTHONDONTWRITEBYTECODE", "1")
    .arg("-c")
    .arg("import sys\nfrom mentis.api import create_corpus\ncreate_corpus(sys.argv[1]).close()")
    .arg(&root)
    .output()
    .unwrap();
    assert!(
        made.status.success(),
        "{}",
        String::from_utf8_lossy(&made.stderr)
    );
    root
}

fn need(value: &Value) -> Need {
    Need {
        level: value["level"].as_str().unwrap().into(),
        open: value["open"].as_bool().unwrap(),
        soft: value.get("soft").and_then(Value::as_bool).unwrap_or(false),
        sources: value
            .get("sources")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect(),
    }
}

fn normalized(row: &model::Judged) -> Value {
    json!({
        "runtime": row.candidate.runtime,
        "model": row.candidate.model,
        "aliases": row.candidate.aliases,
        "efforts": row.candidate.efforts,
        "effort_in_id": row.candidate.effort_in_id,
        "status": row.candidate.status,
        "group": row.candidate.group,
        "order": row.candidate.order,
        "source": row.candidate.source,
        "tools": row.candidate.tools,
        "effort": row.effort,
        "send_effort": row.send_effort,
        "effort_verified": row.effort_verified,
        "verdict": row.verdict,
        "by": row.by,
        "statement": row.statement,
        "strength": [row.strength.0, row.strength.1 as i8],
        "usable": row.usable,
        "why": row.why,
        "effort_floor_unverified": row.effort_floor_unverified,
    })
}

#[test]
fn catalogue_standing_aliases_and_efforts_match_the_python_oracle() {
    let cases = json!([
        {
            "backend": {"id":"claude", "effectiveDefaultModel":"sonnet", "modelCatalogue":{"models":[
                {"id":"latest", "aliasOf":"sonnet"},
                {"id":"sonnet", "aliases":["stable"], "status":"listed", "efforts":["high","medium"],
                 "quotaGroup":"pro", "capabilities":{"tools":"supported"}},
                {"id":"opus", "status":"refused", "efforts":["high"]},
                {"id":"tiny", "status":"listed", "efforts":["low"],
                 "capabilities":{"tools":"unsupported"}},
                {"id":"mystery", "status":"listed", "efforts":null}
            ]}},
            "need":{"level":"substantial", "open":false, "soft":false, "sources":["stated"]},
            "statements":[
                {"id":"legacy", "source":"legacy-tier", "pattern":"sonnet", "runtimes":null,
                 "reasoning_max":"light", "open":false},
                {"id":"family", "source":"owner", "pattern":"s*", "runtimes":["claude"],
                 "reasoning_max":"deep", "open":true},
                {"id":"exact", "source":"owner", "pattern":"sonnet", "runtimes":["claude"],
                 "reasoning_max":"substantial", "open":false},
                {"id":"all", "source":"owner", "pattern":"*", "runtimes":null,
                 "reasoning_max":"deep", "open":true}
            ],
            "verdicts":[["sonnet",["stable","latest"]],["stable",[]],["other",[]]]
        },
        {
            "backend":{"id":"antigravity", "models":["gemini-low","gemini-high"],
                       "routingModels":[{"id":"gemini-low","tier":"economy","efforts":["low"]},
                                        {"id":"gemini-high","tier":"frontier","efforts":["high"]}]},
            "need":{"level":"deep", "open":true},
            "effort":"high",
            "statements":[{"id":"bracket", "source":"owner", "pattern":"gemini-[hl]*", "runtimes":null,
                           "reasoning_max":"deep", "open":true}],
            "verdicts":[["gemini-high",[]],["gemini-medium",[]]]
        }
    ]);
    let expected = python(&cases);
    let mut actual = Vec::new();
    for case in cases.as_array().unwrap() {
        let backend = &case["backend"];
        let need = need(&case["need"]);
        let statements = case["statements"].as_array().unwrap();
        let candidates = model::candidates_of(backend);
        let mut rows: Vec<_> = candidates
            .iter()
            .cloned()
            .map(|candidate| {
                model::judge(
                    backend,
                    candidate,
                    &need,
                    statements,
                    case.get("effort").and_then(Value::as_str),
                )
                .unwrap()
            })
            .collect();
        let default = model::default_model(backend);
        rows.sort_by(|left, right| {
            left.rank()
                .cmp(&right.rank())
                .then_with(|| {
                    let left_default = left.candidate.model.as_deref() == default;
                    let right_default = right.candidate.model.as_deref() == default;
                    right_default.cmp(&left_default)
                })
                .then_with(|| left.candidate.order.cmp(&right.candidate.order))
        });
        let verdicts: Vec<_> = case["verdicts"]
            .as_array()
            .unwrap()
            .iter()
            .map(|asked| {
                let aliases: Vec<_> = asked[1]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|value| value.as_str().unwrap().to_owned())
                    .collect();
                serde_json::to_value(
                    model::verdict(
                        statements,
                        backend["id"].as_str().unwrap(),
                        asked[0].as_str().unwrap(),
                        &aliases,
                        &need,
                    )
                    .unwrap(),
                )
                .unwrap()
            })
            .collect();
        actual.push(json!({
            "candidates": candidates,
            "judged": rows.iter().map(normalized).collect::<Vec<_>>(),
            "verdicts": verdicts,
        }));
    }
    // Python serializes `(rank, bool)` as `[rank, bool]`, while the explicit Rust construction
    // above used an integer for its second tuple field. Correct that representation before parity.
    for row in actual
        .iter_mut()
        .flat_map(|case| case["judged"].as_array_mut().unwrap())
    {
        row["strength"][1] = Value::Bool(row["strength"][1].as_i64() == Some(1));
    }
    assert_eq!(Value::Array(actual), expected);
}

#[test]
fn current_standing_is_read_inside_the_writer_transaction_with_a_bounded_plan() {
    const PLAN: &str = "EXPLAIN QUERY PLAN SELECT id, act, about, detail FROM operational \
        WHERE act IN ('suitability-established', 'suitability-superseded', \
                      'suitability-declined') ORDER BY seq";
    let root = brain();
    let (writer, task) = Writer::open(&root, WriterConfig::default()).unwrap();
    writer
        .append_act(ActRecord {
            id: "opr-000000000001".into(),
            at: 1.0,
            actor: "ent-owner".into(),
            act: "suitability-established".into(),
            detail: pyjson::loads(
                r#"{"pattern":"native-*","runtimes":["codex"],"reasoning_max":"deep","open":true,"insufficient":false,"basis":"measured","evidence":[]}"#,
            ),
            ..ActRecord::default()
        })
        .unwrap();
    writer
        .append_act(ActRecord {
            id: "opr-000000000002".into(),
            at: 2.0,
            actor: "ent-owner".into(),
            act: "suitability-superseded".into(),
            about: Some(Py::List(vec![Py::str("legacy-tier:gpt-6-luna")])),
            ..ActRecord::default()
        })
        .unwrap();
    let plan = |writer: &Writer| {
        writer
            .run(|tx| {
                let mut rows = Vec::new();
                tx.query(PLAN, &[], &mut |row| {
                    rows.push(row.value(3)?.text().unwrap_or_default().to_owned());
                    Ok(Flow::Continue)
                })?;
                Ok(rows)
            })
            .unwrap()
    };
    let before = plan(&writer);
    let standing = writer.run(model::standing).unwrap();
    assert_eq!(
        standing.len(),
        7,
        "six legacy statements plus the owner statement"
    );
    assert!(standing.iter().any(|row| row["id"] == "opr-000000000001"));
    assert!(
        !standing
            .iter()
            .any(|row| row["id"] == "legacy-tier:gpt-6-luna")
    );
    assert!(
        before
            .iter()
            .any(|step| step.contains("idx_operational_act")),
        "standing reads only the three indexed act kinds: {before:?}"
    );

    for n in 0..20 {
        writer
            .append_act(ActRecord {
                id: format!("opr-{:012x}", 0x100 + n),
                at: 10.0 + f64::from(n),
                actor: "mentis".into(),
                act: "unrelated-history".into(),
                ..ActRecord::default()
            })
            .unwrap();
    }
    assert_eq!(
        before,
        plan(&writer),
        "tenfold unrelated history keeps the exact plan"
    );
    drop(writer);
    task.join();
}

#[test]
fn unknown_exploratory_and_named_policy_matches_python_selection() {
    let backend = json!({"id":"codex", "available":true, "capabilities":[], "lacks":{},
    "supports":{"mcp":["stdio"]}, "effectiveDefaultModel":"new-default",
    "models":["new-default","known","refused"], "efforts":["low","medium","high"],
    "modelCatalogue":{"complete":true,"models":[
        {"id":"new-default","status":"listed","efforts":["low","medium","high"]},
        {"id":"known","status":"listed","efforts":["medium","high"]},
        {"id":"refused","status":"refused","efforts":["medium"]}
    ]}});
    let statement = json!({"id":"known-rule","source":"owner","pattern":"known",
        "runtimes":["codex"],"reasoning_max":"substantial","open":false,
        "insufficient":false,"basis":"measured","evidence":[]});
    let cases = json!([
        {"select":true,"backend":backend,"need":{"level":"substantial","open":false,"soft":false,"sources":["stated"]},
         "requirements":{},"statements":[statement]},
        {"select":true,"backend":backend,"need":{"level":"substantial","open":false,"soft":false,"sources":["stated"]},
         "requirements":{"exploratory":{"value":true,"done_when":"a bounded check","source":"stated"}},"statements":[statement]},
        {"select":true,"backend":backend,"need":{"level":"deep","open":false,"soft":false,"sources":["stated"]},
         "requirements":{},"statements":[]},
        {"select":true,"backend":backend,"need":{"level":"deep","open":true,"soft":false,"sources":["review"]},
         "requirements":{},"statements":[]},
        {"select":true,"backend":backend,"need":{"level":"substantial","open":false,"soft":false,"sources":["stated"]},
         "requirements":{},"statements":[],"runtime_named":true,"model":"refused"}
    ]);
    let expected = python(&cases);
    let mut actual = Vec::new();
    for case in cases.as_array().unwrap() {
        let request = model::Request {
            need: need(&case["need"]),
            model: case.get("model").and_then(Value::as_str).map(str::to_owned),
            effort: case
                .get("effort")
                .and_then(Value::as_str)
                .map(str::to_owned),
            runtime_named: case
                .get("runtime_named")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            exploratory: case
                .get("requirements")
                .and_then(|value| value.get("exploratory"))
                .is_some_and(|value| {
                    value.get("value") == Some(&Value::Bool(true))
                        && value.get("done_when").and_then(Value::as_str).is_some()
                }),
        };
        match model::select(
            &case["backend"],
            case["statements"].as_array().unwrap(),
            &request,
        ) {
            Ok(got) => actual.push(json!({
                "model":got.model,"effort":got.effort,"effective_model":got.effective_model,
                "attempt":got.attempt,"exploratory":got.exploratory,
                "effort_floor_unverified":got.effort_floor_unverified,
                "verdict":got.verdict,"by":got.by,"statement":got.statement
            })),
            Err(_) => actual.push(json!({"error":"Unsupported"})),
        }
    }
    assert_eq!(Value::Array(actual), expected);
}
