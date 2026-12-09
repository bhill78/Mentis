//! Explicitly non-standing owner entry creation against Python's route, response and all rows.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use mentis_record::pyjson;
use mentis_record::write::{Writer, WriterConfig};
use mentis_server::entry_governance_writes;
use mentis_server::entry_writes::{self, Decision};
use serde_json::{Value, json};

const T0: f64 = 1_900_000_300.5;

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

fn python() -> Command {
    let mut command = Command::new(
        std::env::var_os("MENTIS_PARITY_PYTHON").expect("MENTIS_PARITY_PYTHON names the oracle"),
    );
    command
        .current_dir(repo_root())
        .env("PYTHONPATH", repo_root())
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .env("PYTHONIOENCODING", "utf-8");
    command
}

fn ran(mut command: Command) -> String {
    let done = command.output().unwrap();
    assert!(
        done.status.success(),
        "Python: {}",
        String::from_utf8_lossy(&done.stderr)
    );
    String::from_utf8(done.stdout).unwrap()
}

fn side(args: &[&str]) -> String {
    let mut command = python();
    command
        .arg(repo_root().join("crates/mentis-server/tests/support/entry_writes_side.py"))
        .args(args);
    ran(command)
}

fn copy(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}

fn rows(root: &Path) -> BTreeMap<String, Vec<String>> {
    let mut command = python();
    command.arg("-c").arg(
        "import sqlite3,sys,json\nc=sqlite3.connect(sys.argv[1])\nout={}\n\
         def enc(x): return {'$bytes':x.hex()} if isinstance(x,bytes) else str(x)\n\
         for (t,) in c.execute(\"SELECT name FROM sqlite_master WHERE type='table'\"):\n\
         \x20 out[t]=sorted(json.dumps(list(r),default=enc) for r in c.execute(f'SELECT * FROM \"{t}\"'))\n\
         print(json.dumps(out))")
        .arg(root.join("corpus.db"));
    serde_json::from_str(&ran(command)).unwrap()
}

fn steps(ids: &Value) -> Vec<Value> {
    let owner = ids["owner"].as_str().unwrap();
    let note = ids["note"].as_str().unwrap();
    let home = ids["home"].as_str().unwrap();
    let turn = ids["turn"].as_str().unwrap();
    let established_rule = ids["rule"].as_str().unwrap();
    let bodies = vec![
        json!({"kind":"rule","body":{"text":"Measure first."},"attributed_to":owner,
               "establish":false,"falsifier":"","links":[]}),
        json!({"kind":"lesson","body":{"text":"Measurement matters."},"attributed_to":owner,
               "establish":false,"basis":[note],"links":[]}),
        json!({"kind":"rule","body":{"text":"Keep context."},"attributed_to":owner,
               "establish":false,"links":[{"relation":"in-context","to":home}]}),
        json!({"kind":"lesson","body":{"text":"No evidence."},"attributed_to":owner,
               "establish":false,"links":[]}),
        json!({"kind":"rule","body":{"unknown":"x"},"attributed_to":owner,
               "establish":false,"links":[]}),
        json!({"kind":"rule","body":{"text":"Nobody."},"establish":false,"links":[]}),
        json!({"kind":"response-set","body":{},"attributed_to":owner,
               "establish":false,"links":[]}),
    ];
    let mut steps = bodies
        .into_iter()
        .enumerate()
        .map(|(n, body)| {
            json!({
                "path":"/api/entries", "body":body, "at":T0+n as f64,
                "ids":(0..8).map(|i| format!("ent-7e9{n:04}{i:05}")).collect::<Vec<_>>()
            })
        })
        .collect::<Vec<_>>();
    steps.extend([
        json!({
            "path":"/api/entries",
            "body":{"kind":"rule","body":{"text":"Stand immediately."},
                    "attributed_to":owner,"establish":true,"links":[]},
            "at":T0+10.0,
            "ids":["ent-7e9stood00001","ent-7e9stood00002"]
        }),
        json!({
            "path":"/api/entries",
            "body":{"kind":"note","body":{"text":"Current evidence."},
                    "attributed_to":owner,"links":[]},
            "at":T0+11.0,
            "ids":["ent-7e9note000001","ent-7e9note000002"]
        }),
        json!({
            "path":"/api/entries",
            "body":{"kind":"rule","body":{"text":"Proposed by omission."},
                    "attributed_to":owner,"links":[]},
            "at":T0+12.0,
            "ids":["ent-7e9proposal001"]
        }),
        json!({
            "path":"/api/entries",
            "body":{"kind":"hypothesis","body":{"text":"Unfalsifiable."},
                    "attributed_to":owner,"establish":true,"links":[]},
            "at":T0+13.0,
            "ids":[]
        }),
        json!({
            "path":"/api/entries",
            "body":{"kind":"rule","body":{"text":"Not written."},
                    "attributed_to":owner,"establish":"false","links":[]},
            "at":T0+14.0,
            "ids":[]
        }),
        json!({
            "path":"/api/entries",
            "body":{"kind":"hypothesis","body":{"text":"The cache is cold."},
                    "attributed_to":owner,"establish":true,
                    "falsifier":"a warm-cache run is equally slow",
                    "basis":[note],"links":[]},
            "at":T0+15.0,
            "ids":["ent-7e9hypoth0001","ent-7e9hypoth0002",
                   "ent-7e9hypoth0003","opr-7e9hypoth0004"]
        }),
        json!({
            "path":"/api/entries",
            "body":{"kind":"note","body":{"text":"A reported observation."},
                    "attributed_to":owner,
                    "report":{"name":"measurement","detail":{"run":14,"ok":true}},
                    "links":[]},
            "at":T0+16.0,
            "ids":["ent-7e9report0001","ent-7e9report0002","opr-7e9report0003"]
        }),
    ]);
    let first = "ent-7e9000000000";
    steps.extend([
        json!({
            "path":format!("/api/entries/{established_rule}/edit"),
            "body":{"attributed_to":owner,"body":{"text":"Measure everywhere, twice."},
                    "because":"the repeated check matters"},
            "at":T0+17.0,
            "ids":["ent-7e9matedit001","ent-7e9matedit002","opr-7e9matedit003"]
        }),
        json!({
            "path":"/api/entries/ent-7e9matedit001/revise",
            "body":{"attributed_to":owner,"body":{"text":"Measure everywhere, three times."},
                    "because":"the owner chose the stronger revision"},
            "at":T0+17.1,
            "ids":["ent-7e9revise0001","ent-7e9revise0002",
                   "ent-7e9revise0003","opr-7e9revise0004"]
        }),
        json!({
            "path":format!("/api/entries/{established_rule}/propose-supersession"),
            "body":{"attributed_to":owner,"body":{"text":"Measure before changing."},
                    "because":"a narrower replacement"},
            "at":T0+17.2,
            "ids":["ent-7e9propose001","ent-7e9propose002","opr-7e9propose003"]
        }),
        json!({
            "path":"/api/entries/ent-7e9proposal001/edit",
            "body":{"attributed_to":owner,"body":{"text":"A clearer proposal."},
                    "because":"clarified before approval"},
            "at":T0+17.3,
            "ids":["ent-7e9candedit01","ent-7e9candedit02","opr-7e9candedit03"]
        }),
        json!({
            "path":format!("/api/entries/{first}/derive-from"),
            "body":{"attributed_to":owner,"from":[note,home,note],"because":"  both observations support it  "},
            "at":T0+18.0,
            "ids":["ent-7e9derive00001","ent-7e9derive00002","opr-7e9derive00003"]
        }),
        json!({
            "path":format!("/api/entries/{note}/derive-from"),
            "body":{"attributed_to":owner,"from":first,"because":"would cycle"},
            "at":T0+18.5,
            "ids":[]
        }),
        json!({
            "path":format!("/api/entries/{first}/draw-on"),
            "body":{"attributed_to":owner,"draws_on":note,"role":"check",
                    "label":"  measured note  ","because":"  it checks the rule  "},
            "at":T0+18.75,
            "ids":["ent-7e9drawon00001","opr-7e9drawon00002"]
        }),
        json!({
            "path":format!("/api/entries/{first}/support"),
            "body":{"attributed_to":owner,"supports":note,
                    "because":"  it independently supports the note  "},
            "at":T0+18.9,
            "ids":["ent-7e9support0001","opr-7e9support0002"]
        }),
        json!({
            "path":format!("/api/entries/{first}/place"),
            "body":{"attributed_to":owner,"where":home,"delivery":"conditional",
                    "when":"  when measuring  ","because":"  applies to this work  "},
            "at":T0+18.92,
            "ids":["ent-7e9place00001","opr-7e9place00002"]
        }),
        json!({
            "path":format!("/api/entries/{first}/unplace"),
            "body":{"attributed_to":owner,"where":home,"because":"  no longer applies here  "},
            "at":T0+18.94,
            "ids":["ent-7e9unplace001","ent-7e9unplace002","opr-7e9unplace003"]
        }),
        json!({
            "path":format!("/api/entries/{established_rule}/place"),
            "body":{"attributed_to":owner,"whole_brain":true,"delivery":"reference",
                    "because":"applies everywhere"},
            "at":T0+18.95,
            "ids":["ent-7e9brain00001","ent-7e9brain00002",
                   "ent-7e9brain00003","opr-7e9brain00004"]
        }),
        json!({
            "path":format!("/api/entries/{established_rule}/place"),
            "body":{"attributed_to":owner,"whole_brain":true,"delivery":"reference",
                    "because":"same placement"},
            "at":T0+18.96,
            "ids":[]
        }),
        json!({
            "path":format!("/api/entries/{established_rule}/place"),
            "body":{"attributed_to":owner,"whole_brain":true,"delivery":"conditional",
                    "when":"when measurement applies","because":"narrow delivery"},
            "at":T0+18.97,
            "ids":["ent-7e9brain00005","opr-7e9brain00006"]
        }),
        // A new placement's condition is at most 240 characters (delivery-fix F3), as Python's.
        json!({
            "path":format!("/api/entries/{established_rule}/place"),
            "body":{"attributed_to":owner,"whole_brain":true,"delivery":"conditional",
                    "when":"w".repeat(241),"because":"too long a condition"},
            "at":T0+18.971,
            "ids":[]
        }),
        json!({
            "path":format!("/api/entries/{established_rule}/unplace"),
            "body":{"attributed_to":owner,"whole_brain":true,"because":"end every placement"},
            "at":T0+18.98,
            "ids":["ent-7e9brain00007","ent-7e9brain00008",
                   "ent-7e9brain00009","ent-7e9brain00010","opr-7e9brain00011"]
        }),
        json!({
            "path":format!("/api/entries/{turn}/edit"),
            "body":{"attributed_to":owner,"text":"Revised words.","because":"clarified"},
            "at":T0+19.0,
            "ids":["ent-7e9edit000001","ent-7e9edit000002","opr-7e9edit000003"]
        }),
        json!({
            "path":format!("/api/entries/{first}/dispute"),
            "body":{"attributed_to":owner,"because":"  the measurements disagree  ",
                    "evidence":[note,note]},
            "at":T0+19.25,
            "ids":["ent-7e9dispute001","ent-7e9dispute002",
                   "ent-7e9dispute003","opr-7e9dispute004"]
        }),
        json!({
            "path":format!("/api/entries/{first}/dispute"),
            "body":{"attributed_to":owner,"from":note,"because":""},
            "at":T0+19.5,
            "ids":["ent-7e9dispute005","opr-7e9dispute006"]
        }),
        json!({
            "path":format!("/api/entries/{first}/withdraw-challenge"),
            "body":{"attributed_to":owner,"dispute":"ent-7e9dispute003",
                    "because":"the later measurements resolved it"},
            "at":T0+19.75,
            "ids":["ent-7e9withdraw001","ent-7e9withdraw002",
                   "ent-7e9withdraw003","opr-7e9withdraw004"]
        }),
        json!({
            "path":format!("/api/entries/{first}/request-adoption"),
            "body":{"attributed_to":owner,"because":"the measurements now support it"},
            "at":T0+19.8,
            "ids":(0..20).map(|i| format!("ent-7e9adopt{i:04}"))
                    .collect::<Vec<_>>()
        }),
        json!({
            "path":format!("/api/entries/{first}/delete"),
            "body":{"attributed_to":owner,"because":"withdrawn after review"},
            "at":T0+20.0,
            "ids":["ent-7e9delete00001","ent-7e9delete00002","opr-7e9delete00003"]
        }),
        json!({
            "path":format!("/api/entries/{first}/delete"),
            "body":{"attributed_to":owner,"because":"again"},
            "at":T0+21.0,
            "ids":["ent-7e9unused00001"]
        }),
    ]);
    steps
}

#[test]
fn candidate_creation_relations_dispute_turn_edit_and_deletion_are_byte_and_row_equal_to_python() {
    let dir =
        Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("entry-writes-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let base = dir.join("base");
    std::fs::create_dir_all(&dir).unwrap();
    let mut made = python();
    made.arg("-c")
        .arg("import sys\nfrom mentis.api import create_corpus\ncreate_corpus(sys.argv[1]).close()")
        .arg(&base);
    ran(made);
    let ids: Value = serde_json::from_str(&side(&["seed", base.to_str().unwrap()])).unwrap();
    compared(&dir, &base, &steps(&ids));
}

/// Runs `script` through Python's route on one copy of `base` and through the native writers on
/// another: every answer and every row must be equal.
fn compared(dir: &Path, base: &Path, script: &[Value]) -> Vec<Value> {
    let theirs = dir.join("python");
    let ours = dir.join("rust");
    copy(base, &theirs);
    copy(base, &ours);
    let steps_file = dir.join("steps.json");
    std::fs::write(&steps_file, serde_json::to_vec(script).unwrap()).unwrap();
    let expected: Vec<Value> = serde_json::from_str(&side(&[
        "run",
        theirs.to_str().unwrap(),
        steps_file.to_str().unwrap(),
    ]))
    .unwrap();
    let (writer, task) = Writer::open(&ours, WriterConfig::default()).unwrap();
    let window = Arc::new(mentis_ops::window::Window::new(&ours, &dir.join("dist")));
    for (step, expected) in script.iter().zip(&expected) {
        let body = pyjson::loads(&step["body"].to_string()).unwrap();
        let path = step["path"].as_str().unwrap();
        let mut ids = step["ids"]
            .as_array()
            .unwrap()
            .iter()
            .map(|id| id.as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
            .into_iter();
        let new_id = Box::new(move |_: &str| ids.next().unwrap());
        let at = step["at"].as_f64().unwrap();
        let answer = match entry_writes::asked(path, &body) {
            Some(asked) => {
                entry_writes::run(&writer, asked, ours.clone(), window.clone(), at, new_id)
            }
            None => entry_governance_writes::run(
                &writer,
                entry_governance_writes::asked(path, &body).unwrap(),
                ours.clone(),
                at,
                new_id,
            ),
        }
        .unwrap();
        let (Decision::Answered(answer) | Decision::Refused(answer)) = answer else {
            panic!("not answered: {answer:?}");
        };
        let actual: Value = serde_json::from_str(&answer.dumps()).unwrap();
        assert_eq!(&actual, expected, "{step}");
    }
    drop(writer);
    task.join();
    let (python, rust) = (rows(&theirs), rows(&ours));
    assert_eq!(
        python.keys().collect::<Vec<_>>(),
        rust.keys().collect::<Vec<_>>()
    );
    for (table, expected) in python {
        let actual = &rust[&table];
        if actual != &expected {
            let only_rust = actual
                .iter()
                .filter(|row| !expected.contains(row))
                .collect::<Vec<_>>();
            let only_python = expected
                .iter()
                .filter(|row| !actual.contains(row))
                .collect::<Vec<_>>();
            panic!("{table}\nonly Rust: {only_rust:#?}\nonly Python: {only_python:#?}");
        }
    }
    expected
}

/// The ids a step mints, so a later step can name what an earlier one wrote.
fn minted(step: usize, nth: usize) -> String {
    format!("ent-8{step:04}{nth:07}")
}

fn numbered(step: usize, path: String, body: Value) -> Value {
    json!({
        "path":path, "body":body, "at":T0+100.0+step as f64,
        "ids":(0..60).map(|i| minted(step, i)).collect::<Vec<_>>()
    })
}

/// Every refusal Python's entry door asks, from each end, then what a replaced Persona carries
/// with it, an ask a dispute answers, and a Topic's edit.
fn refusal_steps(ids: &Value) -> Vec<Value> {
    let id = |name: &str| ids[name].as_str().unwrap().to_owned();
    let (owner, other, home, topic) = (id("owner"), id("other"), id("home"), id("topic"));
    let (note, rule, persona, successor) = (id("note"), id("rule"), id("persona"), id("successor"));
    let (discipline, candidate, doomed) = (id("discipline"), id("candidate"), id("doomed"));
    let create = |kind: &str, body: Value| {
        (
            "/api/entries".to_owned(),
            json!({"kind":kind,"body":body,"attributed_to":owner,"establish":false,"links":[]}),
        )
    };
    let act = |entry: &str, act: &str, mut body: Value, by: &str| {
        body["attributed_to"] = json!(by);
        (format!("/api/entries/{entry}/{act}"), body)
    };
    let words = json!({"text":"Other words."});
    let asked = vec![
        create("nonsense", words.clone()),
        create("rule", json!({"unknown":"x"})),
        create(
            "discipline",
            json!({"name":"A","text":"t","requires":["nonsense","web"]}),
        ),
        create(
            "discipline",
            json!({"name":"A","text":"t","requires":"web"}),
        ),
        create("discipline", json!({"name":"A","text":"t","tools":"one"})),
        create(
            "workflow",
            json!({"name":"W","text":"t","activities":"none"}),
        ),
        create(
            "workflow",
            json!({"name":"W","text":"t","activities":[{"key":"a b"}]}),
        ),
        create(
            "workflow",
            json!({"name":"W","text":"t",
            "activities":[{"key":"a","what":"w","who":{"persona":note}}]}),
        ),
        create(
            "workflow",
            json!({"name":"W","text":"t",
            "activities":[{"key":"a","what":"w","default_tier":"huge"}]}),
        ),
        create(
            "workflow",
            json!({"name":"W","text":"t","carrier":"ent-000000000000"}),
        ),
        create("workflow", json!({"name":"W","text":"t","persona":doomed})),
        act(
            &candidate,
            "place",
            json!({"where":home,"because":"b"}),
            &other,
        ),
        act(&candidate, "place", json!({"where":home}), &other),
        act(
            &candidate,
            "place",
            json!({"where":doomed,"because":"b"}),
            &owner,
        ),
        act(&rule, "revise", json!({"body":words,"because":"b"}), &other),
        act(&rule, "revise", json!({"body":words}), &other),
        act(
            &rule,
            "revise",
            json!({"body":{"unknown":"x"},"because":"b"}),
            &owner,
        ),
        act(
            &rule,
            "revise",
            json!({"body":words,"because":"b","replacement":doomed}),
            &owner,
        ),
        act(
            &rule,
            "revise",
            json!({"body":words,"because":"b","also_replaces":doomed}),
            &owner,
        ),
        act(
            &home,
            "revise",
            json!({"body":{"name":"X"},"because":"b"}),
            &owner,
        ),
        act(
            &rule,
            "revise",
            json!({"body":words,"because":"b","also_replaces":[home]}),
            &owner,
        ),
        act(
            &other,
            "propose-supersession",
            json!({"body":{"alias":"@beta"},"because":"b"}),
            &owner,
        ),
        act(
            &home,
            "propose-supersession",
            json!({"body":{"name":"X"},"because":"b"}),
            &owner,
        ),
        act(
            &rule,
            "propose-supersession",
            json!({"body":words,"also_replaces":[other]}),
            &owner,
        ),
        act(
            &rule,
            "propose-supersession",
            json!({"replacement":other}),
            &owner,
        ),
        act(
            &rule,
            "propose-supersession",
            json!({"replacement":doomed}),
            &owner,
        ),
        act(
            &rule,
            "propose-supersession",
            json!({"replacement":"ent-000000000000"}),
            &owner,
        ),
        act(
            &rule,
            "propose-supersession",
            json!({"replacement":5}),
            &owner,
        ),
        act(
            &rule,
            "propose-supersession",
            json!({"body":{"unknown":"x"}}),
            &owner,
        ),
        act(
            &discipline,
            "propose-supersession",
            json!({"body":{"requires":["nonsense"]}}),
            &owner,
        ),
        act(
            &discipline,
            "edit",
            json!({"body":{"requires":["nonsense"]},"because":"b"}),
            &owner,
        ),
        act(
            &discipline,
            "edit",
            json!({"body":{"unknown":"x"},"because":"b"}),
            &owner,
        ),
        act(
            &note,
            "revise",
            json!({"body":words,"because":"a note confers nothing"}),
            &other,
        ),
        act(
            &candidate,
            "dispute",
            json!({"from":doomed,"because":"b"}),
            &owner,
        ),
        act(
            &candidate,
            "derive-from",
            json!({"from":[note,doomed],"because":"b"}),
            &owner,
        ),
        act(
            &candidate,
            "support",
            json!({"supports":format!("  {doomed}  "),"because":"b"}),
            &owner,
        ),
        act(
            &candidate,
            "draw-on",
            json!({"draws_on":doomed,"role":"check","because":"b"}),
            &owner,
        ),
        act(
            &candidate,
            "derive-from",
            json!({"from":note,"replacement":doomed}),
            &owner,
        ),
        act(
            &candidate,
            "dispute",
            json!({"because":"it is not so","evidence":""}),
            &other,
        ),
        act(&rule, "frobnicate", json!({}), &owner),
        act(&rule, "activities", json!({}), &owner),
        (
            format!("/api/entries/{rule}"),
            json!({"attributed_to":owner}),
        ),
        act("ent-000000000000", "edit", json!({}), &owner),
        act(
            &rule,
            "unplace",
            json!({"whole_brain":true,"because":"nothing there"}),
            &owner,
        ),
        act(&rule, "unplace", json!({"because":"b"}), &owner),
        act(
            &rule,
            "place",
            json!({"whole_brain":true,"because":"everywhere"}),
            &owner,
        ),
        act(
            &persona,
            "edit",
            json!({"body":{"behaviour":"Care slowly."}}),
            &owner,
        ),
        act(
            &persona,
            "revise",
            json!({"body":{"name":"Carer","behaviour":"Care well."},"because":"better"}),
            &owner,
        ),
        act(
            &successor,
            "revise",
            json!({"body":{"name":"Carer","behaviour":"Care thrice."},"because":"again"}),
            &owner,
        ),
        act(&topic, "edit", json!({"body":{"name":"   "}}), &owner),
        act(&topic, "edit", json!({"body":{}}), &owner),
        act(
            &topic,
            "edit",
            json!({"body":{"name":"  Plans  ","about":"next","extra":"ignored"},
                   "because":"  renamed  "}),
            &other,
        ),
        act(
            &note,
            "edit",
            json!({"body":{"text":"measured again"},"because":"  padded  "}),
            &owner,
        ),
        act(
            &candidate,
            "propose-supersession",
            json!({"body":words,"because":"  padded  "}),
            &other,
        ),
    ];
    asked
        .into_iter()
        .enumerate()
        .map(|(n, (path, body))| numbered(n, path, body))
        .collect()
}

#[test]
fn entry_act_refusals_persona_carry_forward_and_topic_edits_are_equal_to_python() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("entry-refusals-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let base = dir.join("base");
    mentis_record::Brain::create(&base).unwrap();
    mentis_install::initialize_new_brain(&base).unwrap();
    let ids: Value =
        serde_json::from_str(&side(&["seed-refusals", base.to_str().unwrap()])).unwrap();
    let mut script = refusal_steps(&ids);
    let find = |name: &str, value: &str| {
        script
            .iter()
            .position(|step| step["body"][name] == value || step["body"]["body"][name] == value)
            .unwrap()
    };
    // The whole-Brain destination named as a `where`, then unplaced by that name; a proposed
    // Persona established as the replacement, and a plain supersession, both carrying forward.
    let everywhere = minted(find("because", "everywhere"), 0);
    let proposal = minted(find("behaviour", "Care slowly."), 0);
    let current = minted(find("behaviour", "Care well."), 0);
    let latest = minted(find("behaviour", "Care thrice."), 0);
    let owner = ids["owner"].clone();
    let rule = ids["rule"].as_str().unwrap().to_owned();
    let more = [
        (
            format!("/api/entries/{rule}/place"),
            json!({"attributed_to":owner,"where":everywhere,"because":"named"}),
        ),
        (
            format!("/api/entries/{rule}/unplace"),
            json!({"attributed_to":owner,"where":everywhere,"because":"named"}),
        ),
        (
            format!("/api/entries/{current}/propose-supersession"),
            json!({"attributed_to":owner,"replacement":proposal,"because":"the slower one"}),
        ),
        (
            format!("/api/entries/{current}/establish-replacement"),
            json!({"attributed_to":owner,"replacement":proposal,"because":"accepted"}),
        ),
        (
            format!("/api/entries/{proposal}/supersede"),
            json!({"attributed_to":owner,"replacement":latest,"because":"latest"}),
        ),
    ];
    for (path, body) in more {
        script.push(numbered(script.len(), path, body));
    }
    // And a proposal the owner adopts, which ends its predecessor the same way.
    let adopted = minted(script.len(), 0);
    for (path, body) in [
        (
            format!("/api/entries/{latest}/propose-supersession"),
            json!({"attributed_to":owner,"because":"calmer",
                   "body":{"name":"Carer","behaviour":"Care calmly."}}),
        ),
        (
            format!("/api/entries/{adopted}/request-adoption"),
            json!({"attributed_to":owner,"because":"ready"}),
        ),
        (
            format!("/api/entries/{adopted}/adopt"),
            json!({"attributed_to":owner,"because":"yes"}),
        ),
    ] {
        script.push(numbered(script.len(), path, body));
    }
    // delivery-fix F1: predecessors placed at one place at different levels refuse the revision
    // whole; one placed conditionally is revised with its level and condition carried.
    let levelled = ids["levelled"].as_str().unwrap().to_owned();
    let levelled_other = ids["levelled_other"].as_str().unwrap().to_owned();
    let clash = script.len();
    for (path, body) in [
        (
            format!("/api/entries/{levelled}/revise"),
            json!({"attributed_to":owner,"because":"merge them",
                   "body":{"text":"Measure, merged."},"also_replaces":[levelled_other]}),
        ),
        (
            format!("/api/entries/{levelled}/revise"),
            json!({"attributed_to":owner,"because":"sharper",
                   "body":{"text":"Measure with a sharper level."}}),
        ),
    ] {
        script.push(numbered(script.len(), path, body));
    }
    let answers = compared(&dir, &base, &script);
    assert!(
        answers[clash]["error"]
            .as_str()
            .is_some_and(|e| e.contains("different delivery levels or conditions")),
        "{}",
        answers[clash]
    );
    assert!(answers[clash + 1]["revision"].is_string(), "{}", answers[clash + 1]);
    let wrote = |path: &str, field: &str| {
        script.iter().zip(&answers).any(|(step, answer)| {
            step["path"].as_str().unwrap().ends_with(path) && !answer[field].is_null()
        })
    };
    for (path, field) in [
        ("/revise", "revision"),
        ("/edit", "version"),
        ("/dispute", "say"),
        ("/place", "placement"),
        ("/unplace", "ended"),
        ("/establish-replacement", "replacement_standing"),
        ("/supersede", "replacement_standing"),
        ("/adopt", "standing"),
    ] {
        assert!(wrote(path, field), "no {path} wrote {field}: {answers:#?}");
    }
}

#[test]
fn generic_creation_claims_explicit_and_default_establishment_shapes() {
    for body in [
        json!({"kind":"rule","body":{},"establish":true}),
        json!({"kind":"rule","body":{},"establish":false}),
        json!({"kind":"rule","body":{}}),
        json!({"kind":"note","body":{}}),
    ] {
        let body = pyjson::loads(&body.to_string()).unwrap();
        assert!(entry_writes::asked("/api/entries", &body).is_some());
    }
}
