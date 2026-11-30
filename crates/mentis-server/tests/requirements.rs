//! The work-requirements contract (`mentis_server::requirements`) against Python's
//! (`mentis.core.requirements`): twelve thousand generated calls of `check` + `derive` and of
//! `need`, each answered the same -- the requirements, the warnings in order and in Python's
//! words, the refusal's words, the need and the legacy tier words it is recorded with.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use mentis_record::pyjson::{self, Py};
use mentis_server::requirements::{self, Asked, Continuation, Inherited, Lineage, Stop};
use serde_json::{Value, json};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

const ORACLE: &str = r#"
import json, sys
from mentis.core import requirements as R

def one(case):
    out = {}
    try:
        req, warnings = R.derive(
            solution=case["solution"], reasoning=case["reasoning"],
            difficulty=case["difficulty"], relation=case["relation"],
            relation_ref=case["relation_ref"], exploratory=case["exploratory"],
            done_when=case["done_when"], requires=case["requires"], scope=case["scope"],
            continuation=case["continuation"], inherited=case["inherited"],
            approval=case["approval"], detected=case["detected"])
    except R.Invalid as exc:
        return {"invalid": str(exc)}
    out["req"], out["warnings"] = req, warnings
    out["demand"] = R.demand(req)
    floors = [("workflow_default", case["workflow"]), ("advisory", case["advisory"])]
    need = R.need(req, forced=case["forced"], floors=floors)
    out["need"] = need
    out["tier"] = R.tier_of(need)
    out["tier_sources"] = R.tier_sources(need)
    out["effort"] = R.effort_floor(need["level"])
    return out

cases = json.loads(sys.stdin.buffer.read().decode("utf-8"))
out = {"derived": [one(c) for c in cases["derive"]],
       "needs": [R.need(n["req"], forced=n["forced"],
                        floors=[("workflow_default", n["workflow"]), ("advisory", n["advisory"])])
                 for n in cases["need"]],
       "strongest": [R.strongest(ds) for ds in cases["strongest"]]}
sys.stdout.write(json.dumps(out))
"#;

fn python_says(cases: &Value) -> Value {
    let exe =
        std::env::var_os("MENTIS_PARITY_PYTHON").expect("MENTIS_PARITY_PYTHON names the oracle");
    let mut child = Command::new(exe)
        .current_dir(repo_root())
        .env("PYTHONPATH", repo_root())
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .env("PYTHONIOENCODING", "utf-8")
        .arg("-c")
        .arg(ORACLE)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let body = cases.to_string().into_bytes();
    let mut stdin = child.stdin.take().unwrap();
    let writer = std::thread::spawn(move || stdin.write_all(&body));
    let done = child.wait_with_output().unwrap();
    writer.join().unwrap().unwrap();
    assert!(
        done.status.success(),
        "Python: {}",
        String::from_utf8_lossy(&done.stderr)
    );
    serde_json::from_slice(&done.stdout).unwrap()
}

/// A small fixed generator: the same cases every run.
struct Picks(u64);

impl Picks {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        self.0 >> 33
    }

    fn of(&mut self, options: &Value) -> Value {
        let options = options.as_array().unwrap();
        options[(self.next() % options.len() as u64) as usize].clone()
    }
}

fn cases() -> Value {
    let mut picks = Picks(0x6d33_7265_7374);
    let solution = json!([null, null, "specified", "open", " open ", "bogus", ""]);
    let reasoning = json!([null, null, "light", "substantial", "deep", "huge"]);
    let difficulty = json!([
        null, null, "mechanical", "bounded", "routine", "complex", "architecture", "debugging",
        "ordinary"
    ]);
    let relation = json!([
        null, null, null, "new", "continues", "revises", "implements", "verifies", "sideways"
    ]);
    let relation_ref = json!([
        null, null, "opr-a", ["opr-a", "opr-a", " ", null, "opr-b"], "  ", 7, [], [3, true]
    ]);
    let exploratory = json!([null, null, null, true, false, "yes", 1]);
    let done_when = json!([null, null, "when the probe answers", "  "]);
    let scope = json!([null, null, "narrow", "broad", "wide"]);
    let requires = json!([[], ["call_mentis_tools"], ["a", "a", "b"]]);
    let continuation = json!([
        null, null,
        {"value": "continues", "ref": ["opr-c"],
         "found": ["opr-c: the request this reply continues"]},
        {"value": "revises", "ref": ["opr-c", "opr-d"], "found": []},
        {"value": "other", "ref": ["opr-c"]}
    ]);
    let inherited = json!([
        null,
        {"solution": "open", "reasoning": "deep", "from": ["opr-c"]},
        {"solution": null, "reasoning": "light", "from": []},
        {"solution": "specified", "reasoning": null, "from": ["opr-c", "opr-d"]},
        {"solution": "open", "reasoning": "substantial", "from": ["opr-c"]}
    ]);
    let approval = json!([
        null, null,
        {"ref": "ent-ok", "by": "ent-owner", "why": "the owner answered it"}
    ]);
    let detected = json!([
        null, null,
        {"value": "continues", "ref": ["opr-e"], "found": ["opr-e: an earlier delegation"]},
        {"value": null, "ref": ["opr-e", "opr-f"], "found": []},
        {"ref": []}
    ]);
    let forced = json!([[], [], [], ["review"], ["authority_sensitive"], ["review", "authority_sensitive"], [""]]);
    let tier = json!([null, null, "economy", "coding", "frontier", "platinum"]);
    let mut derive = Vec::new();
    for _ in 0..12_000 {
        derive.push(json!({
            "solution": picks.of(&solution), "reasoning": picks.of(&reasoning),
            "difficulty": picks.of(&difficulty), "relation": picks.of(&relation),
            "relation_ref": picks.of(&relation_ref), "exploratory": picks.of(&exploratory),
            "done_when": picks.of(&done_when), "scope": picks.of(&scope),
            "requires": picks.of(&requires), "continuation": picks.of(&continuation),
            "inherited": picks.of(&inherited), "approval": picks.of(&approval),
            "detected": picks.of(&detected), "forced": picks.of(&forced),
            "workflow": picks.of(&tier), "advisory": picks.of(&tier),
        }));
    }
    // Requirements as older or odd records hold them: missing fields, missing sources.
    let reqs = json!([
        null, {},
        {"reasoning": {"value": "deep"}},
        {"reasoning": {"value": "light", "source": "compat"}, "solution": {"value": "specified"}},
        {"reasoning": {"value": "light", "source": "compat"},
         "solution": {"value": "open", "source": "stated"}},
        {"reasoning": {"value": "unstated", "source": "default"},
         "solution": {"value": "open", "source": "inherited"}},
        {"reasoning": {"value": "substantial", "source": "odd"}, "solution": null},
        {"reasoning": {"value": 3}, "solution": {"value": "open"}}
    ]);
    let mut need = Vec::new();
    for req in reqs.as_array().unwrap() {
        for _ in 0..40 {
            need.push(json!({"req": req, "forced": picks.of(&forced),
                             "workflow": picks.of(&tier), "advisory": picks.of(&tier)}));
        }
    }
    let demands = json!([
        {"solution": null, "reasoning": null}, {"solution": "open", "reasoning": "light"},
        {"solution": "specified", "reasoning": "deep"},
        {"solution": "specified", "reasoning": "substantial"}
    ]);
    let mut strongest = vec![json!([])];
    for _ in 0..60 {
        let n = 1 + picks.next() % 4;
        strongest.push(Value::from((0..n).map(|_| picks.of(&demands)).collect::<Vec<_>>()));
    }
    json!({"derive": derive, "need": need, "strongest": strongest})
}

fn py(v: &Value) -> Py {
    pyjson::loads(&v.to_string()).unwrap()
}

fn given(v: &Value) -> Option<Py> {
    (!v.is_null()).then(|| py(v))
}

fn texts(v: &Value) -> Vec<String> {
    v.as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(|i| i.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

fn continuation(v: &Value) -> Option<Continuation> {
    (!v.is_null()).then(|| Continuation {
        value: v["value"].as_str().map(str::to_owned),
        refs: texts(&v["ref"]),
        found: texts(&v["found"]),
    })
}

fn need_json(need: &requirements::Need) -> Value {
    json!({"level": need.level, "open": need.open, "soft": need.soft, "sources": need.sources})
}

fn floors(case: &Value) -> [(&'static str, Option<String>); 2] {
    [
        ("workflow_default", case["workflow"].as_str().map(str::to_owned)),
        ("advisory", case["advisory"].as_str().map(str::to_owned)),
    ]
}

fn rust_need(req: Option<&Py>, case: &Value) -> requirements::Need {
    let forced = texts(&case["forced"]);
    let forced: Vec<&str> = forced.iter().map(String::as_str).collect();
    let floors = floors(case);
    let floors: Vec<(&str, Option<&str>)> =
        floors.iter().map(|(s, t)| (*s, t.as_deref())).collect();
    requirements::need(req, &forced, &floors)
}

fn rust_derived(case: &Value) -> Value {
    let fields: Vec<Option<Py>> = [
        "solution",
        "reasoning",
        "relation",
        "relation_ref",
        "exploratory",
        "done_when",
        "scope",
    ]
    .iter()
    .map(|name| given(&case[*name]))
    .collect();
    let asked = Asked {
        solution: fields[0].as_ref(),
        reasoning: fields[1].as_ref(),
        relation: fields[2].as_ref(),
        relation_ref: fields[3].as_ref(),
        exploratory: fields[4].as_ref(),
        done_when: fields[5].as_ref(),
        scope: fields[6].as_ref(),
    };
    let said = match requirements::check(&asked) {
        Ok(said) => said,
        Err(Stop::Invalid(why)) => return json!({"invalid": why}),
        Err(Stop::Unread(why)) => return json!({"unread": why}),
    };
    let lineage = Lineage {
        difficulty: case["difficulty"].as_str().map(str::to_owned),
        requires: texts(&case["requires"]),
        continuation: continuation(&case["continuation"]),
        inherited: (!case["inherited"].is_null()).then(|| Inherited {
            solution: case["inherited"]["solution"].as_str().map(str::to_owned),
            reasoning: case["inherited"]["reasoning"].as_str().map(str::to_owned),
            from: texts(&case["inherited"]["from"]),
        }),
        approval: given(&case["approval"]),
        detected: continuation(&case["detected"]),
    };
    let (req, warnings) = match requirements::derive(&said, &lineage) {
        Ok(got) => got,
        Err(stop) => return json!({"stopped": format!("{stop:?}")}),
    };
    let need = rust_need(Some(&req), case);
    let demand = requirements::demand(Some(&req));
    json!({
        "req": serde_json::from_str::<Value>(&req.dumps()).unwrap(),
        "warnings": warnings,
        "demand": {"solution": demand.0, "reasoning": demand.1},
        "need": need_json(&need),
        "tier": requirements::tier_of(&need),
        "tier_sources": requirements::tier_sources(&need),
        "effort": requirements::effort_floor(&need.level),
    })
}

#[test]
fn requirements_are_derived_as_python_derives_them() {
    let cases = cases();
    let python = python_says(&cases);
    let (mut refused, mut warned, mut derived) = (0, 0, 0);
    for (n, case) in cases["derive"].as_array().unwrap().iter().enumerate() {
        let (p, r) = (&python["derived"][n], rust_derived(case));
        assert_eq!(p, &r, "case {n}: {case}");
        if p.get("invalid").is_some() {
            refused += 1;
        } else {
            derived += 1;
            warned += usize::from(!p["warnings"].as_array().unwrap().is_empty());
            // The record holds the requirements in the order Python made them.
            assert_eq!(
                serde_json::to_string(&p["req"]).unwrap().len(),
                serde_json::to_string(&r["req"]).unwrap().len()
            );
        }
    }
    println!("{derived} derived ({warned} with warnings), {refused} refused in Python's words");
    assert!(derived > 1_500 && refused > 1_500 && warned > 400);
    for (n, case) in cases["need"].as_array().unwrap().iter().enumerate() {
        let req = given(&case["req"]);
        assert_eq!(
            python["needs"][n],
            need_json(&rust_need(req.as_ref(), case)),
            "need {n}: {case}"
        );
    }
    for (n, demands) in cases["strongest"].as_array().unwrap().iter().enumerate() {
        let given: Vec<(Option<String>, Option<String>)> = demands
            .as_array()
            .unwrap()
            .iter()
            .map(|d| {
                (
                    d["solution"].as_str().map(str::to_owned),
                    d["reasoning"].as_str().map(str::to_owned),
                )
            })
            .collect();
        let got = requirements::strongest(&given);
        assert_eq!(
            python["strongest"][n],
            json!({"solution": got.0, "reasoning": got.1}),
            "strongest {n}: {demands}"
        );
    }
}
