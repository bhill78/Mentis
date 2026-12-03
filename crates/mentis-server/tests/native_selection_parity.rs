//! Native selection against the retained Python selector: the same runtime, model, effort, words
//! and recorded account (`Selection.inputs`), over generated catalogues, capacity reports, quota
//! holds, standing statements and requests, with the process memory carried across each
//! scenario's asks. The scenarios are generated from a fixed seed, so a failure reproduces.

use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

use mentis_server::mars::chooser::{self, Asked, Memory, Place};
use mentis_server::mars::model::Need;
use mentis_server::mars::quota::Hold;
use serde_json::{Map, Value, json};

const NOW: f64 = 1_796_000_000.25;
const SCENARIOS: u64 = 6000;
const RUNTIMES: [&str; 5] = ["claude", "codex", "antigravity", "gemini", "local"];
const MODELS: [&str; 10] = [
    "claude-haiku-4-5-20251001",
    "claude-sonnet-5",
    "claude-opus-5",
    "gpt-6-luna",
    "gpt-6.1-terra",
    "gpt-6.1-sol",
    "mystery-a",
    "mystery-b-high",
    "mystery-c-low",
    "owner-model",
];
const EFFORTS: [&str; 6] = ["low", "medium", "high", "xhigh", "max", "ultra"];
const CAPABILITIES: [&str; 5] = [
    "call_mentis_tools",
    "write_unattended",
    "drive_browser",
    "build_ui",
    "not_a_capability",
];

/// A small deterministic generator (splitmix64).
struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }

    fn chance(&mut self, percent: u64) -> bool {
        self.next() % 100 < percent
    }

    fn pick<'a, T>(&mut self, items: &'a [T]) -> &'a T {
        &items[self.below(items.len())]
    }

    fn some(&mut self, items: &[&str], percent: u64) -> Vec<String> {
        items
            .iter()
            .filter(|_| self.chance(percent))
            .map(|item| (*item).to_owned())
            .collect()
    }
}

fn backend(random: &mut Random, runtime: &str) -> Value {
    let mut out = Map::new();
    out.insert("id".into(), json!(runtime));
    out.insert("available".into(), json!(true));
    if random.chance(50) {
        out.insert("effectiveDefaultModel".into(), json!(random.pick(&MODELS)));
    }
    if random.chance(70) {
        out.insert("supports".into(), json!({"mcp": ["stdio"]}));
    } else if random.chance(50) {
        out.insert("supports".into(), json!({"mcp": ["sse"]}));
    }
    if random.chance(40) {
        out.insert(
            "capabilities".into(),
            json!(random.some(&CAPABILITIES[..4], 50)),
        );
    }
    if random.chance(20) {
        if random.chance(50) {
            out.insert("lacks".into(), json!({"drive_browser": "measured"}));
        } else {
            out.insert("lacks".into(), json!(["write_unattended"]));
        }
    }
    if random.chance(40) {
        out.insert("efforts".into(), json!(random.some(&EFFORTS, 50)));
    }
    let models: Vec<&str> = (0..random.below(4))
        .map(|_| *random.pick(&MODELS))
        .collect();
    if random.chance(65) {
        let rows: Vec<Value> = models
            .iter()
            .map(|model| {
                let mut row = Map::new();
                row.insert("id".into(), json!(model));
                if random.chance(60) {
                    row.insert("efforts".into(), json!(random.some(&EFFORTS, 55)));
                }
                if random.chance(60) {
                    let status = random.pick(&["listed", "listed", "listed", "refused"]);
                    row.insert("status".into(), json!(status));
                    if *status == "refused" && random.chance(50) {
                        row.insert("statusWhy".into(), json!("not on this plan"));
                    }
                }
                if random.chance(20) {
                    row.insert("aliases".into(), json!([format!("{model}-alias")]));
                }
                if random.chance(30) {
                    row.insert("quotaGroup".into(), json!(random.pick(&["pro", "flash"])));
                }
                if random.chance(10) {
                    row.insert("capabilities".into(), json!({"tools": "unsupported"}));
                }
                if random.chance(8) {
                    row.insert("effortInId".into(), json!(true));
                }
                Value::Object(row)
            })
            .collect();
        out.insert("modelCatalogue".into(), json!({"models": rows}));
        if random.chance(60) {
            out.insert("models".into(), json!(models));
        }
    } else {
        out.insert("models".into(), json!(models));
        if random.chance(60) {
            let mut rows = Vec::new();
            for model in &models {
                if random.chance(70) {
                    rows.push(json!({"id": model,
                        "tier": random.pick(&["economy", "coding", "frontier", "other"]),
                        "efforts": random.some(&EFFORTS, 55)}));
                }
            }
            out.insert("routingModels".into(), json!(rows));
        }
    }
    Value::Object(out)
}

fn reading(random: &mut Random) -> Option<Value> {
    if random.chance(20) {
        return None;
    }
    if random.chance(8) {
        return Some(json!({"pending": true, "ageSeconds": null}));
    }
    if random.chance(8) {
        return Some(json!({"windows": [], "notes": ["nothing to report"], "ageSeconds": 4}));
    }
    let grouped = random.chance(30);
    let windows: Vec<Value> = (0..1 + random.below(3))
        .map(|i| {
            let used = *random.pick(&[0.0, 0.1, 0.3, 0.495, 0.5, 0.55, 0.9, 1.0, 1.0]);
            let length = *random.pick(&[18_000_i64, 604_800]);
            // Mid-minute offsets inside the window, some already past.
            let ahead = if random.chance(8) {
                -3_630.0
            } else {
                (random.below((length / 600 - 2) as usize) as f64) * 600.0 + 630.0
            };
            let mut window = json!({"label": format!("w{i}"), "usedFraction": used});
            if random.chance(85) {
                window["windowSeconds"] = json!(length);
            }
            if random.chance(85) {
                window["resetsAt"] = if random.chance(50) {
                    json!((NOW + ahead) as i64)
                } else {
                    json!(NOW + ahead)
                };
            }
            if grouped && random.chance(75) {
                let name = if random.chance(80) {
                    "group"
                } else {
                    "modelGroup"
                };
                window[name] = json!(random.pick(&["pro", "flash"]));
            }
            window
        })
        .collect();
    let mut out = json!({"windows": windows, "observedAt": NOW - 20.0});
    if grouped && random.chance(60) {
        let mut groups = Map::new();
        for model in MODELS {
            if random.chance(25) {
                let group = *random.pick(&["pro", "flash", "absent"]);
                groups.insert(model.into(), json!(group));
            }
        }
        out["modelGroups"] = Value::Object(groups);
    }
    if random.chance(40) {
        out["ageSeconds"] = json!(random.below(100));
    }
    Some(out)
}

fn statements(random: &mut Random) -> Vec<Value> {
    // The owner-approved table, as `standing` gives it when nothing supersedes it.
    let mut out: Vec<Value> = [
        ("claude-haiku-4-5-20251001", "light", false),
        ("claude-sonnet-5", "substantial", false),
        ("claude-opus-5", "deep", true),
        ("gpt-6-luna", "light", false),
        ("gpt-6.1-terra", "substantial", false),
        ("gpt-6.1-sol", "deep", true),
    ]
    .into_iter()
    .filter(|_| random.chance(75))
    .map(|(model, level, open)| {
        json!({"id": format!("legacy-tier:{model}"), "pattern": model, "runtimes": null,
               "reasoning_max": level, "open": open, "insufficient": false,
               "basis": "Owner-approved tier table (#1401)", "evidence": [],
               "proposed_by": null, "supersedes": null, "source": "legacy-tier"})
    })
    .collect();
    for i in 0..random.below(4) {
        let pattern = *random.pick(&["mystery-*", "owner-model", "claude-sonnet-5", "mystery-a"]);
        let runtimes = if random.chance(50) {
            Value::Null
        } else {
            json!([random.pick(&RUNTIMES)])
        };
        out.push(
            json!({"id": format!("ent-{i}"), "source": "owner", "pattern": pattern,
            "runtimes": runtimes,
            "reasoning_max": random.pick(&["light", "substantial", "deep"]),
            "open": random.chance(40), "insufficient": random.chance(25),
            "basis": "measured", "evidence": []}),
        );
    }
    out
}

fn holds(random: &mut Random, runtimes: &[String]) -> Vec<Value> {
    let mut out: Vec<Value> = Vec::new();
    for runtime in runtimes {
        if !random.chance(15) {
            continue;
        }
        let model = random.chance(50).then(|| *random.pick(&MODELS));
        let since = NOW - 600.0;
        let until = if random.chance(50) {
            since + 3_600.0
        } else {
            NOW + 7_230.0
        };
        out.push(
            json!({"runtime": runtime, "model": model, "until": until, "since": since,
            "basis": format!("opr-{runtime}"),
            "why": format!("{runtime} hit its quota at 10:00; held from automatic selection \
                            until 11:00 (60-minute cooldown, no reset reported)")}),
        );
    }
    out
}

fn ask(random: &mut Random, runtimes: &[String]) -> Value {
    let mut out = Map::new();
    if random.chance(25) {
        out.insert("runtime".into(), json!(random.pick(runtimes)));
    }
    if random.chance(18) {
        let model = *random.pick(&MODELS);
        let model = if random.chance(10) {
            format!("{model}-alias")
        } else {
            model.to_owned()
        };
        out.insert("model".into(), json!(model));
    }
    if random.chance(15) {
        out.insert("effort".into(), json!(random.pick(&EFFORTS)));
    }
    if random.chance(25) {
        let mut requires = random.some(&CAPABILITIES[..4], 30);
        if random.chance(4) {
            requires.push(CAPABILITIES[4].into());
        }
        out.insert("requires".into(), json!(requires));
    }
    if random.chance(20) {
        out.insert("avoid".into(), json!(random.pick(runtimes)));
    }
    if random.chance(20) {
        out.insert("prefer".into(), json!(random.pick(runtimes)));
    }
    if random.chance(10) {
        out.insert("considered".into(), json!(["said before selection"]));
    }
    if random.chance(92) {
        let level = *random.pick(&["light", "substantial", "deep"]);
        let open = random.chance(30);
        let sources = match random.below(8) {
            0 => json!(["review"]),
            1 => json!(["review", "authority_sensitive"]),
            2 => json!(["default"]),
            3 => json!(["workflow_default"]),
            _ => json!(["reasoning:stated"]),
        };
        let soft = random.chance(15);
        out.insert(
            "need".into(),
            json!({"level": level, "open": open, "soft": soft, "sources": sources}),
        );
        let tier = if open || level == "deep" {
            "frontier"
        } else if level == "light" {
            "economy"
        } else {
            "coding"
        };
        if random.chance(85) {
            out.insert("tier".into(), json!(tier));
            let tiered = if random.chance(15) {
                "default"
            } else {
                "stated"
            };
            out.insert("tier_sources".into(), json!([tiered]));
        }
        if random.chance(25) {
            out.insert(
                "requirements".into(),
                json!({"exploratory": {"value": random.chance(80),
                    "done_when": random.chance(80).then_some("a bounded check")}}),
            );
        }
    }
    Value::Object(out)
}

fn scenario(seed: u64) -> Value {
    let mut random = Random(seed);
    let mut runtimes: Vec<String> = random.some(&RUNTIMES, 50);
    if runtimes.is_empty() {
        runtimes.push((*random.pick(&RUNTIMES)).to_owned());
    }
    let backends: Vec<Value> = runtimes
        .iter()
        .map(|runtime| backend(&mut random, runtime))
        .collect();
    let mut capacity = Map::new();
    for runtime in &runtimes {
        if let Some(mut report) = reading(&mut random) {
            report["backend"] = json!(runtime);
            capacity.insert(runtime.clone(), report);
        }
    }
    let statements = statements(&mut random);
    let holds = holds(&mut random, &runtimes);
    // Several asks against one memory: the least-recent order and the starvation guard.
    let count = if random.chance(20) { 7 } else { 1 };
    let first = ask(&mut random, &runtimes);
    let mut asks = vec![first.clone()];
    for _ in 1..count {
        asks.push(if random.chance(70) {
            first.clone()
        } else {
            ask(&mut random, &runtimes)
        });
    }
    if random.chance(20) {
        let mut judged = ask(&mut random, &runtimes);
        judged["judge"] = json!(random.pick(&runtimes));
        asks.push(judged);
    }
    json!({"backends": backends, "capacity": capacity, "statements": statements,
           "holds": holds, "asks": asks})
}

fn python(input: &Value) -> Vec<Vec<Value>> {
    let exe = std::env::var_os("MENTIS_PARITY_PYTHON")
        .expect("MENTIS_PARITY_PYTHON names the Python selector oracle");
    let side = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/support/selection_side.py");
    let mut child = Command::new(exe)
        .arg("-I")
        .arg(side)
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("the selection oracle starts");
    let bytes = input.to_string().into_bytes();
    let mut stdin = child.stdin.take().unwrap();
    let writing = std::thread::spawn(move || stdin.write_all(&bytes).unwrap());
    let done = child.wait_with_output().unwrap();
    writing.join().unwrap();
    assert!(
        done.status.success(),
        "selection oracle failed: {}",
        String::from_utf8_lossy(&done.stderr)
    );
    serde_json::from_slice(&done.stdout).unwrap()
}

fn text(ask: &Value, name: &str) -> Option<String> {
    ask.get(name).and_then(Value::as_str).map(str::to_owned)
}

fn texts(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect()
}

fn native(scenario: &Value) -> Vec<Value> {
    let places: Vec<Place> = scenario["backends"]
        .as_array()
        .unwrap()
        .iter()
        .map(|backend| {
            let runtime = backend["id"].as_str().unwrap();
            Place {
                key: chooser::key_of("local", runtime),
                node: "local".into(),
                runtime: runtime.into(),
                backend: backend.clone(),
                report: scenario["capacity"].get(runtime).cloned(),
                no_report: None,
            }
        })
        .collect();
    let holds: Vec<Hold> = scenario["holds"]
        .as_array()
        .unwrap()
        .iter()
        .map(|hold| Hold {
            runtime: text(hold, "runtime").unwrap(),
            model: text(hold, "model"),
            until: hold["until"].as_f64().unwrap(),
            since: hold["since"].as_f64().unwrap(),
            basis: text(hold, "basis").unwrap(),
            why: text(hold, "why").unwrap(),
        })
        .collect();
    let statements = scenario["statements"].as_array().unwrap();
    let mut memory = Memory::default();
    scenario["asks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|ask| {
            let need = ask.get("need").map(|need| Need {
                level: text(need, "level").unwrap(),
                open: need["open"].as_bool().unwrap(),
                soft: need["soft"].as_bool().unwrap(),
                sources: texts(need.get("sources")),
            });
            let (runtime, model, effort) = (
                text(ask, "runtime"),
                text(ask, "model"),
                text(ask, "effort"),
            );
            let (requires, considered) = (texts(ask.get("requires")), texts(ask.get("considered")));
            let (avoid, prefer, tier) =
                (text(ask, "avoid"), text(ask, "prefer"), text(ask, "tier"));
            let tier_sources = texts(ask.get("tier_sources"));
            let asked = Asked {
                difficulty: chooser::ORDINARY,
                runtime: runtime.as_deref(),
                model: model.as_deref(),
                effort: effort.as_deref(),
                requires: &requires,
                avoid: avoid.as_deref(),
                considered: &considered,
                prefer: prefer.as_deref(),
                holds: &holds,
                need: need.as_ref(),
                tier: tier.as_deref(),
                tier_sources: &tier_sources,
                requirements: ask.get("requirements"),
                exploratory: false,
                standing: statements,
                evidence: None,
            };
            if let Some(judged) = text(ask, "judge") {
                return match chooser::usable(&places, &judged, &asked, NOW) {
                    Ok(why) => json!({"usable": why}),
                    Err(error) => json!({"error": error}),
                };
            }
            match chooser::choose(&places, Vec::new(), &asked, &mut memory, NOW) {
                Err(error) => json!({"error": error}),
                Ok(chosen) => {
                    let inputs: Value = serde_json::from_str(&chosen.inputs.dumps()).unwrap();
                    json!({"runtime": places[chosen.place].runtime, "model": chosen.model,
                           "effort": chosen.effort, "because": chosen.because,
                           "excluded": inputs["excluded"], "inputs": inputs})
                }
            }
        })
        .collect()
}

/// Where two values first differ.
fn first_difference(path: &str, native: &Value, python: &Value) -> Option<String> {
    match (native, python) {
        (Value::Object(a), Value::Object(b)) => {
            for key in a.keys().chain(b.keys()) {
                match (a.get(key), b.get(key)) {
                    (Some(x), Some(y)) => {
                        if let Some(found) = first_difference(&format!("{path}.{key}"), x, y) {
                            return Some(found);
                        }
                    }
                    (x, y) => {
                        return Some(format!("{path}.{key}: native {x:?} python {y:?}"));
                    }
                }
            }
            None
        }
        (Value::Array(a), Value::Array(b)) if a.len() == b.len() => a
            .iter()
            .zip(b)
            .enumerate()
            .find_map(|(i, (x, y))| first_difference(&format!("{path}[{i}]"), x, y)),
        _ if native == python => None,
        _ => Some(format!("{path}: native {native} python {python}")),
    }
}

#[test]
fn native_selection_matches_the_python_selector() {
    let scenarios: Vec<Value> = (0..SCENARIOS).map(scenario).collect();
    let expected = python(&json!({"now": NOW, "scenarios": scenarios}));
    let mut differing = 0;
    let mut shown: Vec<String> = Vec::new();
    // What the scenarios reached, so a generator that stops covering a path fails here.
    let mut reached = std::collections::BTreeSet::new();
    for (seed, (scenario, expected)) in scenarios.iter().zip(&expected).enumerate() {
        let got = native(scenario);
        for (index, (got, expected)) in got.iter().zip(expected).enumerate() {
            let words = expected.to_string();
            for (name, mark) in PATHS {
                if words.contains(mark) {
                    reached.insert(*name);
                }
            }
            if let Some(difference) = first_difference("", got, expected) {
                differing += 1;
                // `MENTIS_SELECTION_SEED=<n>` prints that scenario and both answers whole.
                if std::env::var("MENTIS_SELECTION_SEED").ok() == Some(seed.to_string()) {
                    panic!("{scenario}\nnative {got}\npython {expected}");
                }
                if shown.len() < 12 {
                    shown.push(format!(
                        "seed {seed} ask {index}: {difference}\n  ask {}",
                        scenario["asks"][index]
                    ));
                }
                break;
            }
        }
    }
    assert_eq!(
        differing,
        0,
        "{differing} scenarios differ:\n{}",
        shown.join("\n")
    );
    let missed: Vec<&str> = PATHS
        .iter()
        .map(|(name, _)| *name)
        .filter(|name| !reached.contains(name))
        .collect();
    assert!(missed.is_empty(), "no scenario reached: {missed:?}");
}

/// A path of the selector, and the words only it says.
const PATHS: &[(&str, &str)] = &[
    ("all exhausted", "every eligible runtime is exhausted"),
    ("cooldown only", "rests only on the"),
    ("capability gate", "cannot be given this work:"),
    (
        "nothing capable",
        "no available runtime can be given this work",
    ),
    ("confirmed preferred", ": confirmed on "),
    ("unconfirmed", "is NOT established"),
    ("named runtime", "was requested explicitly"),
    ("named exhausted", "run as named, not substituted"),
    (
        "named unverified",
        "was named and offers no established model",
    ),
    (
        "named demanding refused",
        "none can be tried for this demanding",
    ),
    ("effort conflict", "is a hard error on"),
    ("model nowhere", "no eligible runtime's catalogue offers"),
    ("named only", "runs only when named"),
    ("tier within binding", "filled inside"),
    ("fixed binding", "has no adequate model and effort for tier"),
    ("short effort", "is below tier"),
    ("forced refused", "work is not run automatically"),
    ("soft fallback", "fallback for soft work"),
    ("light fallback", "fallback for light work"),
    ("unverified attempt", "an UNVERIFIED ATTEMPT is made on"),
    (
        "nothing stands",
        "nothing stands for any model an eligible runtime offers",
    ),
    ("bare runtimes", "list no model to choose"),
    ("least sufficient", "least sufficient of"),
    ("stronger", "expiring capacity favours"),
    ("guard", "anti-starvation guard"),
    ("pace", "would otherwise expire"),
    ("tied", "least recently selected here"),
    ("continuing", "continuing on "),
    ("not continued", "not continued"),
    ("review avoided", "it is avoided so the review runs"),
    (
        "review unavoidable",
        "independence by runtime was not achievable",
    ),
    ("exploratory", "preferred for exploratory work"),
    ("exploratory refused", "not run on an unproven model"),
    ("recommendation", "recommendation, not acted on"),
    ("no default", "names no default model"),
    ("effort unverified", "effort_floor_unverified"),
    ("effort support", "passed exactly as named"),
    ("refused model", "MARS saw "),
    ("tools", "cannot use tools"),
    ("not in catalogue", "catalogue; run exactly as named"),
    ("group exhausted", "exhausted, others not"),
    ("no quota group", "no verified quota group"),
    ("held", "held until"),
    (
        "judge declines tier",
        "has no available model and effort adequate for tier",
    ),
    ("judge unconfirmed", "are confirmed for it"),
];
