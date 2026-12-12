//! The Turn-writing core through the Rust door's job (`mentis_server::turns::answer` on the M2
//! writer) against Python's door (`opkeys.keyed` around `worker._operate`, `refusal.body`): one
//! script on two copies of one seeded Brain, the same status and body for every step (the render
//! check of the written Turn included), and every row of every table the same, chain hashes
//! included. Then: a resend Python answers of what Rust wrote, concurrent sends of one key, and
//! what Rust forwards, with nothing written.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

use mentis_ops::window::Window;
use mentis_record::pyjson;
use mentis_record::write::{Writer, WriterConfig};
use mentis_record::{Flow, Param};
use mentis_server::artifacts::Grant;
use mentis_server::leases::Answer;
use mentis_server::turns::{self, World};
use serde_json::{Value, json};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

/// The UI build both sides check rendering with.
fn dist() -> PathBuf {
    PathBuf::from(std::env::var_os("MENTIS_R1_FIXTURES").expect("MENTIS_R1_FIXTURES"))
        .join("py-b8e324c")
        .join("apps")
        .join("fluid-web")
        .join("dist")
}

fn python() -> Command {
    let exe =
        std::env::var_os("MENTIS_PARITY_PYTHON").expect("MENTIS_PARITY_PYTHON names the oracle");
    let mut c = Command::new(exe);
    c.current_dir(repo_root())
        .env("PYTHONPATH", repo_root())
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .env("PYTHONIOENCODING", "utf-8")
        .env("MENTIS_FLUID_DIST", dist());
    c
}

fn side(args: &[&str]) -> String {
    let script = repo_root().join("crates/mentis-server/tests/support/turns_side.py");
    let done = python().arg(script).args(args).output().unwrap();
    assert!(
        done.status.success(),
        "Python: {}",
        String::from_utf8_lossy(&done.stderr)
    );
    String::from_utf8(done.stdout).unwrap()
}

fn grow_unrelated(root: &Path, count: usize) -> Value {
    let script = repo_root().join("crates/mentis-server/tests/support/object_reads_side.py");
    let done = python()
        .arg(script)
        .arg("grow-unrelated")
        .arg(root)
        .arg(count.to_string())
        .output()
        .unwrap();
    assert!(
        done.status.success(),
        "Python: {}",
        String::from_utf8_lossy(&done.stderr)
    );
    serde_json::from_slice(&done.stdout).unwrap()
}

fn scratch(name: &str) -> PathBuf {
    let d = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("turns-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn seeded(name: &str) -> (PathBuf, Value) {
    seeded_with(name, &[])
}

/// A seeded Brain, the seed told `extra` (`disputed`: an open challenge to the Persona).
fn seeded_with(name: &str, extra: &[&str]) -> (PathBuf, Value) {
    let root = scratch(name).join("base");
    let made = python()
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
    let mut asked = vec!["seed", root.to_str().unwrap()];
    asked.extend_from_slice(extra);
    let ids = serde_json::from_str(&side(&asked)).unwrap();
    (root, ids)
}

fn copy(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap() {
        let e = e.unwrap();
        let t = to.join(e.file_name());
        if e.file_type().unwrap().is_dir() {
            copy(&e.path(), &t);
        } else {
            std::fs::copy(e.path(), t).unwrap();
        }
    }
}

const T0: f64 = 1_795_000_100.5;

fn grant(who: &str, exe: &str, exp: Option<&str>, conv: &str) -> Value {
    json!({"participant": who, "instance": exe, "runtime": "claude", "scope": "worker",
           "expectation": exp, "conversation": conv, "delivered": []})
}

fn rdw(work: &str, key: &str) -> Value {
    json!({"work": work, "op_key": key})
}

/// Each step: the grant, the op and its arguments, and the ids its writes take in order.
fn steps(ids: &Value) -> Vec<Value> {
    let s = |k: &str| ids[k].as_str().unwrap().to_owned();
    let cite = |file: usize, prefix: usize, range: &str| {
        format!("{}@{}[{range}]", ids["files"][file].as_str().unwrap(),
                &ids["file_digests"][file].as_str().unwrap()[..prefix])
    };
    let c1 = s("c1");
    let plain = grant(&s("coach"), "E-plain", Some(&s("plain")), &c1);
    let deep =grant(&s("coach"), "E-deep", Some(&s("deep")), &c1);
    let found = grant(&s("builder"), "E-found", Some(&s("finding")), &c1);
    let free = grant(&s("coach"), "E-free", Some(&s("free")), &c1);
    let widened = grant(&s("coach"), "E-wide", Some(&s("widened")), &c1);
    let narrowed = grant(&s("coach"), "E-narrow", Some(&s("narrowed")), &c1);
    let selfish = grant(&s("coach"), "E-self", Some(&s("selfish")), &c1);
    let none = grant(&s("coach"), "E-none", None, &c1);
    let mut organising = plain.clone();
    organising["scope"] = json!("organising");
    let mut out = Vec::new();
    let mut n = 0;
    let mut step = |g: &Value, op: &str, args: Value| {
        n += 1;
        out.push(json!({"grant": g, "op": op, "args": args, "at": T0 + n as f64,
                        "ids": (0..20).map(|i| format!("id-{n:04}-{i}")).collect::<Vec<_>>()}));
        n
    };
    let op = "record_discovered_work";
    // Filed under the request's Topics now (not the one ended), kept for the owner to decide.
    step(&plain, op, rdw("the cache is stale", "k1"));
    // A resend, and the key used for another call.
    step(&plain, op, rdw("the cache is stale", "k1"));
    step(&plain, op, rdw("something else", "k1"));
    // Its own because; the organising scope writes the same.
    step(
        &organising,
        op,
        json!({"work": "  the index is cold\n", "because": "seen in the trace", "op_key": "k2"}),
    );
    // Permission one generation deep: a finding under the request is pursuable, one under a
    // finding is two deep and is not.
    step(&deep, op, rdw("the build is slow on CI", "k3"));
    step(&found, op, rdw("and the cache key is wrong", "k4"));
    step(&free, op, rdw("free to follow", "k5"));
    // The owner's continuation widened one line; an attached follow-up narrowed another.
    step(&widened, op, rdw("widened, so pursuable", "k6"));
    step(&narrowed, op, rdw("narrowed, so asked", "k7"));
    // An agent's own words on its request widen nothing.
    step(&selfish, op, rdw("still asks", "k8"));
    // What the render check says of the written Turn.
    step(&plain, op, rdw("```mermaid\nthis is not a diagram\n```", "k9"));
    step(&plain, op, rdw("```json\n{\"unclosed\": \n```", "k10"));
    step(&plain, op, rdw("```timer\nabout=ent-ffffffffffff\n```", "k11"));
    step(
        &plain,
        op,
        rdw(&format!("```timer\nabout={}\n```", s("c1")), "k12"),
    );
    step(&plain, op, rdw("plain words, **bold**, and `code`", "k13"));
    // What the door refuses before writing.
    step(&plain, op, rdw("   ", "k14"));
    step(&plain, op, json!({"op_key": "k15"}));
    step(&none, op, rdw("found with no request", "k16"));
    step(
        &plain,
        op,
        json!({"work": "under", "under": "opr-x", "op_key": "k17"}),
    );
    step(&plain, op, rdw("a key too long", &"k".repeat(161)));
    // No key: run unkeyed, as Python runs it.
    step(&plain, op, json!({"work": "unkeyed"}));

    // `respond`: organising work answered once, its resend, and a second answer refused.
    let r = |k: &str| answering(ids, k);
    let op = "respond";
    step(&r("r1"), op, json!({"text": "Done: the cache is tidy.", "op_key": "a1"}));
    step(&r("r1"), op, json!({"text": "Done: the cache is tidy.", "op_key": "a1"}));
    step(&r("r1"), op, json!({"text": "and again", "op_key": "a2"}));
    // Parts as given, and what the render check says of them.
    step(
        &r("r2"),
        op,
        json!({"parts": [{"type": "text", "text": "```mermaid\nnot a diagram\n```"}],
               "op_key": "a3"}),
    );
    step(&r("r3"), op, json!({"text": "   ", "op_key": "a4"}));
    step(&r("r4"), op, json!({"text": "under", "under": "opr-x", "op_key": "a5"}));
    // Naming the request's own post is where the answer goes anyway.
    let own = ids["runs"]["r5"]["turn"].as_str().unwrap();
    step(
        &r("r5"),
        op,
        json!({"text": "placed where it goes", "replies_to": own, "op_key": "a6"}),
    );
    // Ordinary work the owner later let answer: admitted by the record, not the minted grant.
    step(&r("wide"), op, json!({"text": "widened, so answered", "op_key": "a7"}));
    step(&r("r6"), op, json!({"text": "unkeyed answer"}));

    // `request_decision`: each run asks once (a second ask of a run folds into its form, which
    // Python does), so each served step is its own run.
    let op = "request_decision";
    let asker = |exe: &str| grant(&s("coach"), exe, Some(&s("plain")), &c1);
    step(&asker("E-d1"), op, one_choice("d1"));
    step(&asker("E-d1"), op, one_choice("d1"));
    step(&asker("E-d2"), op, batch(ids, "d2"));
    step(&asker("E-d3"), op, approval("d3"));
    step(&asker("E-d4"), op, json!({"question": "See SETUP.md", "op_key": "d4"}));
    let mut both = batch(ids, "d5");
    both["question"] = json!("And this one?");
    step(&asker("E-d5"), op, both);
    step(&asker("E-d6"), op, json!({"questions": [], "op_key": "d6"}));
    step(&grant(&s("coach"), "E-d7", None, &c1), op, one_choice("d7"));
    step(&asker("E-d8"), op, many_problems("d8"));
    let mut under = one_choice("d9");
    under["under"] = json!("opr-x");
    step(&asker("E-d9"), op, under);
    let mut nowhere = asker("E-d10");
    nowhere["conversation"] = Value::Null;
    step(&nowhere, op, one_choice("d10"));
    step(&asker("E-d11"), op, bad_references("d11"));
    step(&asker("E-d12"), op, approve_the_work("d12"));
    let mut long = one_choice("d13");
    long["presentation"]["steps"] = json!((0..21).map(|i| format!("step {i}")).collect::<Vec<_>>());
    step(&asker("E-d13"), op, long);
    let mut unkeyed = one_choice("d14");
    unkeyed.as_object_mut().unwrap().remove("op_key");
    step(&asker("E-d14"), op, unkeyed);
    let mut odd = one_choice("d15");
    odd["questions"] = json!([7, {"question": "  Keep the old cache?  ", "because": " habit ",
        "presentation": {"version": 1, "type": "free_response", "scope": " the cache ",
                         "stages": [], "primary": null, "primary_reason": "nothing yet"}}]);
    for k in ["question", "options", "presentation"] {
        odd.as_object_mut().unwrap().remove(k);
    }
    step(&asker("E-d15"), op, odd);

    let mut free = one_choice("d16");
    free["options"] = Value::Null;
    free["presentation"]["type"] = json!("free_response");
    step(&asker("E-d16"), op, free);
    // What was transitional: `questions` and `options` sent as JSON text (read, and kept as text
    // where `json.loads` raises), letters outside ASCII (`\w`, `re.I`'s folds, `casefold`: a
    // duplicate label by `ß`, a pointer word spelled with `ſ`), several unknown keys (sorted),
    // URLs `urlsplit` reads (a port, a user, brackets, an IPv4 in brackets).
    let mut text = one_choice("d17");
    text["questions"] = json!(serde_json::to_string(&json!([{
        "question": "D\u{e9}ployer le cache maintenant ?",
        "because": "le cache est p\u{e9}rim\u{e9}",
        "options": [{"label": "Oui", "consequence": "d\u{e9}ploy\u{e9} ce soir"},
                    {"label": "Non", "consequence": "attend lundi"}],
        "presentation": {"version": 1, "type": "choice", "scope": "le cache",
                         "stages": ["deployment"], "primary": null,
                         "primary_reason": "rien \u{e0} montrer"}}])).unwrap());
    for k in ["question", "options", "presentation"] {
        text.as_object_mut().unwrap().remove(k);
    }
    step(&asker("E-d17"), op, text);
    let mut broken = one_choice("d18");
    broken["questions"] = json!("[{");
    for k in ["question", "options", "presentation"] {
        broken.as_object_mut().unwrap().remove(k);
    }
    step(&asker("E-d18"), op, broken);
    let mut options_text = one_choice("d19");
    options_text["options"] = json!("[{\"label\": \"Stra\\u00dfe\", \"consequence\": \"a\"}, \
                                     {\"label\": \"STRASSE\", \"consequence\": \"b\"}]");
    step(&asker("E-d19"), op, options_text);
    let mut not_json = one_choice("d20");
    not_json["options"] = json!("yes or no");
    step(&asker("E-d20"), op, not_json);
    let mut pointing = one_choice("d21");
    pointing["question"] = json!("\u{17f}ee notes.md");
    step(&asker("E-d21"), op, pointing);
    let mut letters = one_choice("d22");
    letters["question"] = json!("\u{c9}t\u{e9} \u{2014} d\u{e9}ployer le cache \u{17f}rc/x.py ?");
    letters["presentation"]["steps"] = json!(["lire C:\\Work\\\u{e9}t\u{e9}.md", "ouvrir /etc/h\u{f4}tes"]);
    step(&asker("E-d22"), op, letters);
    let mut keys = one_choice("d23");
    keys["presentation"]["zeta"] = json!(1);
    keys["presentation"]["Alpha"] = json!(2);
    keys["presentation"]["mid"] = json!(3);
    step(&asker("E-d23"), op, keys);
    for (key, url) in [
        ("d24", "http://example.com:8080/x"),
        ("d25", "http://user@example.com/x"),
        ("d26", "http://[::1]:80/x"),
        ("d27", "http://[127.0.0.1]/x"),
        ("d28", "https://ex\u{e4}mple.com/x"),
        ("d29", "http://ex\u{2100}ample.com/x"),
    ] {
        let mut port = approval(key);
        port["presentation"]["primary"]["url"] = json!(url);
        step(&asker(&format!("E-{key}")), op, port);
    }
    let mut approve = approval("d30");
    approve["question"] = json!("Approve thi\u{17f} work?");
    step(&asker("E-d30"), op, approve);

    // `record_verdict`: review evidence is keyed with the carried request and identity from the
    // grant.  A pass on this ordinary (non-review) request reconciles nothing.
    let op = "record_verdict";
    step(
        &plain,
        op,
        json!({"verdict": " block ", "summary": "the cache is still stale",
               "commit": " abc123 ", "causes": [
                   {"kind": "tooling", "certainty": "finding", "evidence": "E1"},
                   {"kind": "future-cause", "certainty": "hypothesis", "evidence": "E2"}],
               "op_key": "v1"}),
    );
    step(
        &plain,
        op,
        json!({"verdict": " block ", "summary": "the cache is still stale",
               "commit": " abc123 ", "op_key": "v1"}),
    );
    step(
        &plain,
        op,
        json!({"verdict": "incomplete", "summary": "needs a browser check",
               "lacks": ["drive_browser", "drive_browser", "observe_capacity"],
               "op_key": "v2"}),
    );
    step(
        &plain,
        op,
        json!({"verdict": "PASS", "summary": "independent checks pass", "op_key": "v3"}),
    );
    step(
        &plain,
        op,
        json!({"verdict": "maybe", "summary": "uncertain", "op_key": "v4"}),
    );
    step(
        &plain,
        op,
        json!({"verdict": "pass", "summary": "looks good",
               "lacks": ["drive_browser"], "op_key": "v5"}),
    );
    step(
        &plain,
        op,
        json!({"verdict": "incomplete", "summary": "unknown capability",
               "lacks": ["teleport"], "op_key": "v6"}),
    );
    let review = grant(
        &s("reviewer"),
        "E-review",
        Some(&s("review_request")),
        &c1,
    );
    step(
        &review,
        op,
        json!({"verdict": "pass", "summary": "independent checks pass", "op_key": "v7"}),
    );

    // `contribute` by a hand-started session: its host and authorization on every act, the key's
    // included; joined to Contributions the first time; refusals in Python's words.
    let op = "contribute";
    let cli = session_grant(ids, "S-11111111-aaaa", Some("devbox"));
    let bare = session_grant(ids, "S-22222222-bbbb", None);
    let said = json!({"source": "owner-in-chat", "note": "  asked me to look  "});
    step(&cli, op, json!({"kind": "observation", "text": " the cache is cold ",
                          "authorized_by": said, "op_key": "c1"}));
    step(&cli, op, json!({"kind": "observation", "text": " the cache is cold ",
                          "authorized_by": said, "op_key": "c1"}));
    step(&cli, op, json!({"kind": "proposed-work", "text": "warm it at start",
                          "evidence": ["a", " a ", "b", ""], "authorized_by": "the owner said so",
                          "op_key": "c2"}));
    step(&bare, op, json!({"kind": "proposed-work", "text": "and measure it", "op_key": "c3"}));
    step(&cli, op, json!({"kind": "finding", "text": "the cache key omits the branch",
                          "evidence": [c1.clone(), "not a held reference"], "op_key": "c3f"}));
    step(&cli, op, json!({"kind": "finding", "text": "cites a held artifact byte range",
                          "evidence": [cite(0, 12, "0:5")], "op_key": "c3cite1"}));
    step(&bare, op, json!({"kind": "problem", "text": "cites several artifact ranges and entries",
                           "evidence": [cite(0, 64, "0:12"), cite(0, 12, "0:5"), cite(0, 12, "5:12"),
                                        ids["files"][1].clone(), c1.clone()],
                           "op_key": "c3cite2"}));
    step(&cli, op, json!({"kind": "finding", "text": "filters invalid cites and missing bytes",
                          "evidence": [
                              cite(0, 12, "0:5"),
                              cite(0, 12, "0:5"),
                              cite(0, 12, "0:13"),
                              cite(0, 12, "3:3"),
                              format!("{}@aaaaaaaaaaaa[0:1]", ids["files"][0].as_str().unwrap()),
                              cite(2, 12, "0:1"),
                              ids["files"][2].clone(),
                              "adm-000000000001@0123456789ab[0:1]",
                              "caf\u{e9} \u{2014} free text",
                          ],
                          "op_key": "c3cite3"}));
    step(&bare, op, json!({"kind": "problem", "text": "cold starts exceed the budget",
                           "op_key": "c3p"}));
    // Evidence that is a byte-range citation of a held file (`_held_basis` via `basis_reference`):
    // good ranges link to the file with the citation; bad ones are skipped, never refused.
    step(&cli, op, json!({"kind": "finding", "text": "cited", "op_key": "cev1",
                          "evidence": [cite(0, 12, "0:5"), c1.clone()]}));
    step(&cli, op, json!({"kind": "finding", "text": "cited out of range", "op_key": "cev2",
                          "evidence": [cite(0, 12, "0:99"), cite(0, 12, "3:3"), cite(2, 12, "0:1"), "adm-000000000000"]}));
    step(&cli, op, json!({"kind": "problem", "text": "cited twice", "op_key": "cev3",
                          "evidence": [cite(0, 12, "0:5"), cite(0, 12, "0:5"), cite(0, 12, "5:12"), ids["files"][1].clone()]}));
    step(&cli, op, json!({"kind": "proposed-work", "text": "keeps the evidence", "op_key": "cev4",
                          "evidence": [cite(1, 12, "0:8")]}));
    step(&cli, op, json!({"kind": "idea", "text": "x", "op_key": "c4"}));
    step(&cli, op, json!({"kind": "observation", "text": "  ", "op_key": "c5"}));
    step(&cli, op, json!({"kind": "observation", "text": "x", "evidence": 5, "op_key": "c6"}));
    step(&cli, op, json!({"kind": "observation", "text": "x", "authorized_by": {"source": "boss"},
                          "op_key": "c7"}));
    step(&bare, op, json!({"kind": "observation", "text": "x",
                           "authorized_by": {"source": "request"}, "op_key": "c8"}));
    step(&bare, op, json!({"kind": "observation", "text": "unkeyed, no authorization"}));
    step(&cli, op, json!({"kind": "observation", "text": "x",
                          "evidence": (0..31).map(|i| format!("e{i}")).collect::<Vec<_>>(),
                          "op_key": "c10"}));
    step(&bare, op, json!({"kind": "observation", "text": "said by request",
                           "authorized_by": {"source": "request", "request": " opr-123 ",
                                             "note": 7}, "op_key": "c11"}));
    step(&bare, op, json!({"kind": "observation", "text": "said by request",
                           "authorized_by": {"source": "request", "request": " opr-123 "},
                           "op_key": "c12"}));

    // `record_material`: the common text-bodied ladder write, including its grounds, Persona
    // provenance, material act and produced edge in the same keyed transaction.
    let op = "record_material";
    let mut material = plain.clone();
    material["persona"] = json!(s("persona"));
    step(&material, op, json!({"kind": "note", "body": {"text": "cache measurements"},
                               "op_key": "m1"}));
    step(&material, op, json!({"kind": "note", "body": {"text": "cache measurements"},
                               "op_key": "m1"}));
    step(&material, op, json!({"kind": "note", "body": {"text": "different"},
                               "op_key": "m1"}));
    let lesson_step = step(&material, op, json!({
        "kind": "lesson", "body": {"text": "warm before measuring"},
        "basis": [ids["runs"]["r1"]["turn"], c1], "op_key": "m2"
    }));
    step(&bare, op, json!({"kind": "note", "body": {"text": "session observation"},
                           "op_key": "m3"}));
    let session_lesson_step = step(&bare, op, json!({
        "kind": "lesson", "body": {"text": "sessions retain measurements"},
        "basis": [c1.clone()], "op_key": "m3a"
    }));
    step(&bare, op, json!({"kind": "outcome",
                           "body": {"text": "tried the cache", "result": "partial",
                                    "attempted": true},
                           "outcome_of": s("workflow"), "in_context": c1, "op_key": "m4"}));
    // A Conversation is where an outcome happened, never the material ordinary work evaluated.
    step(&plain, op, json!({"kind": "outcome",
                           "body": {"text": "tried the conversation", "result": "partial",
                                    "attempted": true},
                           "outcome_of": c1, "in_context": ids["runs"]["r1"]["turn"],
                           "op_key": "m-conversation"}));

    // `propose_suitability`: validation, held evidence and caller provenance are decided in the
    // same keyed writer transaction. A proposal never establishes suitability.
    let op = "propose_suitability";
    step(&plain, op, json!({
        "pattern": "gpt-6.*", "runtimes": ["codex", "remote"],
        "reasoning_max": "deep", "open": true, "insufficient": false,
        "basis": "observed on the migration", "evidence": [s("plain"), c1.clone()],
        "supersedes": "legacy-tier:gpt-6-luna", "proposed_by": "owner",
        "establish": true, "op_key": "su1"
    }));
    step(&bare, op, json!({
        "pattern": "claude-*", "reasoning_max": "substantial",
        "basis": "session review", "op_key": "su2"
    }));
    for (key, args) in [
        ("su3", json!({"pattern": " ", "reasoning_max": "deep", "basis": "x"})),
        ("su4", json!({"pattern": "x", "reasoning_max": "extreme", "basis": "x"})),
        ("su5", json!({"pattern": "x", "reasoning_max": "light", "basis": "x",
                        "open": "yes"})),
        ("su6", json!({"pattern": "x", "reasoning_max": "light", "basis": "x",
                        "evidence": ["opr-no-such"]})),
    ] {
        let mut args = args;
        args["op_key"] = json!(key);
        step(&plain, op, args);
    }

    // `propose_material`: the compatibility alias records non-adoptable evidence without opening
    // an owner adoption request. Adoptable material remains one atomic family with adoption.
    let op = "propose_material";
    step(&organising, op, json!({"kind": "note", "body": {"text": "measured variance"},
                                "because": "worth retaining", "op_key": "pm1"}));
    step(&bare, op, json!({"kind": "note", "body": {"text": "session evidence"},
                           "op_key": "pm2"}));
    step(&organising, op, json!({"kind": "lesson", "body": {"text": "measure after warm-up"},
        "basis": [c1.clone()], "because": "the measurements agree", "op_key": "pm3"}));
    step(&bare, op, json!({"kind": "lesson", "body": {"text": "session proposal"},
        "basis": [c1.clone()], "because": "the session observed it", "op_key": "pm4"}));

    // `request_adoption`: the ordinary already-recorded material path opens the proposal, its
    // owner-addressed Turn and decision expectation atomically. A second request reuses it.
    let op = "request_adoption";
    let lesson = format!("id-{lesson_step:04}-0");
    step(&organising, op, json!({"entry": lesson, "because": "the measurements agree",
                                 "op_key": "ra1"}));
    step(&organising, op, json!({"entry": lesson, "because": "ask again",
                                 "op_key": "ra2"}));
    step(&bare, op, json!({"entry": format!("id-{session_lesson_step:04}-0"),
                            "because": "the session observed it", "op_key": "ra3"}));

    // Explicit predecessors are recorded as inert supersession proposals before the owner ask;
    // duplicates keep their first position.
    let op = "record_material";
    let predecessor_step = step(&material, op, json!({
        "kind": "lesson", "body": {"text": "measure cold caches"},
        "basis": [c1.clone()], "op_key": "m5"
    }));
    let candidate_step = step(&material, op, json!({
        "kind": "lesson", "body": {"text": "measure warm caches"},
        "basis": [c1.clone()], "op_key": "m6"
    }));
    let predecessor = format!("id-{predecessor_step:04}-0");
    let candidate = format!("id-{candidate_step:04}-0");
    let mut replacement_worker = material.clone();
    replacement_worker["delivered"] = json!([predecessor.clone()]);
    step(&replacement_worker, "request_adoption", json!({
        "entry": candidate, "because": "the warm result supersedes the cold result",
        "replaces": [predecessor.clone(), predecessor], "op_key": "ra4"
    }));

    // A revision records a candidate resting on its predecessor, proposes supersession, and opens
    // the owner ask atomically. The compatibility alias uses the same path.
    let mut revision_worker = material.clone();
    revision_worker["delivered"] = json!([lesson.clone()]);
    step(&revision_worker, "request_adoption", json!({
        "of": lesson, "body": {"text": "warm twice before measuring"},
        "because": "the second warm-up removed the remaining variance", "op_key": "ra5"
    }));
    let mut revision_alias_worker = material.clone();
    revision_alias_worker["delivered"] = json!([format!("id-{session_lesson_step:04}-0")]);
    step(&revision_alias_worker, "propose_revision", json!({
        "of": format!("id-{session_lesson_step:04}-0"),
        "body": {"text": "sessions retain calibrated measurements"},
        "because": "the calibration persists with the session", "op_key": "ra6"
    }));
    // The ladder's own adoption diagnostics, said natively as a validation refusal (nothing
    // written), in Python's order: delivery gate, reason, held, adoptable, standing, scope,
    // replaces.
    let session_lesson = format!("id-{session_lesson_step:04}-0");
    let mut workflow_worker = organising.clone();
    workflow_worker["delivered"] = json!([s("workflow")]);
    for (who, args) in [
        // A revision's richer body records natively (its Kind declares the fields).
        (&workflow_worker, json!({"of": s("workflow"), "body": {"name": "richer"},
            "because": "revise it", "op_key": "ir1"})),
        (&organising, json!({"entry": lesson, "because": "  ", "op_key": "iad1"})),
        (&organising, json!({"entry": lesson, "op_key": "iad2"})),
        (&organising, json!({"entry": lesson, "because": 5, "op_key": "iad2b"})),
        (&organising, json!({"entry": "ent-ffffffffffff", "because": "x", "op_key": "iad3"})),
        (&organising, json!({"entry": c1.clone(), "because": "x", "op_key": "iad4"})),
        (&organising, json!({"entry": s("workflow"), "because": "x", "op_key": "iad5"})),
        (&organising, json!({"entry": lesson, "because": "x", "scope": "all", "op_key": "iad6"})),
        (&organising, json!({"entry": lesson, "because": "x", "replaces": [session_lesson.clone(), "ent-ffffffffffff"], "op_key": "iad7"})),
        (&organising, json!({"entry": lesson, "because": "x", "replaces": "one", "op_key": "iad8"})),
        (&bare, json!({"entry": session_lesson, "because": "x", "replaces": "one", "op_key": "iad9"})),
        (&bare, json!({"entry": session_lesson, "because": "x", "replaces": [5], "op_key": "iad10"})),
        (&bare, json!({"entry": session_lesson, "because": "x", "replaces": ["ent-ffffffffffff"], "op_key": "iad11"})),
        (&bare, json!({"entry": session_lesson, "because": "x", "replaces": [c1.clone(), session_lesson.clone()], "op_key": "iad12"})),
        (&bare, json!({"entry": session_lesson, "because": "x", "replaces": ["ent-ffffffffffff", session_lesson.clone()], "op_key": "iad13"})),
        (&bare, json!({"entry": session_lesson, "because": "x", "scope": ["a"], "replaces": 0, "op_key": "iad14"})),
        (&organising, json!({"kind": "lesson", "body": {"text": "no basis given"}, "op_key": "rmd1"})),
        (&organising, json!({"kind": "lesson", "body": {"text": "no basis given"}, "basis": [], "op_key": "rmd2"})),
        (&organising, json!({"kind": "outcome", "body": {"text": "t", "result": "r", "attempted": true}, "op_key": "rmd3"})),
        (&organising, json!({"kind": "outcome", "body": {"text": "t", "result": "r", "attempted": true}, "outcome_of": lesson, "op_key": "rmd4"})),
        (&organising, json!({"kind": "outcome", "body": {"text": "t", "result": "r", "attempted": true}, "in_context": c1.clone(), "op_key": "rmd5"})),
        (&organising, json!({"kind": "outcome", "body": {"text": "t", "result": "r", "attempted": true}, "basis": [lesson.clone()], "op_key": "rmd6"})),
        (&organising, json!({"kind": "no-such-kind", "body": {"text": "t"}, "op_key": "rmd7"})),
        (&organising, json!({"kind": "answer", "body": {"text": "t"}, "op_key": "rmd8"})),
        (&organising, json!({"kind": "lesson", "body": {}, "op_key": "rmd9"})),
        (&organising, json!({"kind": "lesson", "body": "text", "op_key": "rmd10"})),
        (&organising, json!({"kind": "lesson", "op_key": "rmd11"})),
        (&organising, json!({"kind": "lesson", "body": ["x"], "basis": [lesson.clone()], "op_key": "rmd12"})),
        (&organising, json!({"kind": "outcome", "body": {"text": "t", "result": "r", "attempted": true}, "outcome_of": "ent-ffffffffffff", "in_context": c1.clone(), "op_key": "rmd13"})),
        (&organising, json!({"kind": "outcome", "body": {"text": "t", "result": "r", "attempted": true}, "outcome_of": lesson.clone(), "in_context": "ent-ffffffffffff", "op_key": "rmd14"})),
        (&organising, json!({"kind": "outcome", "body": {"text": "t", "result": "r", "attempted": true}, "outcome_of": lesson.clone(), "in_context": lesson.clone(), "op_key": "rmd15"})),
        // The Kind's own declarations (`body_refusal`, `corpus.write`): body fields beyond the
        // declared set, a `list` input that is not a list of lines, a contextual body that lacks
        // its result, and a richer body that records.
        (&organising, json!({"kind": "note", "body": {"text": "x", "extra": true}, "op_key": "rmf1"})),
        (&organising, json!({"kind": "outcome", "body": {"result": "x", "attempted": true}, "outcome_of": lesson.clone(), "in_context": c1.clone(), "op_key": "rmf2"})),
        (&organising, json!({"kind": "outcome", "body": {"text": "t", "result": "", "attempted": true}, "outcome_of": lesson.clone(), "in_context": c1.clone(), "op_key": "rmf3"})),
        (&organising, json!({"kind": "outcome", "body": {"text": "t", "result": "r", "attempted": "yes"}, "outcome_of": lesson.clone(), "in_context": c1.clone(), "op_key": "rmf4"})),
        (&organising, json!({"kind": "outcome", "body": {"text": "t", "result": "r", "attempted": true, "zzz": 1}, "outcome_of": lesson.clone(), "in_context": c1.clone(), "op_key": "rmf5"})),
        (&organising, json!({"kind": "outcome", "body": {"text": "t", "result": "r"}, "op_key": "rmf6"})),
        (&organising, json!({"kind": "outcome", "body": {"result": 3, "attempted": false}, "outcome_of": lesson.clone(), "in_context": "ent-ffffffffffff", "op_key": "rmf7"})),
        (&organising, json!({"kind": "discipline", "body": {"name": "n", "text": "x", "tools": "git"}, "op_key": "rmf8"})),
        (&organising, json!({"kind": "discipline", "body": {"name": "n", "text": "x", "tools": ["git", 5]}, "op_key": "rmf9"})),
        (&organising, json!({"kind": "discipline", "body": {"name": "n", "text": "x", "tools": ["git"]}, "op_key": "rmf10"})),
        (&organising, json!({"kind": "discipline", "body": {"name": "n", "text": "x", "tools": [], "bogus": 1}, "op_key": "rmf11"})),
        (&organising, json!({"kind": "lesson", "body": {"text": "x", "name": "extra"}, "basis": [lesson.clone()], "op_key": "rmf12"})),
        (&organising, json!({"kind": "discipline", "body": {"name": "n", "text": "x", "requires": "resume"}, "op_key": "cap1"})),
        (&organising, json!({"kind": "discipline", "body": {"name": "n", "text": "x", "requires": ["resume", 5]}, "op_key": "cap2"})),
        (&organising, json!({"kind": "discipline", "body": {"name": "n", "text": "x", "requires": ["git", "resume", "nope"]}, "op_key": "cap3"})),
        (&organising, json!({"kind": "discipline", "body": {"name": "n", "text": "x", "requires": ["resume", "discover"]}, "op_key": "cap4"})),
        (&organising, json!({"kind": "discipline", "body": {"name": "n", "text": "x", "requires": []}, "op_key": "cap5"})),
        (&organising, json!({"kind": "discipline", "body": {"name": "n", "text": "x", "requires": 7}, "op_key": "cap6"})),
        // `reference_refusal`: Participant / Persona inputs and the `activities` rows of a Workflow.
        (&organising, json!({"kind": "workflow", "body": {"name": "w", "text": "x", "carrier": s("builder")}, "op_key": "ref1"})),
        (&organising, json!({"kind": "workflow", "body": {"name": "w", "text": "x", "carrier": s("persona")}, "op_key": "ref2"})),
        (&organising, json!({"kind": "workflow", "body": {"name": "w", "text": "x", "carrier": "ent-ffffffffffff"}, "op_key": "ref3"})),
        (&organising, json!({"kind": "workflow", "body": {"name": "w", "text": "x", "carrier": 7}, "op_key": "ref4"})),
        (&organising, json!({"kind": "workflow", "body": {"name": "w", "text": "x", "persona": s("persona")}, "op_key": "ref5"})),
        (&organising, json!({"kind": "workflow", "body": {"name": "w", "text": "x", "persona": s("builder")}, "op_key": "ref6"})),
        (&organising, json!({"kind": "workflow", "body": {"name": "w", "text": "x", "persona": c1.clone()}, "op_key": "ref7"})),
        (&organising, json!({"kind": "workflow", "body": {"name": "w", "text": "x", "activities": "go"}, "op_key": "ref8"})),
        (&organising, json!({"kind": "workflow", "body": {"name": "w", "text": "x", "activities": ["go"]}, "op_key": "ref9"})),
        (&organising, json!({"kind": "workflow", "body": {"name": "w", "text": "x", "activities": [{"key": "a", "what": "w", "zzz": 1, "aaa": 2}]}, "op_key": "ref10"})),
        (&organising, json!({"kind": "workflow", "body": {"name": "w", "text": "x", "activities": [{"key": "-a", "what": "w"}]}, "op_key": "ref11"})),
        (&organising, json!({"kind": "workflow", "body": {"name": "w", "text": "x", "activities": [{"what": "w"}]}, "op_key": "ref12"})),
        (&organising, json!({"kind": "workflow", "body": {"name": "w", "text": "x", "activities": [{"key": "a", "what": "w"}, {"key": "a", "what": "v"}]}, "op_key": "ref13"})),
        (&organising, json!({"kind": "workflow", "body": {"name": "w", "text": "x", "activities": [{"key": "a", "what": " "}]}, "op_key": "ref14"})),
        (&organising, json!({"kind": "workflow", "body": {"name": "w", "text": "x", "activities": [{"key": "a", "what": "w", "done_when": 5}]}, "op_key": "ref15"})),
        (&organising, json!({"kind": "workflow", "body": {"name": "w", "text": "x", "activities": [{"key": "a", "what": "w", "coordinates": "yes"}]}, "op_key": "ref16"})),
        (&organising, json!({"kind": "workflow", "body": {"name": "w", "text": "x", "activities": [{"key": "a", "what": "w", "authority_sensitive": null}]}, "op_key": "ref17"})),
        (&organising, json!({"kind": "workflow", "body": {"name": "w", "text": "x", "activities": [{"key": "a", "what": "w", "default_tier": "huge"}]}, "op_key": "ref18"})),
        (&organising, json!({"kind": "workflow", "body": {"name": "w", "text": "x", "activities": [{"key": "a", "what": "w", "who": {"boss": "x"}}]}, "op_key": "ref19"})),
        (&organising, json!({"kind": "workflow", "body": {"name": "w", "text": "x", "activities": [{"key": "a", "what": "w", "who": {"persona": s("builder")}}]}, "op_key": "ref20"})),
        (&organising, json!({"kind": "workflow", "body": {"name": "w", "text": "x", "activities": [{"key": "a", "what": "w", "who": {"participant": s("persona")}}]}, "op_key": "ref21"})),
        (&organising, json!({"kind": "workflow", "body": {"name": "w", "text": "x", "activities": [{"key": "a", "what": "w", "who": {"role": 3}}]}, "op_key": "ref22"})),
        (&organising, json!({"kind": "workflow", "body": {"name": "w", "text": "x", "activities": [{"key": "a", "what": "w", "disciplines": "care"}]}, "op_key": "ref23"})),
        (&organising, json!({"kind": "workflow", "body": {"name": "w", "text": "x", "activities": [{"key": "a", "what": "w", "disciplines": [s("care")]}]}, "op_key": "ref24"})),
        (&organising, json!({"kind": "workflow", "body": {"name": "w", "text": "x", "activities": [{"key": "a", "what": "w", "disciplines": [s("persona")]}]}, "op_key": "ref25"})),
        (&organising, json!({"kind": "workflow", "body": {"name": "w", "text": "x", "activities": [{"key": "a", "what": "w", "disciplines": [s("workflow")]}]}, "op_key": "ref26"})),
        (&organising, json!({"kind": "workflow", "body": {"name": "w", "text": "x", "activities": [{"key": "a", "what": "w", "disciplines": ["ent-ffffffffffff"]}]}, "op_key": "ref27"})),
        (&organising, json!({"kind": "workflow", "body": {"name": "w", "text": "x", "activities": [{"key": "a", "what": "w", "who": {"persona": s("persona"), "role": "r"}, "default_tier": "coding", "coordinates": true}]}, "op_key": "ref28"})),
        // Byte-range citations of held files (`basis_reference`): the png is 12 bytes, the note 8,
        // the third file's bytes are gone.
        (&organising, json!({"kind": "lesson", "body": {"text": "x"}, "basis": [cite(0, 12, "0:5")], "op_key": "cite1"})),
        (&organising, json!({"kind": "lesson", "body": {"text": "x"}, "basis": [cite(0, 64, "0:12")], "op_key": "cite2"})),
        (&organising, json!({"kind": "lesson", "body": {"text": "x"}, "basis": [cite(0, 12, "0:13")], "op_key": "cite3"})),
        (&organising, json!({"kind": "lesson", "body": {"text": "x"}, "basis": [cite(0, 12, "3:3")], "op_key": "cite4"})),
        (&organising, json!({"kind": "lesson", "body": {"text": "x"}, "basis": [cite(0, 12, "5:2")], "op_key": "cite5"})),
        (&organising, json!({"kind": "lesson", "body": {"text": "x"}, "basis": [format!("{}@aaaaaaaaaaaa[0:1]", ids["files"][0].as_str().unwrap())], "op_key": "cite6"})),
        (&organising, json!({"kind": "lesson", "body": {"text": "x"}, "basis": [cite(2, 12, "0:1")], "op_key": "cite7"})),
        (&organising, json!({"kind": "lesson", "body": {"text": "x"}, "basis": [cite(1, 12, "0:8")], "op_key": "cite8"})),
        (&organising, json!({"kind": "lesson", "body": {"text": "x"}, "basis": [cite(0, 12, "0:5"), cite(0, 12, "5:12"), ids["files"][1].clone(), lesson.clone()], "op_key": "cite9"})),
        (&organising, json!({"kind": "lesson", "body": {"text": "x"}, "basis": [cite(0, 12, "0:5"), cite(0, 12, "0:99")], "op_key": "cite10"})),
        (&organising, json!({"kind": "lesson", "body": {"text": "x"}, "basis": [cite(0, 12, "0:5"), cite(0, 12, "0:5")], "op_key": "cite11"})),
        // Plain `adm-` with missing bytes, unheld `adm-` byte-range cite (former forward `im3`),
        // and a range larger than u64::MAX: all refused natively in Python's exact words.
        (&organising, json!({"kind": "lesson", "body": {"text": "x"}, "basis": [ids["files"][2].clone()], "op_key": "cite12"})),
        (&organising, json!({"kind": "lesson", "body": {"text": "x"}, "basis": ["adm-000000000001@0123456789ab[0:1]"], "op_key": "cite13"})),
        (&organising, json!({"kind": "lesson", "body": {"text": "x"}, "basis": [cite(0, 12, "0:99999999999999999999999999")], "op_key": "cite14"})),
        (&organising, json!({"of": "ent-ffffffffffff", "body": {"text": "n"}, "because": "x", "op_key": "ird1"})),
        (&organising, json!({"of": lesson, "body": {"text": "n"}, "because": " ", "op_key": "ird2"})),
        (&organising, json!({"of": lesson, "body": {}, "because": "x", "op_key": "ird3"})),
        (&organising, json!({"of": lesson, "body": "text", "because": "x", "op_key": "ird4"})),
        (&organising, json!({"of": s("workflow"), "body": {"text": "n"}, "because": "x", "op_key": "ird5"})),
        (&organising, json!({"of": lesson, "body": {"text": "n"}, "because": "x", "scope": "all", "op_key": "ird6"})),
        (&organising, json!({"of": lesson, "body": {"text": "n"}, "because": "x", "replaces": [5], "op_key": "ird7"})),
        (&organising, json!({"of": lesson, "body": {"text": "n"}, "because": "x", "replaces": ["ent-ffffffffffff"], "op_key": "ird8"})),
        (&bare, json!({"of": session_lesson, "body": {}, "because": "x", "op_key": "ird9"})),
        (&bare, json!({"of": "ent-ffffffffffff", "body": {"text": "n"}, "because": "x", "op_key": "ird10"})),
    ] {
        let op = if args.get("kind").is_some() { "record_material" } else { "request_adoption" };
        step(who, op, args);
    }
    // `open_conversation`: the established Conversation, opener membership and causal act are
    // one keyed write, for both carried organising work and a hand-started session.
    let op = "open_conversation";
    step(&organising, op, json!({
        "name": " Cache follow-up ", "about": "measure the fix", "op_key": "cv1"
    }));
    let session_conversation_step =
        step(&bare, op, json!({"name": "Session follow-up", "op_key": "cv2"}));

    // `open_topic`: carried work stays in its dispatched Conversation. A session names the
    // Conversation it just opened, and that provenance is checked from its execution's acts.
    let op = "open_topic";
    step(&organising, op, json!({"name": " Measurements ", "about": "latency",
                                  "op_key": "tp1"}));
    step(&bare, op, json!({"conversation": format!("id-{session_conversation_step:04}-0"),
                            "name": "Session notes", "op_key": "tp2"}));

    // `summon_participant`: creates an established participant when new, joins them to the
    // conversation, and records the participant-summoned act. Repeat summon finds existing participant
    // case-insensitively and returns already_existed: true.
    let op = "summon_participant";
    step(&organising, op, json!({"alias": "Ada", "about": "mathematician", "op_key": "sm1"}));
    step(&organising, op, json!({"alias": "Ada", "about": "mathematician", "op_key": "sm1"}));
    step(&organising, op, json!({"alias": "@ada", "op_key": "sm2"}));
    step(&organising, op, json!({"alias": "   ", "op_key": "sm3"}));
    step(&organising, op, json!({"alias": "Bob", "conversation": "ent-ffffffffffff", "op_key": "sm4"}));
    step(&cli, op, json!({"alias": "Carol", "conversation": format!("id-{session_conversation_step:04}-0"),
                           "under": s("s_req"), "op_key": "sm5"}));
    step(&bare, op, json!({"alias": "Dave", "op_key": "sm6"}));

    // `attach_follow_up`: hands the owner's follow-up request to open work in the same Conversation.
    let op = "attach_follow_up";
    step(&plain, op, json!({"work": s("plain"), "op_key": "af1"}));
    step(&plain, op, json!({"work": "opr-nothing", "op_key": "af2"}));
    step(&deep, op, json!({"work": s("plain"), "op_key": "af3"}));
    step(&plain, op, json!({"work": s("binned"), "op_key": "af4"}));
    step(&cli, op, json!({"work": s("plain"), "op_key": "af5"}));
    step(&cli, op, json!({"work": s("plain"), "under": s("s_req"), "op_key": "af6"}));
    step(&none, op, json!({"work": s("plain"), "op_key": "af7"}));
    step(&plain, op, json!({"work": s("s_parked"), "op_key": "af8"}));
    let free_grant = grant(&s("coach"), "E-free", Some(&s("free")), &c1);
    let mut builder_on_free = free_grant.clone();
    builder_on_free["participant"] = json!(s("builder"));
    builder_on_free["instance"] = json!("E-builder-free");
    step(&builder_on_free, op, json!({"work": s("plain"), "op_key": "af_coord"}));
    step(&free_grant, op, json!({"work": s("plain"), "because": "follow-up instruction", "op_key": "af9"}));
    step(&free_grant, op, json!({"work": s("plain"), "because": "follow-up instruction", "op_key": "af9"}));
    step(&free_grant, op, json!({"work": s("plain"), "op_key": "af10"}));
    // To work whose run ended with a piece still out: the owner's word resumes it, and the door
    // is handed its dispatch; a resend is answered with the first answer and starts nothing.
    let fu = grant(&s("coach"), "E-fu-req", Some(&s("fu_req")), &c1);
    let fu_work = ids["runs"]["fuw"]["exp"].clone();
    step(&fu, op, json!({"work": fu_work, "op_key": "af_res"}));
    step(&fu, op, json!({"work": fu_work, "op_key": "af_res"}));
    // To work whose run is still going: handed over when that run ends.
    let fu2 = grant(&s("coach"), "E-fu-req2", Some(&s("fu_req2")), &c1);
    step(&fu2, op, json!({"work": ids["runs"]["ful"]["exp"], "op_key": "af_live"}));

    // `change_workflow`: changes the Workflow governing an active request on the M2 writer.
    let op = "change_workflow";
    let mut coord = grant(&s("coach"), "E-coord", Some(&s("coord_req")), &c1);
    coord["operations"] = json!(["coordinate"]);
    // Dispatched run without coordinate authority: refused
    step(&plain, op, json!({"workflow": s("workflow"), "because": "need research", "evidence": [s("finding")], "op_key": "cw1"}));
    // Dispatched run attempting to change a request it was not dispatched to carry: refused
    step(&coord, op, json!({"expectation": s("deep"), "workflow": s("workflow"), "because": "need research", "evidence": [s("finding")], "op_key": "cw2"}));
    // Dispatched run missing reason: refused
    step(&coord, op, json!({"workflow": s("workflow"), "evidence": [s("finding")], "op_key": "cw3"}));
    // Dispatched run missing evidence: refused
    step(&coord, op, json!({"workflow": s("workflow"), "because": "need research", "op_key": "cw4"}));
    // Dispatched run citing only request itself as evidence: refused
    step(&coord, op, json!({"workflow": s("workflow"), "because": "need research", "evidence": [s("coord_req")], "op_key": "cw5"}));
    // Dispatched run changing to unknown workflow: refused
    step(&coord, op, json!({"workflow": "ent-ffffffffffff", "because": "need research", "evidence": [s("finding")], "op_key": "cw6"}));
    // Session changing someone else's request: refused
    step(&cli, op, json!({"expectation": s("plain"), "workflow": s("workflow"), "because": "need research", "evidence": [s("finding")], "op_key": "cw7"}));
    // Session changing non-trunk child request: refused
    step(&cli, op, json!({"expectation": s("s_child"), "workflow": s("workflow"), "because": "need research", "evidence": [s("finding")], "op_key": "cw8"}));
    // Session changing a met request: refused
    step(&cli, op, json!({"expectation": s("s_corrected"), "workflow": s("workflow"), "because": "need research", "evidence": [s("finding")], "op_key": "cw9"}));
    // Dispatched run successful change:
    step(&coord, op, json!({"workflow": s("workflow"), "because": "switched to review workflow", "evidence": [s("finding")], "op_key": "cw10"}));
    // Replay of cw10: identical committed answer
    step(&coord, op, json!({"workflow": s("workflow"), "because": "switched to review workflow", "evidence": [s("finding")], "op_key": "cw10"}));
    // Changing again to the same workflow: refused (already governed)
    step(&coord, op, json!({"workflow": s("workflow"), "because": "switched to review workflow", "evidence": [s("finding")], "op_key": "cw11"}));
    // Session successful change:
    step(&cli, op, json!({"expectation": s("s_req"), "workflow": s("workflow"), "because": "learned from finding", "evidence": [s("finding")], "op_key": "cw12"}));
    // Session replay:
    step(&cli, op, json!({"expectation": s("s_req"), "workflow": s("workflow"), "because": "learned from finding", "evidence": [s("finding")], "op_key": "cw12"}));

    // `anchor`: creates or resolves an anchor in a Turn.
    let op = "anchor";
    let bp = s("block_post");
    let v_step = step(&plain, op, json!({"version": bp, "type": "version", "op_key": "an1"}));
    // Replay of an1: identical answer with replayed: true
    step(&plain, op, json!({"version": bp, "type": "version", "op_key": "an1"}));
    // Anchor whole version again with different key: returns created: false, same anchor
    step(&plain, op, json!({"version": bp, "type": "version", "op_key": "an2"}));
    // Anchor nonexistent version: refused
    step(&plain, op, json!({"version": "ent-ffffffffffff", "type": "version", "op_key": "an_none"}));
    // Anchor non-contribution entry: refused
    step(&plain, op, json!({"version": s("workflow"), "type": "version", "op_key": "an_not_turn"}));
    // Anchor reserved type: refused
    step(&plain, op, json!({"version": bp, "type": "region", "op_key": "an_res"}));
    // Anchor invalid type: refused
    step(&plain, op, json!({"version": bp, "type": "invalid", "op_key": "an_inv"}));
    // Anchor text-range:
    step(&plain, op, json!({"version": bp, "type": "text-range", "part": 0, "start": 0, "end": 4, "unit": "codepoint", "expected_excerpt": "Fill", "op_key": "an3"}));
    // Replay of an3: identical answer with replayed: true
    step(&plain, op, json!({"version": bp, "type": "text-range", "part": 0, "start": 0, "end": 4, "unit": "codepoint", "expected_excerpt": "Fill", "op_key": "an3"}));
    // Anchor text-range again with different key: returns created: false, same anchor
    step(&plain, op, json!({"version": bp, "type": "text-range", "part": 0, "start": 0, "end": 4, "unit": "codepoint", "expected_excerpt": "Fill", "op_key": "an4"}));
    // Anchor text-range with wrong excerpt: refused
    step(&plain, op, json!({"version": bp, "type": "text-range", "part": 0, "start": 0, "end": 4, "unit": "codepoint", "expected_excerpt": "Wrong", "op_key": "an_bad_ex"}));
    // Anchor text-range with invalid part: refused
    step(&plain, op, json!({"version": bp, "type": "text-range", "part": 99, "start": 0, "end": 4, "unit": "codepoint", "op_key": "an_bad_part"}));
    // Anchor text-range with invalid bounds (start >= end): refused
    step(&plain, op, json!({"version": bp, "type": "text-range", "part": 0, "start": 10, "end": 5, "unit": "codepoint", "op_key": "an_bad_bounds"}));
    // Anchor text-range with invalid unit: refused
    step(&plain, op, json!({"version": bp, "type": "text-range", "part": 0, "start": 0, "end": 4, "unit": "invalid", "op_key": "an_bad_unit"}));
    // Anchor text-range with utf16 unit:
    step(&plain, op, json!({"version": bp, "type": "text-range", "part": 0, "start": 0, "end": 4, "unit": "utf16", "expected_excerpt": "Fill", "op_key": "an_utf16"}));
    // Anchor text-range that says no excerpt: refused, as the excerpt seen must match.
    step(&plain, op, json!({"version": bp, "type": "text-range", "part": 0, "start": 0, "end": 4, "unit": "codepoint", "op_key": "an_no_ex"}));
    // A range outside the part, and one that starts before it: refused with the range.
    step(&plain, op, json!({"version": bp, "type": "text-range", "part": 0, "start": -1, "end": 4, "unit": "codepoint", "expected_excerpt": "Fill", "op_key": "an_before"}));
    step(&plain, op, json!({"version": bp, "type": "text-range", "part": 0, "start": 0, "end": 100000, "unit": "utf16", "expected_excerpt": "Fill", "op_key": "an_past"}));
    // Session anchoring in conversation it didn't open: refused
    step(&cli, op, json!({"version": bp, "type": "version", "op_key": "an_session_refused"}));

    // `react`: reacts to an anchor with a short token, optionally superseding an earlier reaction.
    let op = "react";
    let anchor_id = format!("id-{v_step:04}-0");
    let r1_step = step(&plain, op, json!({"anchor": anchor_id, "token": "+1", "op_key": "re1"}));
    // Replay of re1:
    step(&plain, op, json!({"anchor": anchor_id, "token": "+1", "op_key": "re1"}));
    // React to nonexistent anchor: refused
    step(&plain, op, json!({"anchor": "ent-ffffffffffff", "token": "+1", "op_key": "re_none"}));
    // React with empty token: refused
    step(&plain, op, json!({"anchor": anchor_id, "token": "   ", "op_key": "re_empty"}));
    // React with newline in token: refused
    step(&plain, op, json!({"anchor": anchor_id, "token": "a\nb", "op_key": "re_nl"}));
    // React with token too long: refused
    step(&plain, op, json!({"anchor": anchor_id, "token": "x".repeat(33), "op_key": "re_long"}));
    // Change reaction (supersedes re1):
    let r1_id = format!("id-{r1_step:04}-0");
    step(&plain, op, json!({"anchor": anchor_id, "token": "rocket", "changes": r1_id, "because": "upgraded", "op_key": "re2"}));
    // Changing already changed reaction: refused
    step(&plain, op, json!({"anchor": anchor_id, "token": "eyes", "changes": r1_id, "op_key": "re_already_changed"}));
    // Changing something that is no reaction, or nothing the record holds: refused.
    step(&plain, op, json!({"anchor": anchor_id, "token": "eyes", "changes": anchor_id, "op_key": "re_not_reaction"}));
    step(&plain, op, json!({"anchor": anchor_id, "token": "eyes", "changes": "ent-ffffffffffff", "op_key": "re_no_such"}));
    // Another actor reacting to the same anchor:
    let other_react = grant(&s("coach"), "E-other-react", Some(&s("plain")), &c1);
    let r3_step = step(&other_react, op, json!({"anchor": anchor_id, "token": "heart", "op_key": "re3"}));
    // Actor attempting to change someone else's reaction: refused
    let r3_id = format!("id-{r3_step:04}-0");
    step(&plain, op, json!({"anchor": anchor_id, "token": "eyes", "changes": r3_id, "op_key": "re_someone_else"}));
    // Session reacting in conversation it didn't open: refused
    step(&cli, op, json!({"anchor": anchor_id, "token": "+1", "op_key": "re_session_refused"}));

    // `deep_dive`: opens a fresh child Conversation from an anchor with initial Turn and causal acts.
    let op = "deep_dive";
    let _dd1_step = step(&organising, op, json!({"anchor": anchor_id, "why": "investigate edge case", "op_key": "dd1"}));
    // Replay of dd1:
    step(&organising, op, json!({"anchor": anchor_id, "why": "investigate edge case", "op_key": "dd1"}));
    // Custom name:
    step(&organising, op, json!({"anchor": anchor_id, "why": "check memory leak", "name": "Custom Deep Dive", "op_key": "dd2"}));
    // Long reason (>60 chars) uses ellipsis truncation:
    step(&organising, op, json!({
        "anchor": anchor_id,
        "why": "this is a very long reason for a deep dive that exceeds sixty characters easily",
        "op_key": "dd3"
    }));
    // Nonexistent anchor: refused
    step(&organising, op, json!({"anchor": "ent-ffffffffffff", "why": "missing", "op_key": "dd_none"}));
    // Empty why: refused
    step(&organising, op, json!({"anchor": anchor_id, "why": "   ", "op_key": "dd_empty_why"}));
    // Missing why: refused
    step(&organising, op, json!({"anchor": anchor_id, "op_key": "dd_no_why"}));
    // Non-anchor entry: refused
    step(&organising, op, json!({"anchor": s("workflow"), "why": "not an anchor", "op_key": "dd_not_anchor"}));
    // Session deep dive in conversation it didn't open: refused
    step(&cli, op, json!({"anchor": anchor_id, "why": "session dive", "op_key": "dd_session_refused"}));

    // `record_request` by a hand-started session: a request of its own, with everything it may
    // say; under one it recorded (the owner's permission inherited, never widened), under another
    // session's, and refused under the owner's stop, another's work, or nothing.
    let op = "record_request";
    let req = |text: &str, key: &str| json!({"conversation": c1, "text": text, "op_key": key});
    step(&cli, op, req("  tidy the cache  ", "q1"));
    step(&cli, op, req("  tidy the cache  ", "q1"));
    step(&bare, op, json!({"conversation": c1, "text": "everything said",
        "requester_note": " from the chat ", "repository": " Mentis ", "branch": "rust-m3",
        "runtime": " claude ", "persona": s("persona"), "workflow": s("workflow"),
        "authorized_by": {"source": "owner-in-chat", "note": " go "},
        "follow_up": {"depth": 2, "extra": true}, "op_key": "q2"}));
    step(&cli, op, json!({"conversation": c1, "text": "by request",
        "authorized_by": {"source": "request", "request": s("plain")},
        "follow_up": "unrestricted", "op_key": "q3"}));
    step(&cli, op, json!({"conversation": c1, "text": "said nobody",
        "authorized_by": {"source": "none"}, "follow_up": "ask", "op_key": "q4"}));
    let mut under = req("under", "q5");
    under["parent"] = json!(s("s_req"));
    step(&cli, op, under.clone());
    under["op_key"] = json!("q6");
    under["follow_up"] = json!("unrestricted");
    step(&cli, op, under.clone());
    under["op_key"] = json!("q7");
    under["follow_up"] = json!({"depth": 1});
    step(&cli, op, under.clone());
    under["op_key"] = json!("q8");
    under["follow_up"] = Value::Null;
    step(&cli, op, under);
    for (key, parent) in [
        ("q9", s("s_other")),
        ("q10", s("s_parked")),
        ("q11", s("s_retried")),
        ("q12", s("s_under_parked")),
        ("q13", s("plain")),
        ("q14", "opr-ffffffffffff".to_owned()),
        ("q15", s("c1")),
    ] {
        let mut r = req("under another", key);
        r["parent"] = json!(parent);
        step(&cli, op, r);
    }
    step(&cli, op, json!({"text": "nowhere", "op_key": "q16"}));
    step(&cli, op, json!({"conversation": s("plain"), "text": "not one", "op_key": "q17"}));
    step(&cli, op, req("   ", "q18"));
    step(&cli, op, json!({"conversation": c1, "text": "x", "authorized_by": 5, "op_key": "q19"}));
    for (k, v) in [
        ("q20", json!({"depth": 0})),
        ("q21", json!({"depth": true})),
        ("q22", json!("sometimes")),
        ("q23", json!({"depth": 1.0})),
    ] {
        let mut r = req("x", k);
        r["follow_up"] = v;
        step(&cli, op, r);
    }
    for (k, field, v) in [
        ("q24", "persona", s("workflow")),
        ("q25", "persona", s("draft")),
        ("q26", "workflow", s("persona")),
    ] {
        let mut r = req("x", k);
        r[field] = json!(v);
        step(&cli, op, r);
    }
    let mut r = req("x", "q27");
    r["under"] = json!(s("s_req"));
    step(&cli, op, r);
    step(&bare, op, json!({"conversation": c1, "text": "unkeyed request"}));
    // What was transitional: a Conversation in Trash (409, `ensure_writable`'s words), a later
    // version of one (400, `version_refusal`'s), and values that aren't text, spelled by `str()`.
    step(&cli, op, json!({"conversation": s("c2"), "text": "binned", "op_key": "q28"}));
    step(&cli, op, json!({"conversation": s("renamed"), "text": "a version", "op_key": "q29"}));
    step(&cli, op, json!({"conversation": c1, "text": ["a", "list", 7, 1.5, null, true,
        {"k": "v"}], "requester_note": 1e16, "repository": -0.5, "branch": 12345678901234567890u64,
        "runtime": {"name": "x"}, "op_key": "q30"}));
    step(&cli, op, json!({"conversation": 5, "text": "x", "op_key": "q31"}));

    // `take_up` by a hand-started session: what the owner's permission or choice covers, under a
    // request the session carries (recorded, taken up, or granted by the owner); refused for what
    // the owner dismissed, deferred, is deciding or stopped, and for work of another line.
    let op = "take_up";
    let take = |picked: &str, under: &str, key: &str| {
        json!({"expectation": s(picked), "under": s(under), "op_key": key})
    };
    step(&cli, op, take("t_free", "s_req", "u1"));
    step(&cli, op, take("t_free", "s_req", "u1"));
    step(&cli, op, take("t_deeper", "t_free", "u2"));
    step(&cli, op, take("t_chosen", "plain", "u3"));
    let mut why = take("t_pursued", "s_req", "u4");
    why["because"] = json!("the owner chose it after all");
    step(&cli, op, why);
    step(&cli, op, take("t_governed", "s_req", "u5"));
    for (i, picked) in [
        "t_ask", "t_dismissed", "t_awaiting", "t_deferred", "t_withdrawn", "t_carried",
        "t_parked", "t_elsewhere", "s_other", "t_free",
    ]
    .into_iter()
    .enumerate()
    {
        step(&cli, op, take(picked, "s_req", &format!("u{}", 10 + i)));
    }
    step(&cli, op, take("t_free", "s_parked", "u30"));
    step(&cli, op, take("t_free", "deep", "u31"));
    step(&cli, op, json!({"expectation": s("t_free"), "op_key": "u32"}));
    step(&cli, op, json!({"expectation": "opr-ffffffffffff", "under": s("s_req"), "op_key": "u33"}));
    step(&cli, op, json!({"under": s("s_req"), "op_key": "u34"}));
    step(&bare, op, json!({"expectation": s("t_ask"), "under": s("s_other")}));

    // `request_input`: the carried work waits on a block's set, named or found from its post;
    // refused for somebody's own set, what isn't a set or a post, and no carried request.
    let op = "request_input";
    let unrestricted = grant(&s("coach"), "E-free", Some(&s("free")), &c1);
    let cutover = json!({"set": s("cutover"), "op_key": "w1"});
    step(&plain, op, cutover.clone());
    step(&plain, op, cutover);
    step(&deep, op, json!({"post": s("block_post"), "block": " cutover ", "part": null,
                            "because": "the window only you know", "op_key": "w2"}));
    step(&unrestricted, op, json!({"set": s("each"), "op_key": "w3"}));
    step(&unrestricted, op, json!({"set": s("plain"), "op_key": "w4"}));
    step(&unrestricted, op, json!({"post": s("block_post"), "op_key": "w5"}));
    step(&unrestricted, op, json!({"post": "ent-ffffffffffff", "block": "x", "op_key": "w6"}));
    step(&none, op, json!({"set": s("cutover"), "op_key": "w7"}));
    step(&unrestricted, op, json!({"set": s("cutover"), "under": "opr-x", "op_key": "w8"}));
    // A wait it already holds, unanswered, is answered again with nothing written; one the owner
    // answered (selfish's) is not, so a new one is recorded. A block with no set has one opened,
    // its rules checked; then found by the next. Refused in `open_set`'s words.
    step(&plain, op, json!({"set": s("cutover"), "op_key": "w9"}));
    step(&plain, op, json!({"post": s("block_post"), "block": "later", "op_key": "w10"}));
    step(&deep, op, json!({"post": s("block_post"), "block": "later", "op_key": "w11"}));
    step(&plain, op, json!({"post": s("block_post"), "block": "nosuch", "op_key": "w12"}));
    step(&plain, op, json!({"post": s("block_post"), "block": "cutover", "part": 5, "op_key": "w13"}));
    step(&plain, op, json!({"post": s("block_post"), "block": "cutover", "part": "0", "op_key": "w14"}));
    step(&unrestricted, op, json!({"set": s("cutover"), "because": 7, "op_key": "w15"}));
    step(&selfish, op, json!({"set": s("cutover"), "op_key": "w16"}));
    step(&plain, op, json!({"post": s("block_post"), "block": "cutover", "part": 0.0, "op_key": "w17"}));
    step(&widened, op, json!({"set": s("cutover")}));

    // `record_outcome` by a hand-started session: its claim reconciled met where nothing holds it,
    // remaining work under a trunk still open, refused for a session that neither recorded nor
    // carries the work, what the learning hook rules out; refused in Python's words.
    let op = "record_outcome";
    let other = json!({"participant": ids["other_session"], "instance": "S-77777777-gggg",
                       "runtime": "codex", "scope": "manual-session", "operations": null,
                       "expectation": null, "conversation": null, "host": null, "delivered": []});
    let close = |exp: &str, key: &str| {
        json!({"expectation": s(exp), "result": "done", "outcome": "Closed it.", "op_key": key})
    };
    let first = json!({"expectation": s("s_close"), "result": "done",
        "outcome": "  Closed it:\tthe cache   is warm.  ",
        "references": [{"ref": s("plain"), "text": "the request"}, "a plain note",
                       {"y": [2], "x": 1}, {"ref": "opr-NOT-HEX"}],
        "runtimes": [" claude ", "", "codex"], "owner_wait": "  the owner's merge  ",
        "replies_to": "", "op_key": "o1"});
    step(&cli, op, first.clone());
    step(&cli, op, first);
    step(&cli, op, close("s_close", "o1"));
    let mut left = close("s_child", "o2");
    left["remaining"] = json!(["warm the cache", {"work": "measure it",
        "because": "  numbers first ", "repository": "Mentis", "branch": ""}]);
    step(&cli, op, left);
    step(&cli, op, close("s_corrected", "o3"));
    step(&cli, op, close("s_changed", "o4"));
    step(&other, op, close("s_req", "o5"));
    step(&cli, op, close("s_other", "o6"));
    let mut named = close("s_named", "o7");
    named["outcome"] = json!(format!("Followed {} throughout \u{2014} done.", s("workflow")));
    step(&cli, op, named);
    for (key, exp) in [("o10", s("deep")), ("o11", "opr-ffffffffffff".to_owned()), ("o12", s("c1"))] {
        step(&cli, op, json!({"expectation": exp, "result": "done", "outcome": "x", "op_key": key}));
    }
    let mut bad = close("s_close", "o13");
    bad["result"] = json!("maybe");
    step(&cli, op, bad);
    let mut bad = close("s_close", "o14");
    bad["outcome"] = json!("   ");
    step(&cli, op, bad);
    let mut stopped = close("s_parked", "o15");
    stopped["remaining"] = json!(["more"]);
    step(&cli, op, stopped);
    let mut empty = close("s_close", "o16");
    empty["remaining"] = json!(["ok", "  "]);
    step(&cli, op, empty);
    let mut under = close("s_close", "o17");
    under["under"] = json!(s("s_req"));
    step(&cli, op, under);
    step(&bare, op, json!({"expectation": s("s_close"), "result": "done", "outcome": "again"}));

    // `arm_detached`: the run's carrier arms a detached helper from its own promise post, within
    // the thread of the request armed; what is refused is refused in Python's words, the listing
    // of where a run may place its posts included.
    let op = "arm_detached";
    let arm = &ids["arm"];
    let a = |k: &str| arm[k].as_str().unwrap().to_owned();
    let r1 = answering(ids, "r1");
    let armed = |post: &str, key: &str| {
        json!({"what": "  deploy watcher
", "result_location": " /tmp/deploy.log ",
               "arming_post": post, "op_key": key})
    };
    let mut first = armed(&a("promise"), "ad1");
    first["pid"] = json!(4242);
    step(&r1, op, first.clone());
    // A resend answers the same arm without its token; the key for another call is refused.
    step(&r1, op, first);
    step(&r1, op, armed(&a("promise"), "ad1"));
    // A shorter wait, a fractional one, and a server that says no address.
    let mut short = armed(&a("promise"), "ad2");
    short["expires_in"] = json!(60);
    step(&r1, op, short);
    let mut part = armed(&a("promise"), "ad3");
    part["expires_in"] = json!(1.5);
    part["pid"] = Value::Null;
    step(&r1, op, part);
    step(&r1, op, armed(&a("promise"), "ad_noaddr"));
    let mut most = armed(&a("promise"), "ad4");
    most["expires_in"] = json!(21600);
    // Another execution of the same request: no run of its own armed it.
    let mut other_run = r1.clone();
    other_run["instance"] = json!("E-unstarted");
    step(&other_run, op, most);
    for (n, (field, value)) in [
        ("what", json!("   ")),
        ("what", json!(7)),
        ("result_location", Value::Null),
        ("pid", json!(0)),
        ("pid", json!(-3)),
        ("pid", json!(true)),
        ("pid", json!("12")),
        ("pid", json!(1.5)),
        ("expires_in", json!(0)),
        ("expires_in", json!(-1)),
        ("expires_in", json!(21601)),
        ("expires_in", json!(21600.5)),
        ("expires_in", json!(true)),
        ("expires_in", json!("60")),
        ("arming_post", Value::Null),
        ("arming_post", json!(7)),
        ("arming_post", json!("ent-ffffffffffff")),
        ("arming_post", json!(s("workflow"))),
        ("arming_post", ids["runs"]["r1"]["turn"].clone()),
        ("arming_post", json!(a("elsewhere"))),
    ]
    .into_iter()
    .enumerate()
    {
        let mut args = armed(&a("promise"), &format!("ad_bad{n}"));
        args[field] = value;
        step(&r1, op, args);
    }
    // Nobody's request, another's, and no request at all.
    let mut intruder = r1.clone();
    intruder["participant"] = json!(s("builder"));
    step(&intruder, op, armed(&a("promise"), "ad_other"));
    step(&none, op, armed(&a("promise"), "ad_none"));
    // Within the work: a post answering the request, one replying to work delegated under it,
    // and one the request's recorded lineage reaches.
    step(&answering(ids, "r3"), op, armed(&a("answered"), "ad5"));
    step(&answering(ids, "r2"), op, armed(&a("delegated"), "ad6"));
    let lineage = grant(&s("coach"), "E-named", Some(&a("named_req")), &c1);
    step(&lineage, op, armed(&a("named_post"), "ad7"));
    // Outside it, with the listing of where the run may place its posts.
    step(&r1, op, armed(&a("stray"), "ad_stray"));
    step(&r1, op, armed(&a("delegated"), "ad_sibling"));
    step(&narrowed, op, armed(&a("follow_reply"), "ad_follow"));
    step(&lineage, op, armed(&a("stray"), "ad_stray_named"));
    step(&answering(ids, "r2"), op, armed(&a("stray"), "ad_stray_delegator"));
    // An arm's own post is part of the work from then on; a met request arms nothing.
    step(&r1, op, armed(&a("promise"), "ad8"));
    let met = grant(&s("coach"), "E-met", Some(&a("met_req")), &c1);
    step(&met, op, armed(&a("met_post"), "ad_met"));

    // Placement (`_refuse_answer_placement`): an answer goes under the request's own post; any
    // other post named is refused in words that say where it may go, listed from the thread.
    let placed = answering(ids, "p1");
    let op = "respond";
    for (n, (key, named)) in [
        ("reply_to", json!(a("stray"))),
        ("replies_to", json!(a("placed_inside"))),
        ("in_reply_to", json!(7)),
        ("reply_turn", json!(["a", 2])),
        ("replies_to", json!("ent-ffffffffffff")),
        ("reply_to", json!(false)),
        ("replies_to", json!(a("elsewhere"))),
    ]
    .into_iter()
    .enumerate()
    {
        let mut args = json!({"text": "here is the answer", "op_key": format!("pl{n}")});
        args[key] = named;
        step(&placed, op, args);
    }
    // Naming the request's own post is what happens anyway, and is accepted.
    step(&placed, op, json!({"text": "under its own post", "op_key": "pl_own",
                             "replies_to": ids["runs"]["p1"]["turn"], "reply_to": ""}));
    step(&cli, "record_outcome", json!({"expectation": s("s_close"), "result": "partial",
        "outcome": "half", "replies_to": a("stray"), "op_key": "pl_session"}));
    // An outcome of the carried work is recorded against posts of that work's thread
    // (`_outcome_misplaced`), in its Conversation and no other.
    let op = "record_material";
    let mut placed_material = answering(ids, "p2");
    placed_material["scope"] = json!("worker");
    placed_material["operations"] = json!([]);
    let told = |of: &str, place: &str, basis: Value, key: &str| {
        json!({"kind": "outcome", "body": {"text": "it held", "result": "held", "attempted": true},
               "outcome_of": of, "in_context": place, "basis": basis, "op_key": key})
    };
    step(&placed_material, op, told(&a("stray"), &c1, json!([]), "om1"));
    step(&placed_material, op, told(&c1, &s("c3"), json!([]), "om2"));
    step(&placed_material, op, told(&a("p2_inside"), &c1, json!([a("stray")]), "om3"));
    step(&placed_material, op, told(&a("p2_inside"), &c1, json!([s("c3")]), "om4"));
    let mut proposing = answering(ids, "p2");
    proposing["operations"] = json!(["propose_material"]);
    step(&proposing, "propose_material", told(&a("stray"), &c1, json!([]), "om5"));
    step(&placed_material, op, told(&a("p2_inside"), &c1, json!([a("p2_inside")]), "om6"));
    // `under` names carried work only for a hand-started session, and only where it is taken.
    for (n, (who, op)) in [
        (&plain, "record_material"),
        (&plain, "challenge"),
        (&organising, "open_topic"),
        (&plain, "record_discovered_work"),
        (&cli, "record_material"),
        (&cli, "challenge"),
        (&cli, "record_outcome"),
        (&cli, "open_conversation"),
        (&cli, "anchor"),
    ]
    .into_iter()
    .enumerate()
    {
        step(who, op, json!({"under": s("s_req"), "name": "n", "text": "t", "work": "w",
                             "op_key": format!("un{n}")}));
    }

    // The outcome that finishes a trunk with findings left offers them to the owner, once, and
    // answers with the offer's own act; a resend and a later outcome are answered with it.
    step(&cli, "record_outcome", close("s_req", "of1"));
    step(&cli, "record_outcome", close("s_req", "of1"));
    step(&cli, "record_outcome", close("s_req", "of2"));

    // A challenge records its own established objection note and evidence on the dispute. It
    // changes no standing and revokes nothing. These go late, so that the outcomes above are
    // read beside no open challenge.
    let op = "challenge";
    let disputed = json!({"target": ids["runs"]["r1"]["turn"],
                          "because": "  measurements disagree  ",
                          "evidence": [ids["runs"]["r1"]["turn"], s("persona"),
                                       ids["runs"]["r1"]["turn"]], "op_key": "g1"});
    let challenge_step = step(&material, op, disputed.clone());
    step(&material, op, disputed);
    // A challenge to a post governs nothing, whoever's work it is: the outcome stays native, and
    // the learning hook rules it as Python does.
    step(&cli, "record_outcome", close("s_retried", "ch1"));
    step(&material, op, json!({"target": c1, "because": "different", "op_key": "g1"}));
    step(&bare, op, json!({"target": c1, "because": "session objection",
                           "op_key": "g2"}));
    let op = "withdraw_challenge";
    step(&material, op, json!({"dispute": format!("id-{challenge_step:04}-2"),
                               "because": "  the new run agrees  ", "op_key": "g3"}));
    // The ladder's own diagnostics, said natively as a validation refusal (nothing written).
    for (who, op, args) in [
        (&material, "challenge", json!({"because": "x", "op_key": "ig2"})),
        (&material, "challenge", json!({"target": "ent-ffffffffffff", "because": "x", "op_key": "ig1"})),
        (&material, "challenge", json!({"target": s("workflow"), "because": "x", "evidence": [5], "op_key": "ig3"})),
        (&material, "challenge", json!({"target": s("workflow"), "because": "x", "evidence": "one", "op_key": "ig3b"})),
        (&material, "challenge", json!({"target": s("workflow"), "because": "x", "evidence": ["ent-ffffffffffff"], "op_key": "ig3c"})),
        (&material, "challenge", json!({"target": s("workflow"), "because": "   ", "op_key": "ig4"})),
        (&material, "challenge", json!({"target": s("workflow"), "op_key": "ig4b"})),
        (&material, "withdraw_challenge", json!({"dispute": "", "because": "x", "op_key": "ig5"})),
        (&material, "withdraw_challenge", json!({"dispute": "ent-ffffffffffff", "because": "x", "op_key": "ig5b"})),
        (&material, "withdraw_challenge", json!({"dispute": s("workflow"), "because": "x", "op_key": "ig6"})),
        (&material, "withdraw_challenge", json!({"dispute": s("doubt"), "because": "x", "op_key": "ig7"})),
        (&material, "withdraw_challenge", json!({"dispute": s("doubt"), "because": " ", "op_key": "ig8"})),
    ] {
        step(who, op, args);
    }
    // `regarding` (`check_regarding`, `link_regarding`): neutral links from the new record to
    // what it regards, the Relation defined on its first use; checked before anything is written.
    let run_act = ids["runs"]["r1"]["run"].clone();
    let turn_ref = ids["runs"]["r1"]["turn"].clone();
    let many: Vec<String> = (0..21).map(|n| format!("ent-{n:012}")).collect();
    for (n, regarding) in [
        json!([s("plain"), turn_ref.clone(), s("plain"), "  ", c1.clone()]),
        json!(s("reviewed_claim")),
        json!([run_act.clone()]),
        json!([s("plain"), "ent-ffffffffffff"]),
        json!(["opr-ffffffffffff"]),
        json!([5]),
        json!(many.clone()),
        json!([]),
        json!(null),
    ]
    .into_iter()
    .enumerate()
    {
        step(&plain, "record_discovered_work", json!({"work": format!("later finding {n}"),
            "regarding": regarding.clone(), "op_key": format!("rg{n}")}));
        step(&material, "record_material", json!({"kind": "note",
            "body": {"text": format!("noted {n}")}, "regarding": regarding.clone(),
            "op_key": format!("rgm{n}")}));
        step(&cli, "contribute", json!({"kind": "observation", "text": format!("seen {n}"),
            "regarding": regarding, "op_key": format!("rgc{n}")}));
    }
    step(&cli, "contribute", json!({"kind": "proposed-work", "text": "follow it up",
        "evidence": ["the log"], "regarding": [s("plain"), turn_ref.clone()],
        "authorized_by": {"source": "owner-in-chat"}, "op_key": "rgp"}));
    step(&cli, "contribute", json!({"kind": "finding", "text": "it recurs",
        "regarding": s("plain"), "op_key": "rgf"}));
    step(&organising, "propose_material", json!({"kind": "note", "body": {"text": "variance"},
        "regarding": [turn_ref.clone()], "op_key": "rgpm"}));
    step(&material, "challenge", json!({"target": s("persona"), "because": "seen otherwise",
        "regarding": [run_act], "op_key": "rgd0"}));
    step(&material, "challenge", json!({"target": s("persona"), "because": "seen otherwise",
        "regarding": [s("plain"), turn_ref], "op_key": "rgd1"}));
    // A choice written into a reply instead of asked (`prose_decisions`): asked of the owner as
    // one decision form on the reply, once; a run that asked its own gets no other and no
    // warning; work an agent asked for gets the warning only.
    let written = "Which should I do?\n\n- Keep the cache\n- Drop it";
    let pc = |key: &str| answering(ids, key);
    let first = json!({"text": written, "op_key": "pc1"});
    step(&pc("pc1"), "respond", first.clone());
    step(&pc("pc1"), "respond", first);
    step(&pc("pc2"), "respond", json!({"op_key": "pc2",
        "text": "Pick one:\n\n- A) one\n- B) two\n\nShall I go on with the first?"}));
    step(&pc("pc3"), "respond",
         json!({"text": "All set.\n\nShould I merge it now?", "op_key": "pc3"}));
    step(&pc("pc4"), "respond", json!({"text": "Done.\n\nShould I merge it now?",
        "fulfils": true, "op_key": "pc4"}));
    step(&pc("pc5"), "request_decision", one_choice("pc5a"));
    step(&pc("pc5"), "respond", json!({"text": written, "op_key": "pc5"}));
    step(&pc("pca"), "respond", json!({"text": written, "op_key": "pca"}));
    step(&pc("pc6"), "respond", json!({"op_key": "pc6",
        "text": "Done:\n\n- warmed\n- measured\n\n```checklist\n- [ ] a\n- [ ] b\n```"}));
    // A run whose identity doesn't hold (no run, another run's start, no act at all): Python's
    // identity refusal, nothing written.
    for (n, run) in [Value::Null, ids["runs"]["pc2"]["run"].clone(), json!("opr-ffffffffffff")]
        .into_iter()
        .enumerate()
    {
        let mut unrun = pc("pc6");
        unrun["run"] = run;
        step(&unrun, "respond", json!({"text": "who am I", "op_key": format!("rid{n}")}));
    }
    // A reply of several text parts (`respond(parts=)`): written as given; each part checked for
    // rendering on its own, its problems saying their part; a claim read from the last part only,
    // its block replaced there with the part's other keys kept where they stand; a choice written
    // in any part asked as one form, a reply whose last part asks leave asked too.
    let tp = |text: &str| json!({"type": "text", "text": text});
    let mp = |key: &str, parts: Value| json!({"parts": parts, "op_key": key});
    step(&pc("mp1"), "respond", mp("mp1", json!([tp("First part."), tp("Second part.")])));
    step(&pc("mp1"), "respond", mp("mp1", json!([tp("First part."), tp("Second part.")])));
    step(&pc("mp2"), "respond", mp("mp2", json!([tp("Before."),
        tp("```mermaid\nnot a diagram\n```"), tp("After.")])));
    step(&pc("mp3"), "respond", mp("mp3", json!([tp("Built it."),
        {"text": "All parts in.\n\n```outcome\nresult: met\nsummary: built\n```",
         "type": "text", "lang": "en"}])));
    step(&pc("mp4"), "respond", mp("mp4", json!([tp(written),
        tp("Either way I will report back.")])));
    step(&pc("mp5"), "respond", mp("mp5", json!([tp("Done."), tp("Should I merge it now?")])));
    step(&pc("mp6"), "respond", mp("mp6", json!([tp("```mermaid\nnot a diagram\n```"),
        tp(written)])));
    // Non-text content part kinds (`topic`, `conversation`, `acquired`, non-`adm-` `file`, and
    // `text` carrying `ref`): stored natively, with `adm-` reachability checked on any part kind.
    let files = ids["files"].as_array().unwrap().clone();
    step(&pc("mp7"), "respond", mp("mp7", json!([
        tp("See "),
        {"type": "topic", "ref": s("t_a"), "text": "#Caching"},
        {"type": "conversation", "ref": c1, "text": "@Main"},
        {"type": "file", "name": "notes.txt"},
        {"type": "text", "text": " done.", "ref": null}
    ])));
    step(&pc("mp8"), "respond", mp("mp8", json!([
        tp("From source "),
        {"type": "acquired", "ref": files[1], "text": "notes.md"}
    ])));
    step(&pc("mp9"), "respond", mp("mp9", json!([
        tp("Unreachable source "),
        {"type": "acquired", "ref": "adm-000000000000", "text": "missing"}
    ])));
    step(&pc("mp10"), "respond", mp("mp10", json!([
        {"type": "text", "text": "Unreachable on text", "ref": "adm-000000000000"}
    ])));
    // AN ANCHORED ANSWER (`anchors.check_parts`): one anchor part naming a passage of the
    // request's own Turn, with words or alone, claimed in its last text part or by `fulfils`;
    // refused for an anchor in another Turn, two anchor parts, and an anchor the record lacks.
    let anchor = |key: &str| json!({"type": "anchor", "ref": ids["anchors"][key]});
    step(&pc("an1"), "respond", mp("an1", json!([anchor("an1"), tp("That passage: done.")])));
    step(&pc("an1"), "respond", mp("an1", json!([anchor("an1"), tp("That passage: done.")])));
    step(&pc("an2"), "respond", mp("an2", json!([anchor("an2")])));
    step(&pc("an3"), "respond", mp("an3", json!([anchor("an1"), tp("the wrong Turn")])));
    step(&pc("an4"), "respond", mp("an4", json!([anchor("an4"), anchor("an4"), tp("twice")])));
    step(&pc("an5"), "respond", mp("an5", json!([{"type": "anchor", "ref": "ent-000000000000"},
        tp("nothing there")])));
    step(&pc("an6"), "respond", mp("an6", json!([anchor("an6"),
        tp("Done.\n\n```outcome\nresult: met\n```")])));
    let mut by_fulfils = mp("an7", json!([tp("All of it."), anchor("an7")]));
    by_fulfils["fulfils"] = json!(true);
    step(&pc("an7"), "respond", by_fulfils);
    step(&pc("an8"), "respond", mp("an8", json!([{"type": "anchor"}, tp("no ref")])));
    // The request's Turn was deleted, and a part naming what isn't an anchor.
    step(&pc("an9"), "respond", mp("an9", json!([anchor("an9"), tp("late")])));
    let mut not_one = mp("an9", json!([{"type": "anchor", "ref": ids["runs"]["an9"]["turn"]},
        tp("a Turn")]));
    not_one["op_key"] = json!("an9b");
    step(&pc("an9"), "respond", not_one);
    // AN OBJECT REFERENCE A REPLY CARRIES (`objectref.refusal`): refused for a shape it lacks, a
    // field it adds, a post the record does not hold, and something that is not a post.
    let about = json!({"kind": "table", "title": "Totals"});
    let object = |extra: Value| {
        let mut part = json!({"type": "object", "ref": "ent-000000000000", "key": "t1",
            "exact": "exact:ent-000000000000:1:t1", "text": "the totals", "about": about});
        for (k, v) in extra.as_object().unwrap() {
            part[k] = v.clone();
        }
        part
    };
    step(&pc("ob1"), "respond", mp("ob1", json!([tp("See "), {"type": "object", "ref": "ent-000000000000"}])));
    step(&pc("ob2"), "respond", mp("ob2", json!([tp("See "), object(json!({"colour": "red"}))])));
    step(&pc("ob3"), "respond", mp("ob3", json!([tp("See "), object(json!({}))])));
    step(&pc("ob4"), "respond", mp("ob4", json!([tp("See "),
        object(json!({"ref": ids["runs"]["ob4"]["exp"]}))])));
    // A HELD ARTIFACT A REPLY CARRIES is one this run may read itself (`artifacts.reachable`):
    // the request's own Conversation's attachments, as a file and as an image; refused for one the
    // record lacks; the attachment whose bytes have gone. A Turn a reply cites, standing.
    let files = ids["files"].as_array().unwrap().clone();
    step(&pc("ar1"), "respond", mp("ar1", json!([tp("See the notes."),
        {"type": "file", "ref": files[1], "alt": "notes.md"}])));
    step(&pc("ar2"), "respond", mp("ar2", json!([{"type": "image", "ref": files[0],
        "alt": "shot.png"}, tp("The shot.")])));
    step(&pc("ar3"), "respond", mp("ar3", json!([tp("Made this."),
        {"type": "file", "ref": "adm-000000000000"}])));
    step(&pc("ar4"), "respond", mp("ar4", json!([tp("As said in "),
        {"type": "turn", "ref": ids["runs"]["ar4"]["turn"], "text": "the request"}])));
    step(&pc("ar5"), "respond", mp("ar5", json!([tp("The lost one."),
        {"type": "file", "ref": files[2]}])));
    // A CLAIM'S UNKNOWN KEYS are kept apart under `extra`: in the order given, a key met again in
    // `outcome.extra` keeping its place with the later words, lists joined, words made one line,
    // keys cut to 40 characters, the first ten.
    step(&pc("ex1"), "respond", json!({"text": "done", "op_key": "ex1",
        "outcome": {"confidence": "high", "result": "met", "why": ["fast", "safe"],
                    "extra": {"confidence": "low", "note": "  two\n lines  "}}}));
    let many: serde_json::Map<String, Value> = (0..12)
        .map(|n| (format!("{}{n}", if n == 3 { "k".repeat(50) } else { "key".into() }),
                  json!(format!("value {n}"))))
        .chain([("result".to_owned(), json!("partly")), ("owner_wait".to_owned(), Value::Null)])
        .collect();
    step(&pc("ex2"), "respond", json!({"text": "most of it", "op_key": "ex2", "outcome": many}));
    step(&pc("ex3"), "respond", json!({"text": "done", "op_key": "ex3", "fulfils": true,
        "outcome": {"extra": {"by": null, "seen": "yes"}}}));
    // And a block's: in the order written, a key's list items joined, an empty value kept.
    step(&pc("ex4"), "respond", json!({"op_key": "ex4", "text":
        "Shipped.

```outcome
result: met
zeta: last
alpha: first
note: a
- b
empty:
```"}));
    // One part with keys beside its text, claimed: the part is kept, its text replaced in place.
    step(&pc("mp7"), "respond", mp("mp7", json!([{"text": "Done.\n\n```outcome\nresult: met\n```",
        "type": "text", "lang": "en"}])));

    // A session's discovered work: only under a request it carries, written with the session's
    // own annotations; every other shape refused in Python's words.
    let found_by_session = |under: Value, work: &str, key: &str| {
        json!({"work": work, "under": under, "op_key": key})
    };
    let first = found_by_session(json!(s("s_req")), "the logs rotate twice", "sd1");
    step(&cli, "record_discovered_work", first.clone());
    step(&cli, "record_discovered_work", first);
    step(&cli, "record_discovered_work", json!({"work": "  and the index is stale ",
        "because": " seen while tidying ", "under": format!("  {}  ", s("s_req")),
        "authorized_by": {"source": "request", "request": s("s_req")},
        "regarding": [s("plain")], "op_key": "sd2"}));
    for (n, under) in [
        json!(s("s_other")),
        json!(s("s_parked")),
        json!(s("t_free")),
        json!(s("t_carried")),
        json!(s("plain")),
        json!(s("c1")),
        json!("opr-ffffffffffff"),
        json!(""),
        Value::Null,
    ]
    .into_iter()
    .enumerate()
    {
        step(&cli, "record_discovered_work",
             found_by_session(under, &format!("shape {n}"), &format!("sd3-{n}")));
    }
    step(&cli, "record_discovered_work",
         found_by_session(json!(s("s_req")), "   ", "sd4"));
    step(&cli, "record_discovered_work", json!({"work": "x", "under": s("s_req"),
        "authorized_by": {"source": "nobody"}, "op_key": "sd5"}));
    step(&cli, "record_discovered_work", json!({"work": "x", "under": s("s_req"),
        "regarding": ["opr-ffffffffffff"], "op_key": "sd6"}));

    // A session's `under` (`_session_carries`): what it names is the work the contribution
    // comes out of; work no session carries is refused.
    for (n, (under, kind)) in [
        (s("s_req"), "observation"),
        (s("s_req"), "finding"),
        (s("s_req"), "proposed-work"),
        (s("plain"), "observation"),
        (s("s_other"), "problem"),
        ("opr-ffffffffffff".to_owned(), "observation"),
    ]
    .into_iter()
    .enumerate()
    {
        step(&cli, "contribute", json!({"kind": kind, "text": format!("under {n}"),
            "under": under, "op_key": format!("cu{n}")}));
    }
    step(&cli, "contribute", json!({"kind": "observation", "text": "for that request",
        "under": s("s_req"), "authorized_by": {"source": "request", "request": s("s_req")},
        "op_key": "cu_auth"}));
    // `request_decision` with `on`: a form put on a post of the carried work's thread; any other
    // post is refused in words that say where it may go.
    let deciding = grant(&s("coach"), "E-p2", ids["runs"]["p2"]["exp"].as_str(), &c1);
    for (n, post) in [
        json!(a("p2_inside")),
        ids["runs"]["p2"]["turn"].clone(),
        json!(format!("  {}\n", a("p2_inside"))),
        json!(a("stray")),
        json!(a("elsewhere")),
        json!(s("workflow")),
        json!("ent-ffffffffffff"),
        json!("   "),
    ]
    .into_iter()
    .enumerate()
    {
        let mut asked = one_choice(&format!("on{n}"));
        asked["on"] = post;
        step(&deciding, "request_decision", asked.clone());
        if n == 0 {
            step(&deciding, "request_decision", asked);
        }
    }
    let mut nowhere = deciding.clone();
    nowhere["conversation"] = Value::Null;
    let mut asked = one_choice("on_nowhere");
    asked["on"] = json!(a("p2_inside"));
    step(&nowhere, "request_decision", asked);
    // `respond` is the run's answer post: a decision form it asked with no `on` goes on it,
    // once.
    let answering_form = answering(ids, "p3");
    step(&answering_form, "request_decision", one_choice("af_ask"));
    step(&answering_form, "respond", json!({"text": "asked, and here is where things stand",
                                             "op_key": "af_answer"}));
    step(&answering(ids, "f7"), "respond", json!({"text": "the seeded form goes on this",
                                                  "op_key": "af_seeded"}));
    // One decision form per run: what it asks next joins the form waiting for its answer post,
    // up to the most one form carries; once attached, the next ask opens another.
    let folding = answering(ids, "p4");
    step(&folding, "request_decision", one_choice("fo1"));
    step(&folding, "request_decision", one_choice("fo2"));
    step(&folding, "request_decision", one_choice("fo2"));
    // `one_choice` without its key: one whole question of a batch.
    let question = |words: String| {
        let mut one = one_choice("unused");
        one["question"] = json!(words);
        one.as_object_mut().unwrap().remove("op_key");
        one
    };
    step(&folding, "request_decision", json!({"questions": [
        question("Ship the index fix too?".into()),
        question("Open /tmp/report.txt before the cache ships?".into())],
        "op_key": "fo3"}));
    let bulk: Vec<Value> = (0..17).map(|n| question(format!("Ship part {n}?"))).collect();
    // One more than a form carries is refused whole; what fits is added.
    step(&folding, "request_decision", json!({"questions": bulk, "op_key": "fo_many"}));
    let fits: Vec<Value> = (0..16).map(|n| question(format!("Ship piece {n}?"))).collect();
    step(&folding, "request_decision", json!({"questions": fits, "op_key": "fo_full"}));
    step(&folding, "respond", json!({"text": "all asked", "op_key": "fo_answer"}));
    let fo4 = step(&folding, "request_decision", one_choice("fo4"));
    // `withdraw_decision`: only whoever asked, only while open, written as a lapse that keeps the
    // question. Every id the ask could have written is tried, so the question itself is among
    // them: by somebody else, by its asker, and again once closed.
    let op = "withdraw_decision";
    let written = |i: usize| json!([format!("id-{fo4:04}-{i}")]);
    for i in 0..8 {
        step(&found, op, json!({"questions": written(i), "because": "not mine", "op_key": format!("wd_other{i}")}));
    }
    // rev2 F1: the same participant's run dispatched into another Conversation may not act in
    // this one, so it cannot close the question asked here (refused in `_where`'s words).
    let mut elsewhere = folding.clone();
    elsewhere["instance"] = json!("E-elsewhere");
    elsewhere["conversation"] = json!(s("c2"));
    for i in 0..8 {
        step(&elsewhere, op, json!({"questions": written(i), "because": "from elsewhere",
                                    "op_key": format!("wd_there{i}")}));
    }
    for i in 0..8 {
        step(&folding, op, json!({"questions": written(i), "because": "  folded into fo3  ",
                                  "superseded_by": ["ent-ffffffffffff"], "op_key": format!("wd{i}")}));
    }
    for i in 0..8 {
        step(&folding, op, json!({"questions": written(i), "because": "again", "op_key": format!("wd_again{i}")}));
    }
    for (n, args) in [
        json!({"questions": [], "because": "x"}),
        json!({"questions": "id-0001-0", "because": "x"}),
        json!({"questions": ["id-0001-0"], "because": "  "}),
        json!({"questions": ["id-0001-0"], "because": "x", "superseded_by": "ent-1"}),
        json!({"questions": ["ent-ffffffffffff"], "because": "x"}),
    ].into_iter().enumerate() {
        let mut args = args;
        args["op_key"] = json!(format!("wd_bad{n}"));
        step(&folding, op, args);
    }
    // `await_work`: the carried request waits on other work still moving; what the record alone
    // refuses is refused in Python's words.
    let op = "await_work";
    let waiter = answering(ids, "w1");
    let on = |run: &str| ids["runs"][run]["exp"].clone();
    let awaited = |expectation: Value, key: &str| {
        json!({"expectation": expectation, "because": "it comes first", "op_key": key})
    };
    // A run open on it; none yet; the same wait again, which records nothing.
    step(&waiter, op, awaited(on("w2"), "aw1"));
    step(&waiter, op, awaited(on("w2"), "aw1"));
    step(&waiter, op, awaited(on("w2"), "aw2"));
    step(&waiter, op, json!({"expectation": format!("  {}\n", s("deep")), "op_key": "aw3"}));
    // A circle, direct and through other work; itself; what it was raised under.
    step(&answering(ids, "w2"), op, awaited(on("w1"), "aw_circle"));
    step(&answering(ids, "w3"), op, awaited(on("w1"), "aw4"));
    step(&answering(ids, "w2"), op, awaited(on("w3"), "aw_through"));
    let raised = grant(&s("builder"), "E-raised", Some(&a("raised")), &c1);
    step(&raised, op, awaited(on("w4"), "aw_up"));
    for (n, expectation) in [
        on("w1"),
        json!(""),
        json!("   "),
        Value::Null,
        json!("opr-ffffffffffff"),
        ids["runs"]["w2"]["run"].clone(),
        json!(a("asked_decision")),
        json!(a("met_req")),
    ]
    .into_iter()
    .enumerate()
    {
        step(&waiter, op, awaited(expectation, &format!("aw_bad{n}")));
    }
    step(&none, op, awaited(on("w2"), "aw_none"));
    let nobody = grant(&s("coach"), "E-nobody", Some(&c1), &c1);
    step(&nobody, op, awaited(on("w2"), "aw_nobody"));
    // Work nobody carries is awaited with no carrier to name.
    step(&waiter, op, json!({"expectation": s("t_free"), "op_key": "aw_unassigned"}));
    // Work whose runs ended: stopped, handed back already, and withdrawn are refused, each in
    // its own words; paused on a piece of its own, or a piece still running, is waited on.
    step(&waiter, op, awaited(on("stw"), "aw_stopped"));
    step(&waiter, op, awaited(json!(s("reviewed_work")), "aw_reviewed"));
    step(&waiter, op, awaited(json!(s("fu_done")), "aw_returned"));
    step(&waiter, op, awaited(json!(s("gone_req")), "aw_withdrawn"));
    step(&waiter, op, awaited(on("fuw"), "aw_paused"));
    step(&waiter, op, awaited(json!(s("fu_child")), "aw_running_piece"));
    // `delegate`: a run hands part of the work it carries to another Participant.
    let op = "delegate";
    let mut coordinating = grant(&s("coach"), "E-coord", Some(&s("coord_req")), &c1);
    coordinating["scope"] = json!("organising");
    coordinating["operations"] = json!(["coordinate"]);
    step(&coordinating, op, json!({"participant": s("builder"),
        "work": "Carry the governed part", "op_key": "dl_governed"}));
    let mut handing = answering(ids, "dg");
    handing["delivered"] = json!([s("build_workflow")]);
    let builder = s("builder");
    let to = |extra: Value, key: &str| {
        let mut args = json!({"participant": builder, "work": "Do this piece and hand it back",
                              "op_key": key});
        for (k, v) in extra.as_object().unwrap() {
            args[k] = v.clone();
        }
        args
    };
    // A plain hand-off, its resend, and the key used for another call.
    step(&handing, op, to(json!({}), "dl1"));
    step(&handing, op, to(json!({}), "dl1"));
    step(&handing, op, to(json!({"work": "something else"}), "dl1"));
    // By activity: the step's Persona and Discipline go with it, at its default tier.
    step(&handing, op, to(json!({"activity": format!("{}#build", s("build_workflow")),
        "return_to_me": true}), "dl2"));
    // A step that names neither, the caller's own Persona and material, stated requirements,
    // references, a reach said in words, and resumption on its return.
    step(&handing, op, to(json!({"activity": format!(" {} # check ", s("build_workflow")),
        "persona": s("maker"), "governed": [s("care")], "solution": "open", "reasoning": "deep",
        "scope": "narrow", "references": [ids["runs"]["dg"]["turn"], "", null],
        "reach": "work", "resume_on_return": true, "because": "it is the hard part",
        "expects": "result", "requires": ["call_mentis_tools"]}), "dl3"));
    // The caller says nothing governs it; a legacy difficulty; an advisory tier; exploratory work.
    step(&handing, op, to(json!({"activity": format!("{}#build", s("build_workflow")),
        "participant": s("reviewer"), "governed": [], "difficulty": "complex",
        "advisory_tier": "frontier", "authority_sensitive": true}), "dl4"));
    step(&handing, op, to(json!({"participant": s("reviewer"), "exploratory": true,
        "done_when": "the probe answers", "relation": "new"}), "dl5"));
    // A brief that says it needs the UI build and a browser; and one that says so, with none stated.
    step(&handing, op, to(json!({"participant": s("reviewer"),
        "work": "Run `npm  run build`, then the Browser-Tests and the render_check"}), "dl6"));
    step(&handing, op, to(json!({"participant": s("reviewer"),
        "work": "Build the web UI and run Playwright", "requires": []}), "dl7"));
    // What is refused before anything is written, each in the words Python gives.
    for (n, extra) in [
        json!({"work": "   "}),
        json!({"participant": ""}),
        json!({"participant": "ent-ffffffffffff"}),
        json!({"participant": "@Builder"}),
        json!({"participant": s("owner")}),
        json!({"participant": s("session")}),
        json!({"participant": s("cli_agent")}),
        json!({"participant": s("manual")}),
        json!({"requires": ["teleport", "build_ui", "x"]}),
        json!({"activity": "no-hash"}),
        json!({"activity": 7}),
        json!({"activity": format!("{}#review", s("review_workflow"))}),
        json!({"activity": format!("{}#deploy", s("build_workflow"))}),
        json!({"persona": s("care")}),
        json!({"persona": s("draft")}),
        json!({"governed": ["ent-ffffffffffff"]}),
        json!({"governed": [s("build_workflow")]}),
        json!({"references": "one"}),
        json!({"references": ["ent-ffffffffffff"]}),
        json!({"references": [s("care")]}),
        json!({"references": (0..21).map(|n| format!("ent-{n:012}")).collect::<Vec<_>>()}),
        json!({"reach": "wide"}),
        json!({"difficulty": "hard"}),
        json!({"advisory_tier": "platinum"}),
        json!({"authority_sensitive": "yes"}),
        json!({"authority_sensitive": null}),
        json!({"solution": "bogus"}),
        json!({"relation": "implements"}),
        json!({"relation": "revises", "relation_ref": "opr-ffffffffffff"}),
        json!({"exploratory": true}),
    ]
    .into_iter()
    .enumerate()
    {
        step(&handing, op, to(extra, &format!("dl_bad{n}")));
    }
    // A repository for the child: a named absolute directory, normalized as Python does; one
    // that is not absolute; and the one the work itself declared, where it declared one.
    step(&handing, op, to(json!({"participant": s("reviewer"),
        "repository": " /srv/work//repo/./sub/../other/ "}), "dl_repo"));
    // A Linux node's directory, named from a server on any platform (probe defect B3c): kept
    // POSIX, as that node names it.
    step(&handing, op, to(json!({"participant": s("reviewer"),
        "repository": "/home/dev/mentis-node-test/workspace/x/../probe-e"}), "dl_repo_linux"));
    step(&handing, op, to(json!({"repository": "srv/relative"}), "dl_repo_rel"));
    step(&handing, op, to(json!({"repository": "   "}), "dl_repo_blank"));
    step(&handing, op, to(json!({"repository": true}), "dl_repo_none"));
    let declaring = grant(&s("coach"), "E-declares", Some(&s("declares")), &c1);
    step(&declaring, op, to(json!({"repository": true}), "dl_repo_same"));
    step(&declaring, op, to(json!({"participant": s("reviewer"), "repository": 1}), "dl_repo_one"));
    // Review work: a review step of a delivered Workflow (its Persona says so), a review that
    // names what it reviews and where, and one that is not this run's to hand to a review.
    let mut reviewing = answering(ids, "rv");
    reviewing["delivered"] = json!([s("review_workflow")]);
    let review_step = format!("{}#review", s("review_workflow"));
    step(&reviewing, op, to(json!({"participant": s("reviewer"), "activity": review_step}), "dl_rv1"));
    step(&reviewing, op, to(json!({"participant": s("reviewer"),
        "review_of": ids["runs"]["rv"]["exp"], "repository": "/srv/review/space"}), "dl_rv2"));
    step(&reviewing, op, to(json!({"participant": s("reviewer"), "review_of": s("rv_done")}), "dl_rv3"));
    step(&reviewing, op, to(json!({"participant": s("reviewer"), "review_of": s("plain")}), "dl_rv4"));
    // A revision of work the owner rejected: refused until the call states the solution and the
    // reasoning itself, then recorded with what the failed attempt had -- whether the record
    // found the continuation, the caller stated it, or stated `new` over it.
    let mut again = answering(ids, "ra");
    again["delivered"] = json!([s("build_workflow")]);
    let check = format!("{}#check", s("build_workflow"));
    step(&again, op, to(json!({"activity": check}), "dl_ra1"));
    step(&again, op, to(json!({"activity": check, "solution": "open"}), "dl_ra2"));
    step(&again, op, to(json!({"activity": check, "solution": "open", "reasoning": "deep"}), "dl_ra3"));
    step(&again, op, to(json!({"participant": s("reviewer"), "relation": "revises",
        "relation_ref": s("ra_first"), "solution": "specified", "reasoning": "light"}), "dl_ra4"));
    step(&again, op, to(json!({"participant": s("reviewer"), "relation": "revises",
        "relation_ref": s("ra_first")}), "dl_ra5"));
    step(&again, op, to(json!({"activity": check, "relation": "new"}), "dl_ra6"));
    step(&again, op, to(json!({"activity": check, "relation": "new", "solution": "specified",
        "reasoning": "substantial"}), "dl_ra7"));
    // Files handed on with the work: an image and a document this run was asked with, named
    // twice and with a blank; one whose bytes are gone; one this record does not hold; and one
    // another run was given, which this one cannot reach.
    let filed = grant(&s("coach"), "E-files", Some(&s("with_files")), &c1);
    let file = |n: usize| ids["files"][n].clone();
    step(&filed, op, to(json!({"artifacts": [file(0), file(1), "  ", file(0)]}), "dl_art1"));
    step(&filed, op, to(json!({"participant": s("reviewer"), "artifacts": [file(2)]}), "dl_art2"));
    step(&filed, op, to(json!({"artifacts": ["adm-000000000000"]}), "dl_art3"));
    step(&handing, op, to(json!({"participant": s("reviewer"), "artifacts": [file(1)]}), "dl_art4"));
    step(&filed, op, to(json!({"participant": s("reviewer"), "artifacts": []}), "dl_art5"));
    // The Conversation's reach passed on by work that has it, and refused of work that does not
    // (a delegated child); a restricted child, with and without its own reason; a Conversation
    // that is none, one this run did not open, and one it opened under its request.
    step(&filed, op, to(json!({"participant": s("reviewer"), "reach": "conversation"}), "dl_reach1"));
    let bounded = grant(&s("builder"), "E-fuw-child", Some(&s("fu_child")), &c1);
    step(&bounded, op, to(json!({"participant": s("reviewer"), "reach": "conversation"}), "dl_reach2"));
    step(&filed, op, to(json!({"participant": s("reviewer"), "restricted": true}), "dl_restr1"));
    step(&filed, op, to(json!({"participant": s("reviewer"), "restricted": 1,
        "restricted_because": "its results are for me alone"}), "dl_restr2"));
    step(&filed, op, to(json!({"participant": s("reviewer"), "conversation": s("care")}), "dl_place1"));
    step(&filed, op, to(json!({"participant": s("reviewer"), "conversation": s("c3")}), "dl_place2"));
    step(&filed, op, to(json!({"participant": s("reviewer"), "conversation": c1}), "dl_place3"));
    step(&none, op, to(json!({}), "dl_none"));
    let parked = grant(&s("coach"), "E-dl-parked", Some(&s("s_parked")), &c1);
    step(&parked, op, to(json!({}), "dl_parked"));
    // The owner's later word comes first: a run that began before a follow-up was handed to its
    // work is shown it instead of delegating, once (and its resend is that answer); asking again
    // proceeds.
    let late = answering(ids, "sf");
    step(&late, "delegate", json!({"participant": s("builder"), "work": "the next piece",
        "op_key": "dl_shown"}));
    step(&late, "delegate", json!({"participant": s("builder"), "work": "the next piece",
        "op_key": "dl_shown"}));
    step(&late, "delegate", json!({"participant": s("builder"), "work": "the next piece",
        "op_key": "dl_after_shown"}));
    // Filed under this Conversation's Topics; what is no Topic at all is passed over.
    step(&filed, "delegate", json!({"participant": s("reviewer"), "work": "a filed piece",
        "topics": [s("t_a"), "ent-ffffffffffff", s("care"), s("t_b"), s("t_a")],
        "op_key": "dl_topics"}));
    // `respond` WITH A CLAIM (`completion.claim`, then `reconcile`): the run is still going, so
    // a claim of met is pending and is reconciled again when the run ends.
    let op = "respond";
    let claims = |k: &str| answering(ids, k);
    step(&claims("cm1"), op, json!({"text": "All done.", "fulfils": true, "op_key": "cm1"}));
    step(&claims("cm1"), op, json!({"text": "All done.", "fulfils": true, "op_key": "cm1"}));
    step(&claims("cm2"), op, json!({"text": "Built and tested.", "op_key": "cm2",
        "outcome": {"result": " Done. # really", "summary": "built  the\ncache `fast`",
                    "evidence": ["commit abc123", "  ", "tests: 12 passed"]},
        "because": "the cache is rebuilt", "result_kind": "change"}));
    // Short of met: partly with nothing recorded to continue it, partly with the owner's own
    // action named, and not met.
    step(&claims("cm3"), op, json!({"text": "Half of it.", "op_key": "cm3",
        "outcome": {"result": "partial", "summary": "half", "evidence": "one file"}}));
    step(&claims("cm4"), op, json!({"text": "Waiting on you.", "op_key": "cm4",
        "outcome": {"result": "partly_met", "owner_wait": "merge  the branch"}}));
    step(&claims("cm5"), op, json!({"text": "Could not.", "op_key": "cm5",
        "outcome": {"result": "BLOCKED", "summary": ""}}));
    // Refused before anything is written: no result this understands, and `fulfils` beside one
    // short of met. The run then answers.
    step(&claims("cm6"), op, json!({"text": "x", "outcome": {}, "op_key": "cm6a"}));
    step(&claims("cm6"), op, json!({"text": "x", "outcome": {"result": "maybe"}, "op_key": "cm6b"}));
    step(&claims("cm6"), op, json!({"text": "x", "fulfils": true, "op_key": "cm6c",
        "outcome": {"result": "partly"}}));
    step(&claims("cm6"), op, json!({"text": "x", "outcome": "met", "fulfils": 1, "op_key": "cm6d"}));
    // An outcome block ending the reply is the claim, replaced by its attributed line; one that
    // is not last, or names no result this understands, is posted as written and claims nothing.
    step(&claims("cm7"), op, json!({"op_key": "cm7", "text":
        "The cache is rebuilt.\n\n```outcome\nresult: met\nsummary: rebuilt the *cache*\nevidence:\n- commit abc123\n- tests passed\n```\n"}));
    step(&claims("cm8"), op, json!({"op_key": "cm8", "text":
        "```outcome\nresult: partly\nsummary: only the index\n```"}));
    step(&claims("cm9"), op, json!({"op_key": "cm9", "text":
        "```outcome\nresult: met\n```\nand then more words"}));
    step(&claims("cm10"), op, json!({"op_key": "cm10", "text":
        "Done.\n```outcome\nresult: perhaps\n```"}));
    step(&claims("cm11"), op, json!({"op_key": "cm11", "text":
        "As an example:\n\n````\n```outcome\nresult: met\n```\n````\n"}));
    step(&claims("cm12"), op, json!({"op_key": "cm12", "text":
        "Nothing came of it.\n\n~~~outcome\nresult: not met\nsummary: the API is gone\n~~~"}));
    // `results` name what answers the request: kept with the claim, and said by a reply that
    // claims nothing to no effect.
    step(&claims("cm13"), op, json!({"text": "The answer is in these.", "fulfils": true,
        "results": [ids["runs"]["cm13"]["turn"], "", ids["runs"]["cm1"]["turn"]],
        "op_key": "cm13"}));
    step(&claims("cm14"), op, json!({"text": "See these.", "op_key": "cm14",
        "results": [ids["runs"]["cm14"]["turn"]]}));
    // A reply that lists what was done holds no choice, and ends on no question: it is answered
    // here, and Python's own check of it says the same (no decision form is raised from it).
    step(&claims("cm14b"), op, json!({"op_key": "cm14b", "text":
        "Done. Summary:\n\n- rebuilt the cache\n- ran the suite (212 passed)\n\n1. first\n2. second\n\nIs anything else pending? No."}));
    // A block whose approval is malformed claims nothing either, and says why.
    step(&claims("f2"), op, json!({"text": "done\n\n```outcome\nresult: met\nsummary: tidy\napproval: {\"mode\": \"existing\", \"form\": \"opr-x\", \"questions\": [\"q1\"]}\n```", "op_key": "cm_badapp"}));
    // The owner's later word comes first: shown instead of the claim, once; then it is claimed.
    step(&claims("cmf"), op, json!({"text": "Done as first asked.", "fulfils": true,
        "op_key": "cmf1"}));
    step(&claims("cmf"), op, json!({"text": "Done, flag kept.", "fulfils": true,
        "op_key": "cmf2"}));
    // Work waiting on a decision it asked for is not answered work; said without the claim, it
    // is. Short of met, the open decision is what continues it.
    step(&claims("cmd"), "request_decision", one_choice("cmd_ask"));
    step(&claims("cmd"), op, json!({"text": "Asked, and done.", "fulfils": true,
        "op_key": "cmd1"}));
    step(&claims("cmd"), op, json!({"text": "Asked; the rest waits on it.", "op_key": "cmd2",
        "outcome": {"result": "partly", "summary": "waits on the choice"}}));
    // Work with pieces out: the children it waits on and what it handed on keep the claim.
    step(&claims("cmw"), op, json!({"text": "The pieces are out; mine is done.", "fulfils": true,
        "op_key": "cm_out"}));
    step(&claims("cmp"), op, json!({"text": "Part of it is back.", "op_key": "cm_part",
        "outcome": {"result": "partly", "summary": "one piece back"}}));
    // Work a review step governs: its claim of met waits for the review.
    step(&claims("cmg"), op, json!({"text": "Built; ready for review.", "fulfils": true,
        "op_key": "cmg1"}));
    // `resume_intake`: a coordinating run carries a request intake could not assign, as itself.
    let op = "resume_intake";
    let mut coordinating = grant(&s("coach"), "E-coord", Some(&s("coord_req")), &c1);
    coordinating["scope"] = json!("organising");
    coordinating["operations"] = json!(["coordinate"]);
    let resume = |which: Value, key: &str| json!({"expectation": which, "op_key": key});
    // Resumed once: the resumption, the assignment naming it, the request's authority, and its
    // dispatch for the door. Again, it is carried and is refused; its resend is the first answer.
    step(&coordinating, op, resume(json!(format!(" {} ", s("in_open"))), "ri1"));
    step(&coordinating, op, resume(json!(format!(" {} ", s("in_open"))), "ri1"));
    step(&coordinating, op, resume(json!(s("in_open")), "ri2"));
    // The owner declined coordination for one: it is carried with no authority to organise.
    step(&coordinating, op, resume(json!(s("in_plain")), "ri3"));
    // What is refused, each for its own reason, with nothing written.
    for (n, which) in [
        json!(s("in_replied")),
        json!(s("in_carried")),
        json!(s("in_met")),
        json!(s("plain")),
        json!("opr-ffffffffffff"),
        json!(s("in_open_act")),
        json!(""),
        Value::Null,
    ]
    .into_iter()
    .enumerate()
    {
        step(&coordinating, op, resume(which, &format!("ri_no{n}")));
    }
    // A hand-started session resumes only under a request it recorded, and only with `coordinate`
    // on its grant: refused without `under`, under somebody else's request, and (as minted, with
    // no operations) for want of `coordinate`; then resumed, its acts the session's, `under` named
    // on the resumption. Its resend replays; asked again, it is carried.
    let mut cli_coord = cli.clone();
    cli_coord["operations"] = json!(["coordinate"]);
    let session_resume = |under: Option<String>, key: &str| {
        let mut a = json!({"expectation": s("in_session"), "op_key": key});
        if let Some(under) = under {
            a["under"] = json!(under);
        }
        a
    };
    step(&cli_coord, op, session_resume(None, "rs1"));
    step(&cli_coord, op, session_resume(Some(s("s_other")), "rs2"));
    step(&cli, op, session_resume(Some(s("s_req")), "rs3"));
    step(&cli_coord, op, session_resume(Some(format!(" {} ", s("s_req"))), "rs4"));
    step(&cli_coord, op, session_resume(Some(format!(" {} ", s("s_req"))), "rs4"));
    step(&cli_coord, op, session_resume(Some(s("s_req")), "rs5"));
    // `"all"`: every request still unassigned that nobody carried or answered, oldest first,
    // each as one alone; what was refused above is left out. Its resend is the first answer, and
    // asked again there is nothing left.
    step(&coordinating, op, resume(json!("all"), "ri_all"));
    step(&coordinating, op, resume(json!("all"), "ri_all"));
    step(&coordinating, op, resume(json!("all"), "ri_none"));
    // What each side pins for an arm: the token it draws and the address the server answers at.
    for (n, s) in out.iter_mut().enumerate() {
        if s["op"] == "arm_detached" {
            s["token"] = json!(format!("token-{n:04}-{}", "x".repeat(32)));
            s["answers_at"] = if s["args"]["op_key"] == json!("ad_noaddr") {
                json!("  ")
            } else {
                json!(" http://127.0.0.1:8780/ ")
            };
        }
    }
    out
}

/// A hand-started session's grant (`authority.mint_session`).
fn session_grant(ids: &Value, exe: &str, host: Option<&str>) -> Value {
    json!({"participant": ids["session"], "instance": exe, "runtime": "claude",
           "scope": "manual-session", "operations": null, "expectation": null,
           "conversation": null, "host": host, "delivered": []})
}

/// One `choice` question, shorthand, its `because` with a dash outside ASCII.
fn one_choice(key: &str) -> Value {
    json!({"question": "Ship the cache fix to TEST tonight?",
           "because": "the cache \u{2014} it's stale, and the owner decides when it ships",
           "options": [{"label": "Ship", "consequence": "  it goes to TEST now "},
                       {"label": "Wait", "consequence": "it waits for Monday"}],
           "presentation": {"version": 1, "type": "choice", "scope": "  the cache fix ",
                            "stages": ["deployment"], "primary": null,
                            "primary_reason": "nothing to point at"},
           "op_key": key})
}

/// Two questions: references held and not, a commit, a URL, steps naming local files.
fn batch(ids: &Value, key: &str) -> Value {
    let c1 = ids["c1"].as_str().unwrap();
    let plain = ids["plain"].as_str().unwrap();
    json!({"because": "shared reason for both",
           "questions": [
               {"question": "Merge the cache branch into main now?",
                "options": [{"label": "Merge", "consequence": "main gets docs/cache.md"},
                            {"label": "Hold", "consequence": "nothing changes"}],
                "presentation": {"version": 1, "type": "choice", "scope": "the cache branch",
                    "stages": ["integration"],
                    "primary": {"kind": "record", "id": c1, "label": " the Conversation "},
                    "supporting": [
                        {"kind": "record", "id": plain, "label": "the request"},
                        {"kind": "record", "id": "ent-ffffffffffff", "label": "gone"},
                        {"kind": "commit", "repository": " Mentis ",
                         "sha": "0123456789abcdef0123456789abcdef01234567", "label": "the fix"},
                        {"kind": "url", "url": "https://example.com/pr/1", "label": "the PR"}],
                    "steps": ["  run tools/env/test_smoke.py ",
                              "then read C:\\Work\\evidence\\run.log.", "open /etc/hosts"]}},
               {"question": "What should the next cache size be?",
                "because": "  its own reason ",
                "presentation": {"version": 1, "type": "free_response", "scope": "sizing",
                    "stages": [], "primary": null, "primary_reason": "no record yet",
                    "applies_when": " after the merge "}}],
           "op_key": key})
}

fn approval(key: &str) -> Value {
    json!({"question": "Approve the new cache layout before release?",
           "because": "it changes what every run reads",
           "presentation": {"version": 1, "type": "action_approval", "scope": "the layout",
                            "stages": ["design", "implementation"],
                            "primary": {"kind": "url", "url": "http://example.com/layout",
                                        "label": "layout"}},
           "op_key": key})
}

fn many_problems(key: &str) -> Value {
    json!({"question": "Pick a name for the cache?", "because": "   ",
           "options": [{"label": "Alpha", "consequence": "a"}, {"label": " alpha", "consequence": ""},
                       "not a dict"],
           "presentation": {"version": 2, "type": "bogus", "scope": "x".repeat(2001),
                            "stages": ["later"], "colour": "red"},
           "op_key": key})
}

fn bad_references(key: &str) -> Value {
    json!({"question": "Merge the reviewed fix?", "because": "reviewed",
           "presentation": {"version": 1, "type": "artifact_approval", "scope": "the fix",
                            "stages": ["integration"],
                            "primary": {"kind": "url", "url": "ftp://example.com/x", "label": ""},
                            "supporting": [{"kind": "record", "id": "ENT-12", "label": "x"},
                                           {"kind": "commit", "repository": "r", "sha": "abc",
                                            "label": "c", "extra": 1},
                                           {"kind": "file", "label": "f"}, 3]},
           "op_key": key})
}

fn approve_the_work(key: &str) -> Value {
    json!({"question": "Approve this work?!", "because": "done",
           "options": [{"label": "Yes", "consequence": "y"}, {"label": "No", "consequence": "n"}],
           "presentation": {"version": 1, "type": "artifact_approval", "scope": "the work",
                            "stages": [], "primary": null, "primary_reason": "none",
                            "steps": "do it"},
           "op_key": key})
}

/// A grant answering the seeded request `key` (`runs[key]`): organising with `respond`, or the
/// ordinary worker grant for work that was minted without it.
fn answering(ids: &Value, key: &str) -> Value {
    let run = &ids["runs"][key];
    let ordinary = key == "wide";
    json!({"participant": ids["coach"], "instance": run["exe"], "runtime": "claude",
           "scope": if ordinary { "worker" } else { "organising" },
           "operations": if ordinary { json!([]) } else { json!(["respond"]) },
           "expectation": run["exp"], "conversation": ids["c1"], "run": run["run"],
           "delivered": []})
}

fn grant_of(v: &Value) -> Grant {
    let t = |k: &str| v[k].as_str().map(str::to_owned);
    Grant {
        scope: t("scope").unwrap(),
        participant: t("participant"),
        execution: t("instance"),
        runtime: t("runtime"),
        expectation: t("expectation"),
        conversation: t("conversation"),
        delivered: v["delivered"].as_array().map(|items| {
            items
                .iter()
                .map(|item| item.as_str().unwrap().to_owned())
                .collect()
        }),
        operations: v["operations"].as_array().map(|o| o.iter().map(|x| x.as_str().unwrap().to_owned()).collect()),
        run: t("run"),
        persona: t("persona"),
        host: t("host"),
    }
}

fn rust_answer(w: &Writer, window: &Arc<Window>, s: &Value) -> Value {
    let s = s.clone();
    let window = window.clone();
    let bundle = window.bundle().expect("the render bundle reads");
    let ran = w.run(move |tx| {
        let mut ids: Vec<String> = s["ids"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| i.as_str().unwrap().to_owned())
            .collect();
        let mut next = |_: &str| ids.remove(0);
        // As the Python side pins `secrets.token_urlsafe` and the server's address for a step.
        let token = || s["token"].as_str().map(str::to_owned);
        let mut world = World {
            now: s["at"].as_f64().unwrap(),
            new_id: &mut next,
            window: &window,
            bundle: &bundle,
            report_at: s["answers_at"].as_str(),
            token: &token,
            offers: None,
            exact: None,
            job_nodes: None,
        };
        let args = pyjson::loads(&s["args"].to_string()).unwrap();
        let g = grant_of(&s["grant"]);
        turns::job(tx, s["op"].as_str().unwrap(), &g, &args, &mut world)
    });
    // As the door answers a refusal that rolled the job's writes back.
    let ran = ran.or_else(|e| turns::unwritten(&e).ok_or(e));
    match ran {
        Ok(Answer { status, body }) => json!({"status": status,
            "body": serde_json::from_str::<Value>(&body.dumps()).unwrap()}),
        Err(e) => json!({"forwarded": turns::forwarded(&e).expect("a forward, not a failure")}),
    }
}

/// Every row of every table.
fn rows(root: &Path) -> BTreeMap<String, Vec<String>> {
    let out = python()
        .arg("-c")
        .arg(
            "import sqlite3, sys, json\nc = sqlite3.connect(sys.argv[1])\nout = {}\n\
             def enc(x): return {'$bytes': x.hex()} if isinstance(x, bytes) else str(x)\n\
             for (t,) in c.execute(\"SELECT name FROM sqlite_master WHERE type='table'\"):\n\
             \x20   out[t] = sorted(json.dumps(list(r), default=enc) for r in c.execute(f'SELECT * FROM \"{t}\"'))\n\
             print(json.dumps(out))",
        )
        .arg(root.join("corpus.db"))
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap()
}

fn same_rows(a: &Path, b: &Path) {
    let (pr, rr) = (rows(a), rows(b));
    assert_eq!(pr.keys().collect::<Vec<_>>(), rr.keys().collect::<Vec<_>>());
    for (t, p) in &pr {
        let r = &rr[t];
        assert_eq!(p.len(), r.len(), "the same number of {t} rows");
        for (p, r) in p.iter().zip(r) {
            assert_eq!(p, r, "one {t} row, column for column");
        }
    }
}

fn window(root: &Path) -> Arc<Window> {
    Arc::new(Window::new(root, &dist()))
}

/// What the door starts is taken out of the answer, and only that.
#[test]
fn dispatches_are_taken_out_of_the_answer_for_the_door() {
    let mut body = pyjson::loads(
        r#"{"ok": true, "resumed": "opr-r", "dispatches": [{"expectation": "opr-w", "resumed_from": "opr-r"}, {"expectation": "opr-x", "resumed_from": null, "child_of": "opr-p"}, {"odd": 1}], "next": "stop"}"#,
    )
    .unwrap();
    let taken = turns::take_dispatches(&mut body);
    let one = |expectation: &str, resumed_from: Option<&str>, child_of: Option<&str>| {
        turns::Dispatch {
            expectation: expectation.to_owned(),
            resumed_from: resumed_from.map(str::to_owned),
            child_of: child_of.map(str::to_owned),
            said: Default::default(),
        }
    };
    assert_eq!(
        taken,
        vec![one("opr-w", Some("opr-r"), None), one("opr-x", None, Some("opr-p"))]
    );
    assert_eq!(
        serde_json::from_str::<Value>(&body.dumps()).unwrap(),
        json!({"ok": true, "resumed": "opr-r", "next": "stop"})
    );
    let mut none = pyjson::loads(r#"{"ok": true}"#).unwrap();
    assert!(turns::take_dispatches(&mut none).is_empty());
    assert_eq!(none.dumps(), r#"{"ok": true}"#);
}

#[test]
fn the_rust_door_writes_turns_as_python_s_door_does() {
    let (base, ids) = seeded("parity");
    let (a, b) = (base.with_file_name("python"), base.with_file_name("rust"));
    copy(&base, &a);
    copy(&base, &b);
    let steps = steps(&ids);
    let file = base.with_file_name("steps.json");
    std::fs::write(&file, Value::from(steps.clone()).to_string()).unwrap();
    let python_says: Vec<Value> =
        serde_json::from_str(&side(&["run", a.to_str().unwrap(), file.to_str().unwrap()])).unwrap();
    let w = window(&b);
    let (writer, task) = Writer::open(&b, WriterConfig::default()).unwrap();
    let rust_says: Vec<Value> = steps.iter().map(|s| rust_answer(&writer, &w, s)).collect();
    drop(writer);
    task.join();
    let mut said = BTreeMap::new();
    for (i, (p, r)) in python_says.iter().zip(&rust_says).enumerate() {
        assert_eq!(p, r, "step {i}: {}", steps[i]);
        println!(
            "step {i} {} {}: {}",
            steps[i]["op"],
            steps[i]["args"]["op_key"],
            p["body"]["error"].as_str().map_or(
                format!(
                    "{} {}",
                    p["status"],
                    p["body"].get("workflow").or(p["body"].get("ready_now")).unwrap_or(&Value::Null)
                ),
                |e| e.chars().take(90).collect()
            )
        );
        let b = &p["body"];
        let what = if b["replayed"] == json!(true) {
            "replayed".to_owned()
        } else if p["status"] == 200 && b.get("form").is_some() {
            format!(
                "form questions={} warnings={}",
                b["questions"].as_array().map_or(0, Vec::len),
                b.get("warnings").is_some()
            )
        } else if p["status"] == 200 {
            format!(
                "may_pursue={} problems={}",
                b["may_pursue"],
                b["rendering"]["problems"].as_array().map_or(0, Vec::len)
            )
        } else {
            format!("refused {}", p["status"])
        };
        *said.entry(what).or_insert(0) += 1;
    }
    assert_eq!(python_says.len(), rust_says.len());
    // The owner's follow-up to work whose run ended resumes it: the answer names the
    // `work-resumed` act and hands the door its dispatch; a resend starts nothing; work still
    // running is told when it will be handed over.
    let answered = |key: &str| -> Vec<&Value> {
        steps
            .iter()
            .zip(&rust_says)
            .filter(|(s, _)| s["args"]["op_key"] == json!(key))
            .map(|(_, r)| &r["body"])
            .collect()
    };
    let resumed = answered("af_res");
    let act = resumed[0]["resumed"].as_str().expect("the follow-up resumed the work");
    assert_eq!(
        resumed[0]["dispatches"],
        json!([{"expectation": ids["runs"]["fuw"]["exp"], "resumed_from": act}])
    );
    assert!(resumed[0].get("when").is_none());
    assert_eq!(resumed[1]["replayed"], json!(true));
    assert_eq!(resumed[1]["resumed"], json!(act));
    assert!(resumed[1].get("dispatches").is_none(), "a resend starts nothing");
    let live = answered("af_live");
    assert!(live[0]["resumed"].is_null() && live[0]["when"].is_string());
    assert_eq!(live[0]["dispatches"], json!([]));
    // rev2 F1: the run elsewhere was refused where it may act, and the question stayed open for
    // its asker's own withdrawal.
    let said_by = |prefix: &str| -> Vec<String> {
        (0..8).map(|i| answered(&format!("{prefix}{i}"))[0].to_string()).collect()
    };
    assert!(said_by("wd_there").iter().any(|b| b.contains("may act there")), "{:?}", said_by("wd_there"));
    assert!(said_by("wd_there").iter().all(|b| !b.contains("\"withdrawn\"")));
    assert!(said_by("wd").iter().any(|b| b.contains("\"withdrawn\"")), "{:?}", said_by("wd"));
    let refused = |key: &str| answered(key)[0]["error"].as_str().unwrap_or("").to_owned();
    assert!(refused("aw_stopped").contains("has already stopped: its last run returned"));
    assert!(refused("aw_returned").contains("was delegated work and has already returned"));
    assert!(refused("aw_withdrawn").contains("was withdrawn and nothing is running under it"));
    assert!(answered("aw_paused")[0]["awaiting"].is_string());
    assert!(answered("aw_running_piece")[0]["awaiting"].is_string());
    // A hand-started session's discovered work is written under what it carries, and refused in
    // Python's words under anything else.
    for written in ["sd1", "sd2"] {
        assert!(answered(written)[0]["expectation"].is_string(), "{written}");
    }
    assert!(answered("ch1")[0]["claim"].is_string(), "closed beside a challenged post");
    for asked in ["pc1", "pc2", "pc3", "pc4"] {
        assert!(answered(asked)[0]["asked_as_decision_form"].is_string(), "{asked}");
    }
    for not_asked in ["pc5", "pca", "pc6"] {
        assert!(answered(not_asked)[0]["asked_as_decision_form"].is_null(), "{not_asked}");
    }
    assert!(refused("sd3-5").contains("not a request a hand-started session recorded"));
    assert!(refused("sd3-7").contains("this execution carries no request"));
    println!("{} steps equal: {said:?}", rust_says.len());
    for want in ["may_pursue=true", "may_pursue=false", "form questions=2 warnings=true"] {
        assert!(
            said.keys().any(|k| k.starts_with(want)),
            "a step answered {want}: {said:?}"
        );
    }
    assert!(
        said.keys().any(|k| k.contains("problems=") && !k.ends_with("problems=0")),
        "a written Turn the render check found problems in: {said:?}"
    );
    // `record_outcome`: met where nothing holds it, no claim for another session, remaining work,
    // and what the learning hook ruled out, each said by both.
    let outcomes: Vec<&Value> = python_says
        .iter()
        .zip(&steps)
        .filter(|(p, s)| {
            s["op"] == "record_outcome" && p["status"] == 200 && p["body"]["replayed"].is_null()
        })
        .map(|(p, _)| p)
        .collect();
    assert!(
        outcomes
            .iter()
            .filter(|p| p["body"]["reconsideration"]["act"] == "reconsideration-offered")
            .count()
            >= 2,
        "a finished trunk's offer, written and answered again: {outcomes:?}"
    );
    // `resume_intake("all")`: both requests left for it, then (a new key) nothing.
    let swept: Vec<usize> = python_says
        .iter()
        .zip(&steps)
        .filter(|(_, s)| s["op"] == "resume_intake" && s["args"]["expectation"] == "all")
        .map(|(p, _)| p["body"]["resumed"].as_array().map_or(0, Vec::len))
        .collect();
    assert_eq!(swept, vec![2, 2, 0], "all, its resend, and nothing left");
    let reasons: BTreeSet<&str> = outcomes
        .iter()
        .flat_map(|p| p["body"]["learning"]["ruled_out"].as_array().unwrap())
        .map(|r| r["reason"].as_str().unwrap())
        .collect();
    for want in [
        "deferred",
        "within-authorization",
        "owner-authorized",
        "single-correction",
        "adapted-and-recorded",
    ] {
        assert!(reasons.contains(want), "an outcome ruled out {want}: {reasons:?}");
    }
    assert!(outcomes.iter().any(|p| p["body"]["fulfilled_by"].is_string()), "one recorded met");
    assert!(outcomes.iter().any(|p| p["body"]["reconciled"]["already"] == json!(true)));
    // ANOTHER SESSION'S REQUEST (release review A-2): a session that neither recorded nor carries
    // it records no outcome on it (o5, o6); a not-claimed outcome is the same agent's earlier
    // identity's (tests/test_session_carried.py).
    for key in ["o5", "o6"] {
        let (said, _) = python_says
            .iter()
            .zip(&steps)
            .find(|(_, s)| s["op"] == "record_outcome" && s["args"]["op_key"] == key)
            .expect(key);
        assert_eq!(said["status"], 403, "{key}: {said}");
        let why = said["body"]["error"].as_str().unwrap_or_default().to_owned()
            + said["body"]["refusal"]["why"].as_str().unwrap_or_default();
        assert!(why.contains("is not a request a hand-started session recorded"), "{key}: {said}");
    }
    assert!(outcomes.iter().any(|p| p["body"]["remaining"].as_array().is_some_and(|r| r.len() == 2)));
    // `request_input`: a wait already held answered again, and a set opened for a block.
    assert!(python_says.iter().any(|p| p["body"]["already"] == json!(true)), "a wait already held");
    let opened_in = |root: &Path| {
        rows(root)["operational"]
            .iter()
            .filter(|r| r.contains("\"response-set-opened\""))
            .count()
    };
    // The seed's sets (two for the waits, four for the fills) and the one a wait opened.
    assert_eq!(opened_in(&base), 6, "the seed's sets");
    assert_eq!(opened_in(&b), 7, "the seed's sets and the one a wait opened");
    same_rows(&a, &b);
    // The Linux node's directory a delegation named is recorded as that node names it
    // (`dl_repo_linux`), never with this server's Windows separators.
    let written: Vec<String> = rows(&b).into_values().flatten().collect();
    assert!(
        written.iter().any(|r| r.contains("/home/dev/mentis-node-test/workspace/probe-e\\\"")),
        "the child's Linux directory, as the node names it"
    );
    assert!(
        !written.iter().any(|r| r.contains("\\probe-e")),
        "no Windows-normalised Linux path"
    );

    // What Rust wrote, Python answers again from its key, and the other way round.
    let d2 = steps
        .iter()
        .position(|s| s["args"]["op_key"] == json!("d2"))
        .unwrap();
    let resend: Vec<Value> = steps[..1]
        .iter()
        .chain(&steps[3..4])
        .chain(&steps[d2..d2 + 1])
        .chain(steps.iter().filter(|s| s["args"]["op_key"] == json!("o2")))
        .cloned()
        .map(|mut s| {
            s["ids"] = json!((1..=20).map(|i| format!("x-{i}")).collect::<Vec<_>>());
            s
        })
        .collect();
    let rfile = base.with_file_name("resend.json");
    std::fs::write(&rfile, Value::from(resend.clone()).to_string()).unwrap();
    let python_again: Vec<Value> =
        serde_json::from_str(&side(&["run", b.to_str().unwrap(), rfile.to_str().unwrap()]))
            .unwrap();
    let (writer, task) = Writer::open(&a, WriterConfig::default()).unwrap();
    let rust_again: Vec<Value> = resend.iter().map(|s| rust_answer(&writer, &w, s)).collect();
    drop(writer);
    task.join();
    assert_eq!(python_again, rust_again, "a resend is answered alike, whoever wrote it");
    for got in &python_again {
        assert_eq!(got["body"]["replayed"], json!(true), "{got}");
    }
    same_rows(&a, &b);
}

#[test]
fn suitability_evidence_cost_is_independent_of_tenfold_unrelated_history() {
    let (base, ids) = seeded("suitability-tenfold");
    let s = |key: &str| ids[key].as_str().unwrap().to_owned();
    let step = json!({
        "grant": grant(&s("coach"), "E-suitability", Some(&s("plain")), &s("c1")),
        "op": "propose_suitability",
        "args": {"pattern": "gpt-*", "reasoning_max": "deep", "basis": "measured",
                 "evidence": ["opr-no-such"], "op_key": "suitability-cost"},
        "at": T0,
        "ids": (0..8).map(|n| format!("cost-{n}")).collect::<Vec<_>>()
    });
    let run = |root: &Path| {
        let w = window(root);
        let (writer, task) = Writer::open(root, WriterConfig::default()).unwrap();
        let mut best = Duration::MAX;
        let mut answer = None;
        for _ in 0..5 {
            let started = Instant::now();
            let got = rust_answer(&writer, &w, &step);
            best = best.min(started.elapsed());
            answer = Some(got);
        }
        drop(writer);
        task.join();
        (answer.unwrap(), best)
    };

    let (before, small) = run(&base);
    let grown = grow_unrelated(&base, 2_000);
    assert_eq!(grown["turns"], 2_000);
    let (after, large) = run(&base);
    assert_eq!(after, before, "unrelated history cannot change the refusal");
    eprintln!(
        "suitability evidence over +{} unrelated Turns: {:?} -> {:?}",
        grown["turns"], small, large
    );
    assert!(
        large <= small.saturating_mul(10).max(Duration::from_millis(50)),
        "tenfold unrelated-history guard: {small:?} -> {large:?}"
    );
}

#[test]
fn review_reconciliation_cost_is_independent_of_tenfold_unrelated_history() {
    let (base, ids) = seeded("review-tenfold");
    let s = |key: &str| ids[key].as_str().unwrap().to_owned();
    let probe = json!({
        "grant": grant(&s("reviewer"), "E-review", Some(&s("review_request")), &s("c1")),
        "op": "record_verdict",
        "args": {"verdict": "pass", "summary": "independent checks pass"},
        "at": T0,
        "ids": (0..12).map(|n| format!("review-cost-{n}")).collect::<Vec<_>>()
    });
    let small_root = base.with_file_name("review-small");
    let large_root = base.with_file_name("review-large");
    copy(&base, &small_root);
    copy(&base, &large_root);
    let run = |root: &Path| {
        let w = window(root);
        let (writer, task) = Writer::open(root, WriterConfig::default()).unwrap();
        let started = Instant::now();
        let answer = rust_answer(&writer, &w, &probe);
        let elapsed = started.elapsed();
        drop(writer);
        task.join();
        (answer, elapsed)
    };
    let (before, small) = run(&small_root);
    assert_eq!(before["status"], 200, "{before}");
    let written = rows(&small_root);
    let review_rows: Vec<&String> = written["operational"]
        .iter()
        .filter(|row| {
            row.contains("\"review-verdict\"")
                || row.contains("\"outcome-pending\"")
                || row.contains("\"expectation-met\"")
        })
        .collect();
    assert!(
        review_rows.iter().any(|row| {
            row.contains("\"expectation-met\"") && row.contains(&s("reviewed_claim"))
        }),
        "the pending claim was reconciled: {review_rows:#?}"
    );
    let grown = grow_unrelated(&large_root, 2_000);
    assert_eq!(grown["turns"], 2_000);
    let (after, large) = run(&large_root);
    assert_eq!(after, before, "unrelated history cannot change review completion");
    eprintln!(
        "review reconciliation over +{} unrelated Turns: {:?} -> {:?}",
        grown["turns"], small, large
    );
    assert!(
        large <= small.saturating_mul(10).max(Duration::from_millis(50)),
        "tenfold unrelated-history guard: {small:?} -> {large:?}"
    );
}

#[test]
fn adoption_lookup_cost_is_independent_of_tenfold_unrelated_history() {
    let (base, ids) = seeded("adoption-tenfold");
    let grant = session_grant(&ids, "S-adoption-cost", None);
    let w = window(&base);
    let (writer, task) = Writer::open(&base, WriterConfig::default()).unwrap();
    let recorded = rust_answer(&writer, &w, &json!({
        "grant": grant, "op": "record_material",
        "args": {"kind": "lesson", "body": {"text": "bounded adoption lookup"},
                 "basis": [ids["c1"]], "op_key": "adoption-material"},
        "at": T0, "ids": (0..12).map(|n| format!("am-{n}")).collect::<Vec<_>>()
    }));
    assert_eq!(recorded["status"], 200, "{recorded}");
    let entry = recorded["body"]["entry"].as_str().unwrap().to_owned();
    let opened = rust_answer(&writer, &w, &json!({
        "grant": grant, "op": "request_adoption",
        "args": {"entry": entry, "because": "the evidence held", "op_key": "adoption-open"},
        "at": T0 + 1.0, "ids": (0..20).map(|n| format!("ao-{n}")).collect::<Vec<_>>()
    }));
    assert_eq!(opened["status"], 200, "{opened}");
    drop(writer);
    task.join();

    let probe = json!({
        "grant": grant, "op": "request_adoption",
        "args": {"entry": entry, "because": "ask again"},
        "at": T0 + 2.0, "ids": (0..8).map(|n| format!("ap-{n}")).collect::<Vec<_>>()
    });
    let run = |root: &Path| {
        let w = window(root);
        let (writer, task) = Writer::open(root, WriterConfig::default()).unwrap();
        let mut best = Duration::MAX;
        let mut answer = None;
        for _ in 0..5 {
            let started = Instant::now();
            let got = rust_answer(&writer, &w, &probe);
            best = best.min(started.elapsed());
            answer = Some(got);
        }
        drop(writer);
        task.join();
        (answer.unwrap(), best)
    };
    let (before, small) = run(&base);
    let grown = grow_unrelated(&base, 2_000);
    assert_eq!(grown["turns"], 2_000);
    let (after, large) = run(&base);
    assert_eq!(after, before, "unrelated history cannot change the existing request");
    eprintln!(
        "adoption lookup over +{} unrelated Turns: {:?} -> {:?}",
        grown["turns"], small, large
    );
    assert!(
        large <= small.saturating_mul(10).max(Duration::from_millis(50)),
        "tenfold unrelated-history guard: {small:?} -> {large:?}"
    );
}

#[test]
fn propose_material_keeps_its_explicit_replacement_in_the_atomic_request() {
    let (base, ids) = seeded("replacement-alias");
    let grant = session_grant(&ids, "S-replacement-alias", None);
    let w = window(&base);
    let (writer, task) = Writer::open(&base, WriterConfig::default()).unwrap();
    let recorded = rust_answer(&writer, &w, &json!({
        "grant": grant, "op": "record_material",
        "args": {"kind": "lesson", "body": {"text": "measure cold caches"},
                 "basis": [ids["c1"]], "op_key": "replacement-predecessor"},
        "at": T0, "ids": (0..12).map(|n| format!("rp-{n}")).collect::<Vec<_>>()
    }));
    assert_eq!(recorded["status"], 200, "{recorded}");
    let predecessor = recorded["body"]["entry"].as_str().unwrap().to_owned();
    let proposed = rust_answer(&writer, &w, &json!({
        "grant": grant, "op": "propose_material",
        "args": {"kind": "lesson", "body": {"text": "measure warm caches"},
                 "basis": [ids["c1"]], "because": "the warm result supersedes the cold one",
                 "replaces": [predecessor], "op_key": "replacement-candidate"},
        "at": T0 + 1.0, "ids": (0..20).map(|n| format!("rc-{n}")).collect::<Vec<_>>()
    }));
    assert_eq!(proposed["status"], 200, "{proposed}");
    let candidate = proposed["body"]["entry"].as_str().unwrap();
    let request = proposed["body"]["request"].as_str().unwrap();
    drop(writer);
    task.join();

    let all = rows(&base);
    let entries = &all["entry"];
    assert!(entries.iter().any(|row| row.contains("proposes-to-supersede")
        && row.contains(candidate) && row.contains(&predecessor)),
        "the inert replacement proposal is recorded");
    assert!(entries.iter().any(|row| row.contains(request) && row.contains("replaces")
        && row.contains(&predecessor)), "the owner request carries the same predecessor");
}

#[test]
fn replacement_adoption_cost_is_independent_of_tenfold_unrelated_history() {
    let (base, ids) = seeded("replacement-tenfold");
    let grant = session_grant(&ids, "S-replacement-cost", None);
    let w = window(&base);
    let (writer, task) = Writer::open(&base, WriterConfig::default()).unwrap();
    let material = |text: &str, key: &str, prefix: &str| {
        rust_answer(&writer, &w, &json!({
            "grant": grant, "op": "record_material",
            "args": {"kind": "lesson", "body": {"text": text},
                     "basis": [ids["c1"]], "op_key": key},
            "at": T0, "ids": (0..12).map(|n| format!("{prefix}-{n}")).collect::<Vec<_>>()
        }))
    };
    let predecessor = material("the cold result", "replacement-cold", "rcold");
    let candidate = material("the warm result", "replacement-warm", "rwarm");
    assert_eq!(predecessor["status"], 200, "{predecessor}");
    assert_eq!(candidate["status"], 200, "{candidate}");
    let predecessor = predecessor["body"]["entry"].as_str().unwrap().to_owned();
    let candidate = candidate["body"]["entry"].as_str().unwrap().to_owned();
    drop(writer);
    task.join();

    let small_root = base.with_file_name("replacement-small");
    let large_root = base.with_file_name("replacement-large");
    copy(&base, &small_root);
    copy(&base, &large_root);
    let probe = json!({
        "grant": grant, "op": "request_adoption",
        "args": {"entry": candidate, "because": "the warm result supersedes the cold one",
                 "replaces": [predecessor]},
        "at": T0 + 1.0, "ids": (0..16).map(|n| format!("rr-{n}")).collect::<Vec<_>>()
    });
    let run = |root: &Path| {
        let w = window(root);
        let (writer, task) = Writer::open(root, WriterConfig::default()).unwrap();
        let started = Instant::now();
        let answer = rust_answer(&writer, &w, &probe);
        let elapsed = started.elapsed();
        drop(writer);
        task.join();
        (answer, elapsed)
    };
    let (before, small) = run(&small_root);
    assert_eq!(before["status"], 200, "{before}");
    let grown = grow_unrelated(&large_root, 2_000);
    assert_eq!(grown["turns"], 2_000);
    let (after, large) = run(&large_root);
    assert_eq!(after, before, "unrelated history cannot change the replacement request");
    eprintln!(
        "replacement adoption over +{} unrelated Turns: {:?} -> {:?}",
        grown["turns"], small, large
    );
    assert!(
        large <= small.saturating_mul(10).max(Duration::from_millis(50)),
        "tenfold unrelated-history guard: {small:?} -> {large:?}"
    );
}

#[test]
fn revision_adoption_cost_is_independent_of_tenfold_unrelated_history() {
    let (base, ids) = seeded("revision-tenfold");
    let grant = session_grant(&ids, "S-revision-cost", None);
    let w = window(&base);
    let (writer, task) = Writer::open(&base, WriterConfig::default()).unwrap();
    let predecessor = rust_answer(&writer, &w, &json!({
        "grant": grant, "op": "record_material",
        "args": {"kind": "lesson", "body": {"text": "warm once"},
                 "basis": [ids["c1"]], "op_key": "revision-predecessor"},
        "at": T0, "ids": (0..12).map(|n| format!("rvp-{n}")).collect::<Vec<_>>()
    }));
    assert_eq!(predecessor["status"], 200, "{predecessor}");
    let predecessor = predecessor["body"]["entry"].as_str().unwrap().to_owned();
    drop(writer);
    task.join();

    let small_root = base.with_file_name("revision-small");
    let large_root = base.with_file_name("revision-large");
    copy(&base, &small_root);
    copy(&base, &large_root);
    let probe = json!({
        "grant": grant, "op": "request_adoption",
        "args": {"of": predecessor, "body": {"text": "warm twice"},
                 "because": "the second pass stabilizes it"},
        "at": T0 + 1.0, "ids": (0..20).map(|n| format!("rvr-{n}")).collect::<Vec<_>>()
    });
    let run = |root: &Path| {
        let w = window(root);
        let (writer, task) = Writer::open(root, WriterConfig::default()).unwrap();
        let started = Instant::now();
        let answer = rust_answer(&writer, &w, &probe);
        let elapsed = started.elapsed();
        drop(writer);
        task.join();
        (answer, elapsed)
    };
    let (before, small) = run(&small_root);
    assert_eq!(before["status"], 200, "{before}");
    let grown = grow_unrelated(&large_root, 2_000);
    assert_eq!(grown["turns"], 2_000);
    let (after, large) = run(&large_root);
    assert_eq!(after, before, "unrelated history cannot change the revision request");
    eprintln!(
        "revision adoption over +{} unrelated Turns: {:?} -> {:?}",
        grown["turns"], small, large
    );
    assert!(
        large <= small.saturating_mul(10).max(Duration::from_millis(50)),
        "tenfold unrelated-history guard: {small:?} -> {large:?}"
    );
}

#[test]
fn conversation_open_authority_cost_is_independent_of_tenfold_unrelated_history() {
    let (base, ids) = seeded("conversation-open-tenfold");
    let s = |key: &str| ids[key].as_str().unwrap().to_owned();
    let mut grant = grant(&s("coach"), "E-open-cost", Some(&s("narrowed")), &s("c1"));
    grant["scope"] = json!("organising");
    let probe = json!({
        "grant": grant, "op": "open_conversation",
        "args": {"name": "Must remain refused"}, "at": T0,
        "ids": (0..8).map(|n| format!("co-{n}")).collect::<Vec<_>>()
    });
    let small_root = base.with_file_name("conversation-open-small");
    let large_root = base.with_file_name("conversation-open-large");
    copy(&base, &small_root);
    copy(&base, &large_root);
    let run = |root: &Path| {
        let w = window(root);
        let (writer, task) = Writer::open(root, WriterConfig::default()).unwrap();
        let started = Instant::now();
        let answer = rust_answer(&writer, &w, &probe);
        let elapsed = started.elapsed();
        drop(writer);
        task.join();
        (answer, elapsed)
    };
    let (before, small) = run(&small_root);
    assert_eq!(before["status"], 200, "{before}");
    let grown = grow_unrelated(&large_root, 2_000);
    assert_eq!(grown["turns"], 2_000);
    let (after, large) = run(&large_root);
    assert_eq!(after, before, "unrelated history cannot change current authority");
    eprintln!(
        "conversation-open authority over +{} unrelated Turns: {:?} -> {:?}",
        grown["turns"], small, large
    );
    assert!(
        large <= small.saturating_mul(10).max(Duration::from_millis(50)),
        "tenfold unrelated-history guard: {small:?} -> {large:?}"
    );
}

#[test]
fn session_topic_place_cost_is_independent_of_tenfold_unrelated_history() {
    let (base, ids) = seeded("topic-place-tenfold");
    let grant = session_grant(&ids, "S-topic-cost", None);
    let w = window(&base);
    let (writer, task) = Writer::open(&base, WriterConfig::default()).unwrap();
    let opened = rust_answer(&writer, &w, &json!({
        "grant": grant, "op": "open_conversation",
        "args": {"name": "Topic cost home", "op_key": "topic-home"}, "at": T0,
        "ids": (0..8).map(|n| format!("th-{n}")).collect::<Vec<_>>()
    }));
    assert_eq!(opened["status"], 200, "{opened}");
    let conversation = opened["body"]["conversation"].as_str().unwrap().to_owned();
    drop(writer);
    task.join();

    let small_root = base.with_file_name("topic-place-small");
    let large_root = base.with_file_name("topic-place-large");
    copy(&base, &small_root);
    copy(&base, &large_root);
    let probe = json!({
        "grant": grant, "op": "open_topic",
        "args": {"conversation": conversation, "name": "Bounded topic"}, "at": T0 + 1.0,
        "ids": (0..8).map(|n| format!("tp-{n}")).collect::<Vec<_>>()
    });
    let run = |root: &Path| {
        let w = window(root);
        let (writer, task) = Writer::open(root, WriterConfig::default()).unwrap();
        let started = Instant::now();
        let answer = rust_answer(&writer, &w, &probe);
        let elapsed = started.elapsed();
        drop(writer);
        task.join();
        (answer, elapsed)
    };
    let (before, small) = run(&small_root);
    assert_eq!(before["status"], 200, "{before}");
    let grown = grow_unrelated(&large_root, 2_000);
    assert_eq!(grown["turns"], 2_000);
    let (after, large) = run(&large_root);
    assert_eq!(after, before, "unrelated history cannot change the session's place");
    eprintln!(
        "session Topic place over +{} unrelated Turns: {:?} -> {:?}",
        grown["turns"], small, large
    );
    assert!(
        large <= small.saturating_mul(10).max(Duration::from_millis(50)),
        "tenfold unrelated-history guard: {small:?} -> {large:?}"
    );
}

#[test]
fn summon_participant_cost_is_independent_of_tenfold_unrelated_history() {
    let (base, ids) = seeded("summon-tenfold");
    let s = |key: &str| ids[key].as_str().unwrap().to_owned();
    let mut grant = grant(&s("coach"), "E-summon-cost", Some(&s("plain")), &s("c1"));
    grant["scope"] = json!("organising");
    let probe = json!({
        "grant": grant, "op": "summon_participant",
        "args": {"alias": "TenfoldParticipant"}, "at": T0,
        "ids": (0..8).map(|n| format!("sm-{n}")).collect::<Vec<_>>()
    });
    let small_root = base.with_file_name("summon-small");
    let large_root = base.with_file_name("summon-large");
    copy(&base, &small_root);
    copy(&base, &large_root);
    let run = |root: &Path| {
        let w = window(root);
        let (writer, task) = Writer::open(root, WriterConfig::default()).unwrap();
        let started = Instant::now();
        let answer = rust_answer(&writer, &w, &probe);
        let elapsed = started.elapsed();
        drop(writer);
        task.join();
        (answer, elapsed)
    };
    let (before, small) = run(&small_root);
    assert_eq!(before["status"], 200, "{before}");
    let grown = grow_unrelated(&large_root, 2_000);
    assert_eq!(grown["turns"], 2_000);
    let (after, large) = run(&large_root);
    assert_eq!(after, before, "unrelated history cannot change summon behavior");
    eprintln!(
        "summon_participant over +{} unrelated Turns: {:?} -> {:?}",
        grown["turns"], small, large
    );
    assert!(
        large <= small.saturating_mul(10).max(Duration::from_millis(50)),
        "tenfold unrelated-history guard: {small:?} -> {large:?}"
    );
}

#[test]
fn attach_follow_up_cost_is_independent_of_tenfold_unrelated_history() {
    let (base, ids) = seeded("follow-up-tenfold");
    let s = |key: &str| ids[key].as_str().unwrap().to_owned();
    let grant = grant(&s("coach"), "E-fu-cost", Some(&s("free")), &s("c1"));
    let probe = json!({
        "grant": grant, "op": "attach_follow_up",
        "args": {"work": s("plain"), "because": "cost check"}, "at": T0,
        "ids": (0..8).map(|n| format!("fu-{n}")).collect::<Vec<_>>()
    });
    let small_root = base.with_file_name("fu-small");
    let large_root = base.with_file_name("fu-large");
    copy(&base, &small_root);
    copy(&base, &large_root);
    let run = |root: &Path| {
        let w = window(root);
        let (writer, task) = Writer::open(root, WriterConfig::default()).unwrap();
        let started = Instant::now();
        let answer = rust_answer(&writer, &w, &probe);
        let elapsed = started.elapsed();
        drop(writer);
        task.join();
        (answer, elapsed)
    };
    let (before, small) = run(&small_root);
    assert_eq!(before["status"], 200, "{before}");
    let grown = grow_unrelated(&large_root, 2_000);
    assert_eq!(grown["turns"], 2_000);
    let (after, large) = run(&large_root);
    assert_eq!(after, before, "unrelated history cannot change follow-up behavior");
    eprintln!(
        "attach_follow_up over +{} unrelated Turns: {:?} -> {:?}",
        grown["turns"], small, large
    );
    assert!(
        large <= small.saturating_mul(10).max(Duration::from_millis(50)),
        "tenfold unrelated-history guard: {small:?} -> {large:?}"
    );
}

#[test]
fn concurrent_follow_ups_of_one_key_are_recorded_once() {
    sixteen_at_once(
        "concurrent-follow-up",
        |ids| {
            let s = |k: &str| ids[k].as_str().unwrap().to_owned();
            let grant = grant(&s("coach"), "E-conc-fu", Some(&s("free")), &s("c1"));
            (
                grant,
                json!({"work": ids["plain"], "op_key": "same"}),
            )
        },
        "attach_follow_up",
        "follow-up-attached",
    );
}

#[test]
fn change_workflow_cost_is_independent_of_tenfold_unrelated_history() {
    let (base, ids) = seeded("cw-tenfold");
    let s = |k: &str| ids[k].as_str().unwrap().to_owned();
    let mut g = grant(&s("coach"), "E-cw-tenfold", Some(&s("coord_req")), &s("c1"));
    g["operations"] = json!(["coordinate"]);
    let probe = json!({
        "grant": g,
        "op": "change_workflow",
        "args": {
            "workflow": s("workflow"),
            "because": "benchmarking workflow change across history",
            "evidence": [s("finding")],
            "op_key": "cw-probe"
        },
        "at": T0,
        "ids": (0..8).map(|n| format!("cw-{n}")).collect::<Vec<_>>()
    });
    let small_root = base.with_file_name("cw-small");
    let large_root = base.with_file_name("cw-large");
    copy(&base, &small_root);
    copy(&base, &large_root);
    let run = |root: &Path| {
        let w = window(root);
        let (writer, task) = Writer::open(root, WriterConfig::default()).unwrap();
        let started = Instant::now();
        let answer = rust_answer(&writer, &w, &probe);
        let elapsed = started.elapsed();
        drop(writer);
        task.join();
        (answer, elapsed)
    };
    let (before, small) = run(&small_root);
    assert_eq!(before["status"], 200, "{before}");
    let grown = grow_unrelated(&large_root, 2_000);
    assert_eq!(grown["turns"], 2_000);
    let (after, large) = run(&large_root);
    assert_eq!(after, before, "unrelated history cannot change workflow change behavior");
    eprintln!(
        "change_workflow over +{} unrelated Turns: {:?} -> {:?}",
        grown["turns"], small, large
    );
    assert!(
        large <= small.saturating_mul(10).max(Duration::from_millis(50)),
        "tenfold unrelated-history guard: {small:?} -> {large:?}"
    );
}

#[test]
fn concurrent_workflow_changes_of_one_key_are_recorded_once() {
    sixteen_at_once(
        "concurrent-workflow-change",
        |ids| {
            let s = |k: &str| ids[k].as_str().unwrap().to_owned();
            let mut g = grant(&s("coach"), "E-conc-wc", Some(&s("coord_req")), &s("c1"));
            g["operations"] = json!(["coordinate"]);
            (
                g,
                json!({
                    "workflow": ids["workflow"],
                    "because": "switch to review workflow",
                    "evidence": [ids["finding"]],
                    "op_key": "same",
                }),
            )
        },
        "change_workflow",
        "expectation-assigned",
    );
}

#[test]
fn anchor_cost_is_independent_of_tenfold_unrelated_history() {
    let (base, ids) = seeded("an-tenfold");
    let s = |k: &str| ids[k].as_str().unwrap().to_owned();
    let g = grant(&s("coach"), "E-an-tenfold", Some(&s("plain")), &s("c1"));
    let probe = json!({
        "grant": g,
        "op": "anchor",
        "args": {
            "version": s("block_post"),
            "type": "version",
            "op_key": "an-probe"
        },
        "at": T0,
        "ids": (0..8).map(|n| format!("an-{n}")).collect::<Vec<_>>()
    });
    let small_root = base.with_file_name("an-small");
    let large_root = base.with_file_name("an-large");
    copy(&base, &small_root);
    copy(&base, &large_root);
    let run = |root: &Path| {
        let w = window(root);
        let (writer, task) = Writer::open(root, WriterConfig::default()).unwrap();
        let started = Instant::now();
        let answer = rust_answer(&writer, &w, &probe);
        let elapsed = started.elapsed();
        drop(writer);
        task.join();
        (answer, elapsed)
    };
    let (before, small) = run(&small_root);
    assert_eq!(before["status"], 200, "{before}");
    let grown = grow_unrelated(&large_root, 2_000);
    assert_eq!(grown["turns"], 2_000);
    let (after, large) = run(&large_root);
    assert_eq!(after, before, "unrelated history cannot change anchor behavior");
    eprintln!(
        "anchor over +{} unrelated Turns: {:?} -> {:?}",
        grown["turns"], small, large
    );
    assert!(
        large <= small.saturating_mul(10).max(Duration::from_millis(50)),
        "tenfold unrelated-history guard: {small:?} -> {large:?}"
    );
}

#[test]
fn concurrent_anchors_of_one_key_are_recorded_once() {
    sixteen_at_once(
        "concurrent-anchor",
        |ids| {
            let s = |k: &str| ids[k].as_str().unwrap().to_owned();
            let g = grant(&s("coach"), "E-conc-an", Some(&s("plain")), &s("c1"));
            (
                g,
                json!({
                    "version": ids["block_post"],
                    "type": "version",
                    "op_key": "same-anchor",
                }),
            )
        },
        "anchor",
        "anchor-created",
    );
}

#[test]
fn deep_dive_cost_is_independent_of_tenfold_unrelated_history() {
    let (base, ids) = seeded("dd-tenfold");
    let s = |k: &str| ids[k].as_str().unwrap().to_owned();
    let anchor_step = json!({
        "grant": grant(&s("coach"), "E-dd-an", Some(&s("plain")), &s("c1")),
        "op": "anchor",
        "args": {
            "version": s("block_post"),
            "type": "version",
            "op_key": "an-base"
        },
        "at": T0,
        "ids": (0..8).map(|n| format!("an-base-{n}")).collect::<Vec<_>>()
    });
    let w_base = window(&base);
    let (writer, task) = Writer::open(&base, WriterConfig::default()).unwrap();
    let an_ans = rust_answer(&writer, &w_base, &anchor_step);
    drop(writer);
    task.join();
    assert_eq!(an_ans["status"], 200, "{an_ans}");
    let anchor_id = an_ans["body"]["anchor"].as_str().unwrap().to_owned();

    let mut g = grant(&s("coach"), "E-dd-tenfold", Some(&s("plain")), &s("c1"));
    g["scope"] = json!("organising");
    let probe = json!({
        "grant": g,
        "op": "deep_dive",
        "args": {
            "anchor": anchor_id,
            "why": "benchmarking deep dive across history",
            "op_key": "dd-probe"
        },
        "at": T0 + 10.0,
        "ids": (0..16).map(|n| format!("dd-{n}")).collect::<Vec<_>>()
    });
    let small_root = base.with_file_name("dd-small");
    let large_root = base.with_file_name("dd-large");
    copy(&base, &small_root);
    copy(&base, &large_root);
    let run = |root: &Path| {
        let w = window(root);
        let (writer, task) = Writer::open(root, WriterConfig::default()).unwrap();
        let started = Instant::now();
        let answer = rust_answer(&writer, &w, &probe);
        let elapsed = started.elapsed();
        drop(writer);
        task.join();
        (answer, elapsed)
    };
    let (before, small) = run(&small_root);
    assert_eq!(before["status"], 200, "{before}");
    let grown = grow_unrelated(&large_root, 2_000);
    assert_eq!(grown["turns"], 2_000);
    let (after, large) = run(&large_root);
    assert_eq!(after, before, "unrelated history cannot change deep_dive behavior");
    eprintln!(
        "deep_dive over +{} unrelated Turns: {:?} -> {:?}",
        grown["turns"], small, large
    );
    assert!(
        large <= small.saturating_mul(10).max(Duration::from_millis(50)),
        "tenfold unrelated-history guard: {small:?} -> {large:?}"
    );
}

#[test]
fn concurrent_deep_dives_of_one_key_are_recorded_once() {
    let (base, ids) = seeded("concurrent-deep-dive");
    let s = |k: &str| ids[k].as_str().unwrap().to_owned();
    let anchor_step = json!({
        "grant": grant(&s("coach"), "E-conc-an", Some(&s("plain")), &s("c1")),
        "op": "anchor",
        "args": {
            "version": s("block_post"),
            "type": "version",
            "op_key": "an-conc"
        },
        "at": T0,
        "ids": (0..8).map(|n| format!("an-conc-{n}")).collect::<Vec<_>>()
    });
    let w_base = window(&base);
    let (writer, task) = Writer::open(&base, WriterConfig::default()).unwrap();
    let an_ans = rust_answer(&writer, &w_base, &anchor_step);
    drop(writer);
    task.join();
    assert_eq!(an_ans["status"], 200, "{an_ans}");
    let anchor_id = an_ans["body"]["anchor"].as_str().unwrap().to_owned();

    let mut g = grant(&s("coach"), "E-conc-dd", Some(&s("plain")), &s("c1"));
    g["scope"] = json!("organising");
    let w = window(&base);
    let (writer, task) = Writer::open(&base, WriterConfig::default()).unwrap();
    let writer = Arc::new(writer);
    let answers: Vec<Value> = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..16)
            .map(|i| {
                let (writer, w, g, aid) = (writer.clone(), w.clone(), g.clone(), anchor_id.clone());
                scope.spawn(move || {
                    let step = json!({
                        "grant": g,
                        "op": "deep_dive",
                        "args": {
                            "anchor": aid,
                            "why": "concurrent dive exploration",
                            "op_key": "same-deep-dive"
                        },
                        "at": T0 + 10.0,
                        "ids": (0..16).map(|n| format!("dd{i:02}-{n}")).collect::<Vec<_>>()
                    });
                    rust_answer(&writer, &w, &step)
                })
            })
            .collect();
        handles.into_iter().map(|h| h.join().unwrap()).collect()
    });
    drop(writer);
    task.join();
    let ran: Vec<&Value> = answers
        .iter()
        .filter(|a| a["body"].get("replayed").is_none())
        .collect();
    assert_eq!(ran.len(), 1, "one send ran: {answers:?}");
    for a in &answers {
        assert_eq!(a["status"], 200, "{a}");
        assert_eq!(
            a["body"]["conversation"], ran[0]["body"]["conversation"],
            "every send names one child Conversation"
        );
        assert_eq!(
            a["body"]["opening_turn"], ran[0]["body"]["opening_turn"],
            "every send names one opening Turn"
        );
    }
    let counted = rows(&base)["operational"]
        .iter()
        .filter(|r| r.contains("\"conversation-opened\"") && r.contains("concurrent dive exploration"))
        .count();
    assert_eq!(counted, 1, "one conversation-opened act recorded");
}

#[test]
fn concurrent_sends_of_one_key_are_recorded_once() {
    let (base, ids) = seeded("concurrent");
    let s = |k: &str| ids[k].as_str().unwrap().to_owned();
    let g = grant(&s("coach"), "E-plain", Some(&s("plain")), &s("c1"));
    let w = window(&base);
    let (writer, task) = Writer::open(&base, WriterConfig::default()).unwrap();
    let writer = Arc::new(writer);
    let answers: Vec<Value> = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..16)
            .map(|i| {
                let (writer, w, g) = (writer.clone(), w.clone(), g.clone());
                scope.spawn(move || {
                    let step = json!({"grant": g, "op": "record_discovered_work",
                        "args": rdw("found at once", "same-key"), "at": T0,
                        "ids": (0..8).map(|n| format!("c{i:02}-{n}")).collect::<Vec<_>>()});
                    rust_answer(&writer, &w, &step)
                })
            })
            .collect();
        handles.into_iter().map(|h| h.join().unwrap()).collect()
    });
    drop(writer);
    task.join();
    let ran: Vec<&Value> = answers
        .iter()
        .filter(|a| a["body"].get("replayed").is_none())
        .collect();
    assert_eq!(ran.len(), 1, "one send ran: {answers:?}");
    for a in &answers {
        assert_eq!(a["status"], 200);
        assert_eq!(a["body"]["turn"], ran[0]["body"]["turn"], "every send names one Turn");
    }
    let counted = rows(&base)["operational"]
        .iter()
        .filter(|r| r.contains("\"work-discovered\"") && r.contains("found at once"))
        .count();
    assert_eq!(counted, 1, "one finding recorded");
}

#[test]
fn concurrent_asks_of_one_key_make_one_form() {
    let (base, ids) = seeded("concurrent-ask");
    let s = |k: &str| ids[k].as_str().unwrap().to_owned();
    let g = grant(&s("coach"), "E-ask", Some(&s("plain")), &s("c1"));
    let w = window(&base);
    let (writer, task) = Writer::open(&base, WriterConfig::default()).unwrap();
    let writer = Arc::new(writer);
    let answers: Vec<Value> = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..16)
            .map(|i| {
                let (writer, w, g) = (writer.clone(), w.clone(), g.clone());
                scope.spawn(move || {
                    let step = json!({"grant": g, "op": "request_decision",
                        "args": one_choice("same-ask"), "at": T0,
                        "ids": (0..8).map(|n| format!("q{i:02}-{n}")).collect::<Vec<_>>()});
                    rust_answer(&writer, &w, &step)
                })
            })
            .collect();
        handles.into_iter().map(|h| h.join().unwrap()).collect()
    });
    drop(writer);
    task.join();
    let ran: Vec<&Value> = answers
        .iter()
        .filter(|a| a["body"].get("replayed").is_none())
        .collect();
    assert_eq!(ran.len(), 1, "one send ran: {answers:?}");
    for a in &answers {
        assert_eq!(a["status"], 200, "{a}");
        assert_eq!(a["body"]["form"], ran[0]["body"]["form"], "every send names one form");
    }
    let counted = rows(&base)["operational"]
        .iter()
        .filter(|r| r.contains("\"decision-form\""))
        .count();
    // The seeded Brain holds one form already (f7's).
    assert_eq!(counted, 2, "one form recorded");
}

#[test]
fn concurrent_contributions_of_one_key_are_recorded_once() {
    let (base, ids) = seeded("concurrent-contribute");
    let g = session_grant(&ids, "S-44444444-dddd", Some("devbox"));
    let w = window(&base);
    let (writer, task) = Writer::open(&base, WriterConfig::default()).unwrap();
    let writer = Arc::new(writer);
    let answers: Vec<Value> = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..16)
            .map(|i| {
                let (writer, w, g) = (writer.clone(), w.clone(), g.clone());
                scope.spawn(move || {
                    let step = json!({"grant": g, "op": "contribute",
                        "args": {"kind": "proposed-work", "text": "at once", "op_key": "same"},
                        "at": T0, "ids": (0..8).map(|n| format!("k{i:02}-{n}")).collect::<Vec<_>>()});
                    rust_answer(&writer, &w, &step)
                })
            })
            .collect();
        handles.into_iter().map(|h| h.join().unwrap()).collect()
    });
    drop(writer);
    task.join();
    let ran = answers.iter().filter(|a| a["body"].get("replayed").is_none()).count();
    assert_eq!(ran, 1, "one send ran: {answers:?}");
    for a in &answers {
        assert_eq!(a["status"], 200, "{a}");
        assert_eq!(a["body"]["turn"], answers[0]["body"]["turn"], "every send names one Turn");
    }
    let counted = rows(&base)["operational"]
        .iter()
        .filter(|r| r.contains("\"contribution-recorded\""))
        .count();
    assert_eq!(counted, 1, "one contribution recorded");
}

/// Sixteen sends of one op key, at once, through one writer: one ran, the rest replay it, and one
/// more `act` is recorded.
fn sixteen_at_once(name: &str, make: impl Fn(&Value) -> (Value, Value), op: &str, act: &str) {
    let (base, ids) = seeded(name);
    let (g, args) = make(&ids);
    let quoted = format!("\"{act}\"");
    let before = rows(&base)["operational"].iter().filter(|r| r.contains(&quoted)).count();
    let w = window(&base);
    let (writer, task) = Writer::open(&base, WriterConfig::default()).unwrap();
    let writer = Arc::new(writer);
    let answers: Vec<Value> = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..16)
            .map(|i| {
                let (writer, w, g, args) = (writer.clone(), w.clone(), g.clone(), args.clone());
                scope.spawn(move || {
                    let step = json!({"grant": g, "op": op, "args": args, "at": T0,
                        "token": format!("token-{i:02}"),
                        "ids": (0..8).map(|n| format!("m{i:02}-{n}")).collect::<Vec<_>>()});
                    rust_answer(&writer, &w, &step)
                })
            })
            .collect();
        handles.into_iter().map(|h| h.join().unwrap()).collect()
    });
    drop(writer);
    task.join();
    let ran = answers.iter().filter(|a| a["body"].get("replayed").is_none()).count();
    assert_eq!(ran, 1, "one send ran: {answers:?}");
    for a in &answers {
        assert_eq!(a["status"], 200, "{a}");
        assert_eq!(a["body"]["turn"], answers[0]["body"]["turn"], "every send names one Turn");
    }
    let counted = rows(&base)["operational"].iter().filter(|r| r.contains(&quoted)).count();
    assert_eq!(counted, before + 1, "one {act} recorded");
}

#[test]
fn concurrent_requests_of_one_key_are_recorded_once() {
    sixteen_at_once(
        "concurrent-request",
        |ids| {
            (
                session_grant(ids, "S-55555555-eeee", Some("devbox")),
                json!({"conversation": ids["c1"], "text": "at once", "op_key": "same"}),
            )
        },
        "record_request",
        "manual-session-request-recorded",
    );
}

#[test]
fn concurrent_take_ups_of_one_key_are_recorded_once() {
    sixteen_at_once(
        "concurrent-take-up",
        |ids| {
            (
                session_grant(ids, "S-66666666-ffff", None),
                json!({"expectation": ids["t_free"], "under": ids["s_req"], "op_key": "same"}),
            )
        },
        "take_up",
        "expectation-assigned",
    );
}

#[test]
fn concurrent_waits_of_one_key_are_recorded_once() {
    sixteen_at_once(
        "concurrent-input",
        |ids| {
            let s = |k: &str| ids[k].as_str().unwrap().to_owned();
            (
                grant(&s("coach"), "E-wait", Some(&s("plain")), &s("c1")),
                json!({"set": ids["cutover"], "op_key": "same"}),
            )
        },
        "request_input",
        "input-requested",
    );
}

#[test]
fn concurrent_outcomes_of_one_key_are_recorded_once() {
    sixteen_at_once(
        "concurrent-outcome",
        |ids| {
            (
                session_grant(ids, "S-88888888-hhhh", Some("devbox")),
                json!({"expectation": ids["s_close"], "result": "done", "outcome": "at once",
                       "op_key": "same"}),
            )
        },
        "record_outcome",
        "manual-session-outcome-recorded",
    );
}

#[test]
fn concurrent_summons_of_one_key_are_recorded_once() {
    sixteen_at_once(
        "concurrent-summon",
        |ids| {
            let s = |k: &str| ids[k].as_str().unwrap().to_owned();
            let mut grant = grant(&s("coach"), "E-summon-conc", Some(&s("plain")), &s("c1"));
            grant["scope"] = json!("organising");
            (
                grant,
                json!({"alias": "ConcRunner", "conversation": ids["c1"], "op_key": "same"}),
            )
        },
        "summon_participant",
        "participant-summoned",
    );
}

/// The first `contribute` on a Brain that has no Contributions Conversation yet opens it (the
/// Conversation, the owner joined, the Brain-wide key remembered, the opened act), then records
/// the contribution; a second contribution reuses it. Every answer and row is Python's, and
/// nothing is forwarded.
#[test]
fn the_first_contribution_on_a_fresh_brain_opens_the_conversation_as_python_does() {
    let (base, ids) = seeded_with("fresh-contribute", &["fresh"]);
    let (a, b) = (base.with_file_name("fresh-python"), base.with_file_name("fresh-rust"));
    copy(&base, &a);
    copy(&base, &b);
    let cli = session_grant(&ids, "S-33333333-cccc", Some("devbox"));
    let mut steps: Vec<Value> = Vec::new();
    for (n, args) in [
        json!({"kind": "observation", "text": "first seen", "op_key": "fc1"}),
        json!({"kind": "proposed-work", "text": "then this", "op_key": "fc2",
               "authorized_by": {"source": "owner-in-chat"}}),
        json!({"kind": "finding", "text": "it recurs", "op_key": "fc3"}),
        json!({"kind": "observation", "text": "first seen", "op_key": "fc1"}),
    ]
    .into_iter()
    .enumerate()
    {
        steps.push(json!({"grant": cli, "op": "contribute", "args": args, "at": T0 + n as f64,
            "ids": (0..40).map(|i| format!("ent-fc{n}{i:08x}")).collect::<Vec<_>>()}));
    }
    let file = base.with_file_name("fresh-steps.json");
    std::fs::write(&file, Value::from(steps.clone()).to_string()).unwrap();
    let python_says: Vec<Value> = serde_json::from_str(&side(&[
        "run",
        a.to_str().unwrap(),
        file.to_str().unwrap(),
    ]))
    .unwrap();
    let w = window(&b);
    let (writer, task) = Writer::open(&b, WriterConfig::default()).unwrap();
    for (n, step) in steps.iter().enumerate() {
        let got = rust_answer(&writer, &w, step);
        assert!(got.get("forwarded").is_none(), "step {n}: {got}");
        assert_eq!(got, python_says[n], "step {n}");
    }
    drop(writer);
    task.join();
    same_rows(&a, &b);
}

/// An open challenge to material that could govern work (here the Persona): which of it a
/// session's brief supplies is the composition's, now native (`learning::brief_governance`), so
/// the learning hook's `_contested` is answered as Python answers it -- the same answer and the
/// same rows. (A challenge to a post is native too: `ch1` in the parity script.)
#[test]
fn an_open_challenge_to_governing_material_is_read_as_python_reads_it() {
    let (base, ids) = seeded_with("disputed", &["disputed"]);
    let python_copy = base.with_file_name("disputed-python");
    copy(&base, &python_copy);
    let cli = session_grant(&ids, "S-99999999-iiii", Some("devbox"));
    let step = json!({"grant": cli, "op": "record_outcome",
        "args": {"expectation": ids["s_close"], "result": "done", "outcome": "closed",
                 "op_key": "d1"},
        "at": T0, "ids": (0..20).map(|n| format!("d-{n}")).collect::<Vec<_>>()});
    let file = base.with_file_name("disputed-steps.json");
    std::fs::write(&file, Value::from(vec![step.clone()]).to_string()).unwrap();
    let python_says: Vec<Value> = serde_json::from_str(&side(&[
        "run",
        python_copy.to_str().unwrap(),
        file.to_str().unwrap(),
    ]))
    .unwrap();
    let w = window(&base);
    let (writer, task) = Writer::open(&base, WriterConfig::default()).unwrap();
    let got = rust_answer(&writer, &w, &step);
    drop(writer);
    task.join();
    assert!(got.get("forwarded").is_none(), "{got}");
    assert_eq!(got, python_says[0]);
    same_rows(&python_copy, &base);
}

/// A session's outcome whose claim isn't simply met: short of met (what can continue a partial
/// one, or that nothing will), met but held pending (an open question, work still running, a
/// review its Workflow requires), and presenting work for approval (asked on the outcome's post,
/// an existing form bound, each refusal answered with nothing written and its key unspent) --
/// every answer and row Python's.
#[test]
fn an_outcome_held_short_of_met_or_presenting_work_is_recorded_as_python_records_it() {
    let (base, ids) = seeded_with("outcome-claims", &["closing"]);
    let (a, b) = (base.with_file_name("claims-python"), base.with_file_name("claims-rust"));
    copy(&base, &a);
    copy(&base, &b);
    let s = |k: &str| ids[k].as_str().unwrap().to_owned();
    let h = |k: &str| ids["held"][k].as_str().unwrap().to_owned();
    let cli = session_grant(&ids, "S-33333333-cccc", Some("devbox"));
    let other = json!({"participant": ids["other_session"], "instance": "S-77777777-gggg",
                       "runtime": "codex", "scope": "manual-session", "operations": null,
                       "expectation": null, "conversation": null, "host": null, "delivered": []});
    let close = |exp: String, result: &str, key: &str| {
        json!({"expectation": exp, "result": result, "outcome": format!("Said {key}."),
               "op_key": key})
    };
    let mut steps: Vec<Value> = Vec::new();
    let mut step = |g: &Value, args: Value| {
        let n = steps.len() + 1;
        // (A form an approval names is an `opr-` id, as the record mints them; an outcome's
        // writes before it are the Turn, then acts.)
        steps.push(json!({"grant": g, "op": "record_outcome", "args": args, "at": T0 + n as f64,
                          "ids": (0..40).map(|i| format!("opr-{n:06}{i:06x}")).collect::<Vec<_>>()}));
        n
    };
    // Short of met: nothing will continue it; the owner is waited on; its handed work runs.
    step(&cli, close(s("s_close"), "partial", "sh1"));
    let mut waited = close(h("tried"), "partial", "sh2");
    waited["owner_wait"] = json!("  the owner's\nmerge ");
    waited["references"] = json!(["a note", "  ", {"ref": s("plain")}]);
    step(&cli, waited);
    step(&cli, close(h("handed"), "partial", "sh3"));
    step(&cli, close(h("asked"), "partial", "sh4"));
    step(&cli, close(h("tried"), "failed", "sh5"));
    step(&cli, close(h("tried"), "blocked", "sh6"));
    step(&cli, close(s("s_changed"), "abandoned", "sh7"));
    let mut empty_wait = close(s("s_child"), "partial", "sh8");
    empty_wait["owner_wait"] = json!("   ");
    empty_wait["remaining"] = json!(["the rest of it"]);
    step(&cli, empty_wait);
    // Met, and held: questions open, handed work running, a review required; said again, a
    // second claim is held the same way, and a resend answers the first.
    step(&cli, close(h("asked"), "done", "pe1"));
    step(&cli, close(h("asked"), "done", "pe2"));
    step(&cli, close(h("asked"), "done", "pe1"));
    step(&cli, close(h("handed"), "done", "pe3"));
    step(&cli, close(h("reviewed"), "done", "pe4"));
    step(&cli, close(h("plain_one"), "done", "pe5"));
    step(&cli, close(h("plain_one"), "partial", "pe6"));
    // The review its Workflow requires, or not, as `review_required` reads the request natively:
    // held where it is not itself review work, met where it is (by its words read whole, by a
    // `review_of` that isn't an id, never by a Persona a later delegation replaced).
    for (k, key) in [("rr_build", "rr1"), ("rr_parts", "rr2"), ("rr_review_of", "rr3"), ("rr_last", "rr4")] {
        step(&cli, close(h(k), "done", key));
    }
    // Presented for approval: asked on the outcome's post, and the claim held on it.
    let question = || {
        let mut q = one_choice("x");
        q.as_object_mut().unwrap().remove("op_key");
        q
    };
    let presented = |exp: String, result: &str, key: &str, approval: Value| {
        let mut args = close(exp, result, key);
        args["approval"] = approval;
        args
    };
    let create = json!({"mode": "create", "questions": [question()]});
    step(&cli, presented(h("shown"), "done", "ap1", create.clone()));
    step(&cli, presented(h("shown"), "done", "ap1", create.clone()));
    // Refused as the descriptor is read: nothing written, the key unspent.
    step(&cli, presented(h("other_shown"), "done", "ap2", Value::Null));
    step(&cli, presented(h("other_shown"), "done", "ap2", json!({"mode": "create", "questions": []})));
    step(&cli, presented(h("other_shown"), "done", "ap2", json!({"mode": "existing",
        "form": "opr-ffffffffffff", "questions": ["opr-ffffffffffff"]})));
    // The key the refusals left unspent is taken by the first claim that can be written.
    step(&cli, presented(h("other_shown"), "partial", "ap2", create.clone()));
    // Another session claims nothing, so its approval is not read.
    step(&other, presented(h("handed"), "done", "ap3", Value::Null));
    let file = base.with_file_name("claims-steps.json");
    std::fs::write(&file, Value::from(steps.clone()).to_string()).unwrap();
    let python_says: Vec<Value> =
        serde_json::from_str(&side(&["run", a.to_str().unwrap(), file.to_str().unwrap()])).unwrap();
    let w = window(&b);
    let (writer, task) = Writer::open(&b, WriterConfig::default()).unwrap();
    let rust_says: Vec<Value> = steps.iter().map(|s| rust_answer(&writer, &w, s)).collect();
    for (i, (p, r)) in python_says.iter().zip(&rust_says).enumerate() {
        println!(
            "step {i} {}: {} {} {}",
            steps[i]["args"]["op_key"],
            p["status"],
            p["body"]["error"].as_str().unwrap_or_default(),
            p["body"]["reconciled"],
        );
        assert_eq!(p, r, "step {i}: {}", steps[i]);
    }
    same_rows(&a, &b);
    // THE EXISTING FORM OF A REQUEST, asked above, presented again by its own questions; and one
    // refused when bound, after the outcome's writes, with nothing written.
    let at = |key: &str| {
        steps.iter().position(|s| s["args"]["op_key"] == json!(key)).unwrap()
    };
    for (key, held) in [("rr1", true), ("rr2", false), ("rr3", false), ("rr4", true)] {
        let said = &rust_says[at(key)];
        let reasons = said["body"]["reconciled"]["reasons"].as_array().cloned().unwrap_or_default();
        assert_eq!(reasons.contains(&json!("review required")), held, "{key}: {said}");
    }
    let asked_on = &rust_says[at("ap1")]["body"]["claim"];
    assert!(asked_on.is_string(), "{}", rust_says[at("ap1")]);
    let (form, questions) = {
        let out = python()
            .arg("-c")
            .arg(
                "import sqlite3, sys, json\nc = sqlite3.connect(sys.argv[1])\n\
                 d = json.loads(c.execute('SELECT detail FROM operational WHERE id=?', \
                 (sys.argv[2],)).fetchone()[0])\n\
                 print(json.dumps([d['approval'], d['approval_questions']]))",
            )
            .arg(a.join("corpus.db"))
            .arg(asked_on.as_str().unwrap())
            .output()
            .unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        let got: Value = serde_json::from_slice(&out.stdout).unwrap();
        (got[0].clone(), got[1].clone())
    };
    let existing = |questions: &Value| json!({"mode": "existing", "form": form, "questions": questions});
    let mut more: Vec<Value> = Vec::new();
    for (n, args) in [
        presented(h("shown"), "done", "ex1", existing(&questions)),
        presented(h("reviewed"), "done", "ex2", existing(&questions)),
        presented(h("shown"), "done", "ex3", existing(&json!(["opr-ffffffffffff"]))),
        presented(h("shown"), "partial", "ex2", existing(&questions)),
    ]
    .into_iter()
    .enumerate()
    {
        let n = steps.len() + n + 1;
        more.push(json!({"grant": cli, "op": "record_outcome", "args": args, "at": T0 + n as f64,
                         "ids": (0..40).map(|i| format!("opr-{n:06}{i:06x}")).collect::<Vec<_>>()}));
    }
    std::fs::write(&file, Value::from(more.clone()).to_string()).unwrap();
    let python_says: Vec<Value> =
        serde_json::from_str(&side(&["run", a.to_str().unwrap(), file.to_str().unwrap()])).unwrap();
    let rust_says: Vec<Value> = more.iter().map(|s| rust_answer(&writer, &w, s)).collect();
    drop(writer);
    task.join();
    for (i, (p, r)) in python_says.iter().zip(&rust_says).enumerate() {
        println!("existing {i}: {} {}", p["status"], p["body"]);
        assert_eq!(p, r, "existing step {i}: {}", more[i]);
    }
    same_rows(&a, &b);
    assert_eq!(rust_says[0]["status"], 200, "{}", rust_says[0]);
    assert_eq!(rust_says[1]["body"]["kind"], "InvalidDecision", "{}", rust_says[1]);
    assert_eq!(rust_says[2]["body"]["kind"], "InvalidDecision", "{}", rust_says[2]);
}

/// A session's outcome on which a learning signal fires (work handed out after the request was
/// claimed met): the evaluation is opened in the outcome's job, after its key -- its brief, request,
/// opening act and key carrying the session's annotation -- and its dispatch goes back for the
/// door, exactly as Python's door answers and writes.
#[test]
fn a_learning_signal_on_an_outcome_opens_its_evaluation_as_python_does() {
    let (base, ids) = seeded("learning-fires");
    let python_copy = base.with_file_name("learning-fires-python");
    copy(&base, &python_copy);
    let cli = session_grant(&ids, "S-33333333-cccc", Some("devbox"));
    let step = json!({"grant": cli, "op": "record_outcome",
        "args": {"expectation": ids["s_after"], "result": "done", "outcome": "closed",
                 "op_key": "p4"},
        "at": T0, "ids": (0..20).map(|n| format!("lf-{n}")).collect::<Vec<_>>()});
    let file = base.with_file_name("learning-fires-steps.json");
    std::fs::write(&file, Value::from(vec![step.clone()]).to_string()).unwrap();
    let python_says: Vec<Value> = serde_json::from_str(&side(&[
        "run",
        python_copy.to_str().unwrap(),
        file.to_str().unwrap(),
    ]))
    .unwrap();
    let w = window(&base);
    let (writer, task) = Writer::open(&base, WriterConfig::default()).unwrap();
    let got = rust_answer(&writer, &w, &step);
    drop(writer);
    task.join();
    assert!(got.get("forwarded").is_none(), "{got}");
    assert_eq!(got["body"]["learning"]["evaluated"], true, "{got}");
    assert_eq!(got, python_says[0]);
    same_rows(&python_copy, &base);
}

#[test]
fn what_rust_forwards_it_leaves_unwritten() {
    let (base, ids) = seeded("forward");
    let s = |k: &str| ids[k].as_str().unwrap().to_owned();
    let c1 = s("c1");
    let plain = grant(&s("coach"), "E-plain", Some(&s("plain")), &c1);
    let binned = grant(&s("coach"), "E-bin", Some(&s("binned")), &s("c2"));
    let renamed = grant(&s("coach"), "E-ren", Some(&s("renamed_req")), &s("renamed"));
    let mut magnet = plain.clone();
    magnet["scope"] = json!("magnet:ent-000000000000");
    // (A hand-started session's discovered work is answered natively: `sd*` in the parity script.)
    let cases = [
        (binned, json!({"work": "in Trash", "op_key": "f1"})),
        (renamed, json!({"work": "a version", "op_key": "f2"})),
        (plain.clone(), json!({"work": ["a", "list"], "op_key": "f4"})),
        (
            plain.clone(),
            json!({"work": "why", "because": 7, "op_key": "f5"}),
        ),
        (plain.clone(), json!({"work": "a NUL \u{0} here", "op_key": "f6"})),
    ];
    let mut cases: Vec<(Value, Value)> = cases.into_iter().collect();
    let r = |k: &str| answering(&ids, k);
    // (A run whose identity doesn't hold is refused natively now: `rid*` in the parity script.)
    // `respond`: a claim presenting work for approval or saying more than this reads, a choice,
    // a placement or a form, or what isn't admitted, forwards. (A claim is made natively now:
    // `cm*` in the parity script.)
    for (g, args) in [
        (r("f1"), json!({"text": "done", "fulfils": true, "op_key": "g1",
            "outcome": {"result": "met", "approval": {"mode": "existing", "form": "opr-x"}}})),
        (r("f1"), json!({"text": "done", "op_key": "g1b",
            "outcome": {"result": "met", "confidence": 0.9}})),
        (r("f1"), json!({"text": "done", "op_key": "g1c", "outcome": {"result": 1}})),
        (r("f1"), json!({"text": "done", "op_key": "g1d", "fulfils": true, "because": 7})),
        // (A written choice, and a reply ending asking leave, are asked natively now: `pc*` in
        // the parity script; so are several text parts, `mp*`.) A part that isn't text:
        (
            r("f4"),
            json!({"parts": [{"type": "text", "text": "a"}, {"type": "turn", "ref": "ent-x"}],
                   "op_key": "g4"}),
        ),
        // A reply citing a deleted Turn (`inert_refusal`'s words).
        (
            r("f4"),
            json!({"parts": [{"type": "text", "text": "see"},
                             {"type": "turn", "ref": ids["runs"]["an9"]["turn"]}],
                   "op_key": "g4d"}),
        ),
        // (`replies_to` another post is refused natively now: `pl*` in the parity script.)
        (r("f6"), json!({"text": "cited", "results": ["ent-x"], "op_key": "g6"})),
        (r("f6"), json!({"text": "cited", "results": [7], "op_key": "g6b"})),
        (r("f6"), json!({"text": "cited", "results": "ent-x", "op_key": "g6c"})),
        // (A form waiting for the answer post is attached natively now: `af*` in the parity
        // script.)
        (r("narrow"), json!({"text": "narrowed away", "op_key": "g9"})),
    ] {
        cases.push((g, args));
    }
    // `request_decision`: a request that isn't an expectation, JSON text `json.loads` reads and
    // `pyjson` can't hold (a lone surrogate). (A run's waiting form takes the questions natively:
    // the `fo*` oracle steps.)
    let asker = |exe: &str| grant(&s("coach"), exe, Some(&s("plain")), &c1);
    let mut lone = one_choice("h2");
    lone["options"] = json!("[{\"label\": \"\\ud800\", \"consequence\": \"x\"}]");
    for (g, args) in [
        (asker("E-h2"), lone),
        (grant(&s("coach"), "E-h7", Some(&c1), &c1), one_choice("h7")),
    ] {
        cases.push((g, args));
    }
    // (`contribute` and `record_material` artifact/byte-range citations are native now: `c3cite*`
    // and `cite1..cite14` in the parity script.)
    let cli = session_grant(&ids, "S-33333333-cccc", Some("devbox"));
    // (`record_material` bodies with extra keys and contextual outcomes are refused natively
    // now: `rmf*` and `rmd*` in the parity script.)
    cases.push((plain.clone(), json!({"kind": "lesson", "body": {"text": "x"},
        "basis": [c1.clone()], "because": "adopt this", "replaces": [c1.clone()],
        "op_key": "ipm1"})));
    let mut revision = plain.clone();
    revision["delivered"] = json!([s("workflow")]);
    cases.push((revision, json!({"of": s("workflow"), "body": {"name": "richer", "requires": ["git"]},
        "because": "revise it", "op_key": "ir1f"})));
    // (Challenge and withdrawal diagnostics are native now: `ig*` in the parity script.)
    // `record_request`: words `str()` spells that `repr` can't quote.
    cases.push((
        cli.clone(),
        json!({"conversation": c1.clone(), "text": ["\u{e9}t\u{e9}"], "op_key": "j1"}),
    ));
    // `take_up`: a `because` `str()` spells, an `expectation` it spells.
    for args in [
        json!({"expectation": s("t_free"), "under": s("s_req"), "because": 7, "op_key": "k1"}),
        json!({"expectation": ["a"], "under": s("s_req"), "op_key": "k2"}),
    ] {
        cases.push((cli.clone(), args));
    }
    // `request_input`: a `because` its store fails on, a part `True` compared with a set's.
    for (g, args) in [
        (plain.clone(), json!({"set": s("cutover"), "because": ["x"], "op_key": "l1"})),
        (plain.clone(), json!({"post": s("block_post"), "block": "cutover", "part": true, "op_key": "l2"})),
    ] {
        cases.push((g, args));
    }
    // `record_outcome`: words `str()` spells. (Claims short of met or held pending, approvals
    // and learning signals are native: `an_outcome_held_short_of_met_or_presenting_work_..`.)
    let close = |exp: &str, key: &str| {
        json!({"expectation": s(exp), "result": "done", "outcome": "closed", "op_key": key})
    };
    let mut spelled = close("s_close", "p6");
    spelled["references"] = json!("a string");
    let mut runtimes = close("s_close", "p7");
    runtimes["runtimes"] = json!([5]);
    // (A learning signal that fires opens its evaluation natively now:
    // `a_learning_signal_on_an_outcome_opens_its_evaluation_as_python_does`.)
    for args in [spelled, runtimes] {
        cases.push((cli.clone(), args));
    }
    let op_of = |args: &Value| {
        if args.get("dispute").is_some() {
            "withdraw_challenge"
        } else if args.get("target").is_some()
                || args.get("op_key").and_then(Value::as_str).is_some_and(|key| key.starts_with("ig")) {
            "challenge"
        } else if args.get("op_key").and_then(Value::as_str).is_some_and(|key| key.starts_with("ipm")) {
            "propose_material"
        } else if args.get("of").is_some() {
            "propose_revision"
        } else if args.get("body").is_some() && args.get("kind").is_some() {
            "record_material"
        } else if args.get("outcome").is_some() {
            "record_outcome"
        } else if args.get("set").is_some() || args.get("block").is_some() {
            "request_input"
        } else if args.get("expectation").is_some() {
            "take_up"
        } else if args.get("conversation").is_some() {
            "record_request"
        } else if args.get("kind").is_some() {
            "contribute"
        } else if args.get("work").is_some() {
            "record_discovered_work"
        } else if args.get("text").is_some() || args.get("parts").is_some() {
            "respond"
        } else {
            "request_decision"
        }
    };
    let before = rows(&base);
    let w = window(&base);
    let (writer, task) = Writer::open(&base, WriterConfig::default()).unwrap();
    for (i, (g, args)) in cases.iter().enumerate() {
        let step = json!({"grant": g, "op": op_of(args), "args": args, "at": T0,
                          "ids": (0..20).map(|n| format!("f{i}-{n}")).collect::<Vec<_>>()});
        let got = rust_answer(&writer, &w, &step);
        assert!(got.get("forwarded").is_some(), "case {i} forwards: {got}");
        println!("case {i}: {}", got["forwarded"]);
    }
    // A Magnet-scoped grant's exchange write is confined in the job first (`magnet_scope`): an id
    // that is no Magnet confirms no scope, so it is refused in Python's words at `place`, with
    // nothing written (`tests/magnet_writes.rs` holds the confinement to Python's step by step).
    let step = json!({"grant": magnet, "op": "record_discovered_work",
                      "args": {"work": "magnet", "op_key": "f7"}, "at": T0,
                      "ids": (0..20).map(|n| format!("fm-{n}")).collect::<Vec<_>>()});
    let got = rust_answer(&writer, &w, &step);
    assert_eq!(got["status"], json!(403), "{got}");
    assert_eq!(got["body"]["refusal"]["boundary"], json!("place"), "{got}");
    drop(writer);
    task.join();
    assert_eq!(rows(&base), before, "nothing written");
}

/// A reserved or former alias is refused by Python with what to do instead (`participant_alias_refusal`:
/// former aliases from Participant lineage, reserved names from the live runtime registry). Rust forwards
/// that refusal rather than word it from a static list, and writes nothing.
#[test]
fn a_reserved_summon_forwards_and_writes_nothing() {
    let (base, ids) = seeded("summon-reserved");
    let s = |k: &str| ids[k].as_str().unwrap().to_owned();
    let mut g = grant(&s("coach"), "E-plain", Some(&s("plain")), &s("c1"));
    g["scope"] = json!("organising");
    let before = rows(&base);
    let w = window(&base);
    let (writer, task) = Writer::open(&base, WriterConfig::default()).unwrap();
    for (i, alias) in ["Codex", "@gemini", "Claude"].iter().enumerate() {
        let step = json!({"grant": g, "op": "summon_participant", "args": {"alias": alias, "op_key": format!("rs{i}")},
                          "at": T0, "ids": (0..20).map(|n| format!("rs{i}-{n}")).collect::<Vec<_>>()});
        let got = rust_answer(&writer, &w, &step);
        assert!(got.get("forwarded").is_some(), "{alias} forwards: {got}");
    }
    drop(writer);
    task.join();
    assert_eq!(rows(&base), before, "nothing written");
}

#[test]
fn concurrent_arms_of_one_key_are_recorded_once_and_the_token_is_never_kept() {
    sixteen_at_once(
        "concurrent-arm",
        |ids| {
            let g = answering(ids, "r1");
            (
                g,
                json!({"what": "a watcher", "result_location": "/tmp/w.log",
                       "arming_post": ids["arm"]["promise"], "op_key": "same"}),
            )
        },
        "arm_detached",
        "detached-armed",
    );
}

#[test]
fn an_arm_answers_its_token_once_and_records_only_its_digest() {
    let (base, ids) = seeded("arm-token");
    let w = window(&base);
    let (writer, task) = Writer::open(&base, WriterConfig::default()).unwrap();
    let step = |token: &str, ids_from: &str| {
        json!({"grant": answering(&ids, "r1"), "op": "arm_detached",
               "args": {"what": "a watcher", "result_location": "/tmp/w.log",
                        "arming_post": ids["arm"]["promise"], "op_key": "once"},
               "at": T0, "token": token, "answers_at": "http://127.0.0.1:8780",
               "ids": (0..8).map(|n| format!("{ids_from}-{n}")).collect::<Vec<_>>()})
    };
    let first = rust_answer(&writer, &w, &step("secret-token-one", "a"));
    let again = rust_answer(&writer, &w, &step("secret-token-two", "b"));
    drop(writer);
    task.join();
    assert_eq!(first["body"]["report_token"], json!("secret-token-one"), "{first}");
    assert_eq!(again["body"]["replayed"], json!(true), "{again}");
    assert_eq!(again["body"]["operation"], first["body"]["operation"]);
    assert!(again["body"].get("report_token").is_none(), "{again}");
    assert_eq!(again["body"]["token_unavailable"], json!(true));
    for (table, held) in rows(&base) {
        assert!(
            !held.iter().any(|r| r.contains("secret-token")),
            "no row of {table} holds the token"
        );
    }
}

#[test]
fn arm_detached_cost_is_independent_of_tenfold_unrelated_history() {
    let (base, ids) = seeded("arm-tenfold");
    // One arm that is recorded, and one refused with the listing of where the run may place.
    for (name, post, status) in [("held", "promise", 200), ("refused", "stray", 403)] {
        let probe = json!({
            "grant": answering(&ids, "r1"), "op": "arm_detached",
            "args": {"what": "cost check", "result_location": "/tmp/c.log",
                     "arming_post": ids["arm"][post], "op_key": "arm-cost"},
            "at": T0, "token": "token-cost", "answers_at": "http://127.0.0.1:8780",
            "ids": (0..8).map(|n| format!("arm-{n}")).collect::<Vec<_>>()
        });
        let small_root = base.with_file_name(format!("{name}-small"));
        let large_root = base.with_file_name(format!("{name}-large"));
        copy(&base, &small_root);
        copy(&base, &large_root);
        let run = |root: &Path| {
            let w = window(root);
            let (writer, task) = Writer::open(root, WriterConfig::default()).unwrap();
            let started = Instant::now();
            let answer = rust_answer(&writer, &w, &probe);
            let elapsed = started.elapsed();
            drop(writer);
            task.join();
            (answer, elapsed)
        };
        let (before, small) = run(&small_root);
        assert_eq!(before["status"], status, "{before}");
        let grown = grow_unrelated(&large_root, 2_000);
        assert_eq!(grown["turns"], 2_000);
        let (after, large) = run(&large_root);
        assert_eq!(after, before, "unrelated history cannot change an arm");
        eprintln!(
            "arm_detached ({name}) over +{} unrelated Turns: {:?} -> {:?}",
            grown["turns"], small, large
        );
        assert!(
            large <= small.saturating_mul(10).max(Duration::from_millis(50)),
            "tenfold unrelated-history guard: {small:?} -> {large:?}"
        );
    }
}

#[test]
fn concurrent_waits_on_work_of_one_key_are_recorded_once() {
    sixteen_at_once(
        "concurrent-await",
        |ids| {
            (
                answering(ids, "w1"),
                json!({"expectation": ids["runs"]["w2"]["exp"], "op_key": "same"}),
            )
        },
        "await_work",
        "work-awaited",
    );
}

/// Was `a_wait_on_work_whose_runs_ended_is_python_s_to_read_and_writes_nothing`: the awaited
/// state is read natively now, so the wait is refused here, in Python's words (the `aw_stopped`
/// oracle step compares them), and nothing is written.
#[test]
fn a_wait_on_work_whose_runs_ended_is_refused_natively_and_writes_nothing() {
    let (base, ids) = seeded("await-ended");
    let before = rows(&base);
    let w = window(&base);
    let (writer, task) = Writer::open(&base, WriterConfig::default()).unwrap();
    let answer = rust_answer(&writer, &w, &json!({
        "grant": answering(&ids, "w1"), "op": "await_work",
        "args": {"expectation": ids["reviewed_work"], "op_key": "ended"}, "at": T0,
        "ids": (0..8).map(|n| format!("aw-{n}")).collect::<Vec<_>>()
    }));
    drop(writer);
    task.join();
    assert!(answer.get("forwarded").is_none(), "{answer}");
    assert_eq!(answer["status"], 403, "{answer}");
    assert!(
        answer["body"]["error"].as_str().unwrap().contains("has already stopped"),
        "{answer}"
    );
    assert_eq!(rows(&base), before, "nothing written");
}

#[test]
fn await_work_cost_is_independent_of_tenfold_unrelated_history() {
    let (base, ids) = seeded("await-tenfold");
    let probe = json!({
        "grant": answering(&ids, "w1"), "op": "await_work",
        "args": {"expectation": ids["runs"]["w2"]["exp"], "op_key": "await-cost"}, "at": T0,
        "ids": (0..8).map(|n| format!("awc-{n}")).collect::<Vec<_>>()
    });
    let small_root = base.with_file_name("await-small");
    let large_root = base.with_file_name("await-large");
    copy(&base, &small_root);
    copy(&base, &large_root);
    let run = |root: &Path| {
        let w = window(root);
        let (writer, task) = Writer::open(root, WriterConfig::default()).unwrap();
        let started = Instant::now();
        let answer = rust_answer(&writer, &w, &probe);
        let elapsed = started.elapsed();
        drop(writer);
        task.join();
        (answer, elapsed)
    };
    let (before, small) = run(&small_root);
    assert_eq!(before["status"], 200, "{before}");
    let grown = grow_unrelated(&large_root, 2_000);
    assert_eq!(grown["turns"], 2_000);
    let (after, large) = run(&large_root);
    assert_eq!(after, before, "unrelated history cannot change a wait");
    eprintln!(
        "await_work over +{} unrelated Turns: {:?} -> {:?}",
        grown["turns"], small, large
    );
    assert!(
        large <= small.saturating_mul(10).max(Duration::from_millis(50)),
        "tenfold unrelated-history guard: {small:?} -> {large:?}"
    );
}

/// The grant of the run that hands work on in the seed, delivered its Workflow.
fn handing(ids: &Value) -> Value {
    let mut g = answering(ids, "dg");
    g["delivered"] = json!([ids["build_workflow"]]);
    g
}

/// What `delegate` leaves to Python is decided before anything is written: each of these
/// forwards, and the record is as it was.
#[test]
fn what_delegate_forwards_it_leaves_unwritten() {
    let (base, ids) = seeded("delegate-forward");
    let s = |k: &str| ids[k].as_str().unwrap().to_owned();
    let g = handing(&ids);
    let to = |extra: Value| {
        let mut args = json!({"participant": s("builder"), "work": "a piece", "op_key": "k"});
        for (k, v) in extra.as_object().unwrap() {
            args[k] = v.clone();
        }
        args
    };
    let cases = [
        // (Picked-up discovered work is answered natively: `tests/delegate_runtime.rs`.)
        // (A stated execution mode is answered natively: `tests/delegate_runtime.rs`.)
        (g.clone(), to(json!({"artifacts": "adm-000000000001"}))),
        // A named runtime asks the door for the catalogues first (`NEEDS_OFFERS`), with nothing
        // written; with them it is answered natively. A named model or effort, and their bases,
        // are answered natively: `tests/delegate_runtime.rs`.
        (g.clone(), to(json!({"runtime": "claude"}))),
        (g.clone(), to(json!({"topics": "ent-000000000000"}))),
        (g.clone(), to(json!({"topics": [7]}))),
        (g.clone(), to(json!({"participant": ["a"]}))),
        (g.clone(), to(json!({"restricted": true, "restricted_because": "   "}))),
        (g.clone(), to(json!({"conversation": 7}))),
        (g.clone(), to(json!({"because": 7}))),
        // (A hand-started session's delegation is answered natively: `tests/delegate_runtime.rs`.)
        // (Work under a finding is answered natively, its requester read from the owner's
        // selection or permission: `tests/delegate_runtime.rs`.)
    ];
    let before = rows(&base);
    let w = window(&base);
    let (writer, task) = Writer::open(&base, WriterConfig::default()).unwrap();
    for (i, (g, args)) in cases.iter().enumerate() {
        let step = json!({"grant": g, "op": "delegate", "args": args, "at": T0,
                          "ids": (0..20).map(|n| format!("df{i}-{n}")).collect::<Vec<_>>()});
        let got = rust_answer(&writer, &w, &step);
        assert!(got.get("forwarded").is_some(), "case {i} forwards: {got}");
        println!("case {i}: {}", got["forwarded"]);
    }
    drop(writer);
    task.join();
    assert_eq!(rows(&base), before, "nothing written");
}

/// A second delegation of the same activity to the same Participant continues the first: the
/// record finds it, the child keeps what that work needed, and the carrier is told so. (Was
/// `a_delegation_that_continues_another_forwards_and_writes_nothing`, while reassessment was
/// read by Python.)
#[test]
fn a_delegation_that_continues_another_inherits_from_it() {
    let (base, ids) = seeded("delegate-continues");
    let s = |k: &str| ids[k].as_str().unwrap().to_owned();
    let g = handing(&ids);
    let args = |key: &str, extra: Value| {
        let mut args = json!({"participant": s("builder"), "work": "build it",
               "activity": format!("{}#build", s("build_workflow")), "op_key": key});
        for (k, v) in extra.as_object().unwrap() {
            args[k] = v.clone();
        }
        args
    };
    let w = window(&base);
    let (writer, task) = Writer::open(&base, WriterConfig::default()).unwrap();
    let step = |key: &str, n: usize, extra: Value| {
        json!({"grant": g, "op": "delegate", "args": args(key, extra), "at": T0 + n as f64,
               "ids": (0..20).map(|i| format!("dc{n}-{i}")).collect::<Vec<_>>()})
    };
    let first = rust_answer(&writer, &w, &step("first", 1, json!({"solution": "open",
        "reasoning": "deep"})));
    assert_eq!(first["status"], 200, "{first}");
    let child = first["body"]["expectation"].as_str().unwrap().to_owned();
    let inherited = writer
        .run(move |tx| {
            let mut got = None;
            tx.query(
                "SELECT detail FROM operational WHERE act = 'authority-granted' AND caused_by = ?1 ORDER BY seq DESC LIMIT 1",
                &[Param::Text(&child)],
                &mut |row| {
                    got = row
                        .value(0)?
                        .text()
                        .and_then(|detail| serde_json::from_str::<Value>(detail).ok());
                    Ok(Flow::Stop)
                },
            )?;
            Ok(got)
        })
        .unwrap()
        .expect("the delegated Work inherits its parent's governed grant");
    assert_eq!(
        inherited["operations"],
        json!(["initiate_release", "submit_job"]),
        "the child receives exactly the parent's in-force authority: {inherited}"
    );
    let second = rust_answer(&writer, &w, &step("second", 2, json!({})));
    drop(writer);
    task.join();
    assert_eq!(second["status"], 200, "{second}");
    let warned = second["body"]["warnings"].to_string();
    assert!(
        warned.contains("the record shows this continues")
            && warned.contains(first["body"]["expectation"].as_str().unwrap())
            && warned.contains("solution 'open' and reasoning 'deep'"),
        "{second}"
    );
}

/// E-4, bounded: a delegation hands down only the GOVERNED operations in force on the Work that
/// delegates (here `initiate_release`), never `coordinate` or organising authority, and never a
/// governed operation the parent was not granted. Refusal rows at the door for each.
#[test]
fn a_delegation_passes_on_only_the_governed_authority_its_parent_holds() {
    let (base, ids) = seeded("delegate-governed-only");
    let s = |k: &str| ids[k].as_str().unwrap().to_owned();
    let mut g = answering(&ids, "dgm");
    g["delivered"] = json!([ids["build_workflow"]]);
    let parent = ids["runs"]["dgm"]["exp"].as_str().unwrap().to_owned();
    let w = window(&base);
    let (writer, task) = Writer::open(&base, WriterConfig::default()).unwrap();
    let mut n = 0;
    let mut ask = |g: &Value, op: &str, args: Value| {
        n += 1;
        rust_answer(&writer, &w, &json!({"grant": g, "op": op, "args": args, "at": T0 + n as f64,
            "ids": (0..20).map(|i| format!("go{n}-{i}")).collect::<Vec<_>>()}))
    };
    let first = ask(&g, "delegate", json!({"participant": s("builder"), "work": "build it",
        "activity": format!("{}#build", s("build_workflow")), "op_key": "go-first"}));
    assert_eq!(first["status"], 200, "{first}");
    let child = first["body"]["expectation"].as_str().unwrap().to_owned();
    let of_child = child.clone();
    let rows = writer
        .run(move |tx| {
            let mut got = Vec::new();
            tx.query(
                "SELECT detail, execution, runtime, about FROM operational WHERE act = 'authority-granted' AND caused_by = ?1",
                &[Param::Text(&of_child)],
                &mut |row| {
                    let col = |i| row.value(i).map(|v| v.text().map(str::to_owned));
                    got.push((col(0)?, col(1)?, col(2)?, col(3)?));
                    Ok(Flow::Continue)
                },
            )?;
            Ok(got)
        })
        .unwrap();
    assert_eq!(rows.len(), 1, "exactly one inherited grant: {rows:?}");
    let (detail, execution, runtime, about) = &rows[0];
    let detail: Value = serde_json::from_str(detail.as_deref().unwrap()).unwrap();
    assert_eq!(detail["operations"], json!(["initiate_release"]),
        "only the governed operation in force is handed down: {detail}");
    assert_eq!(detail["origin"], json!(parent), "{detail}");
    assert_eq!((execution, runtime), (&None, &None), "Conversations.grant_authority's columns");
    let about: Value = serde_json::from_str(about.as_deref().unwrap()).unwrap();
    assert_eq!(about, json!([parent]), "about its origin only");

    // The child's run: whatever its grant claims, the door reads the authority in force.
    let mut run = grant(&s("builder"), "E-go-child", Some(&child), &s("c1"));
    run["scope"] = json!("organising");
    run["operations"] = json!(["coordinate", "open_conversation", "initiate_release", "submit_job"]);
    let boundary = |got: &Value| got["body"]["refusal"]["boundary"].as_str().map(str::to_owned);
    // `coordinate` is not handed down: the child's run may not organise its own lineage's
    // coordination (its parent, holding `coordinate`, does).
    let got = ask(&run, "transfer_coordination",
        json!({"to": s("builder"), "because": "b", "op_key": "go-t"}));
    assert_eq!(got["status"], 403, "{got}");
    assert!(matches!(boundary(&got).as_deref(), Some("coordination" | "lineage")), "{got}");
    // Organising authority (`open_conversation`) is not handed down: not admitted, so the refusal
    // is left to Python's words (the Python door's refusal row is in
    // `test_a_delegation_passes_on_only_the_governed_authority_its_parent_holds`).
    let got = ask(&run, "open_conversation", json!({"name": "elsewhere", "op_key": "go-o"}));
    assert!(got["forwarded"].as_str().unwrap_or_default()
        .contains("open_conversation not admitted by the authority in force"), "{got}");
    // A governed operation the parent never held is not handed down either.
    let got = ask(&run, "submit_job", json!({"command": "true", "op_key": "go-j"}));
    assert_eq!(got["status"], 403, "{got}");
    assert!(got["body"]["error"].as_str().unwrap_or_default().contains("submit_job is held only"),
        "{got}");
    drop(writer);
    task.join();
}

/// A hand-started session's launch origin is not a second authorization boundary. The owner must
/// have granted this session custody of the request, and the request must independently hold the
/// existing governed submit_job authority. Both are read from the record in the writer job.
#[test]
fn a_session_submits_only_under_authorized_work_it_carries() {
    let (base, ids) = seeded("session-submit-job");
    let w = window(&base);
    let (writer, task) = Writer::open(&base, WriterConfig::default()).unwrap();
    let session = session_grant(&ids, "S-job", Some("devbox"));
    let mut n = 0;
    let mut submit = |under: Option<&Value>, key: &str| {
        n += 1;
        let mut args = json!({
            "what": "bounded mechanical smoke",
            "steps": [{"name": "version", "argv": ["git", "--version"]}],
            "wall_clock_s": 60,
            "op_key": key
        });
        if let Some(under) = under {
            args["under"] = under.clone();
        }
        rust_answer(
            &writer,
            &w,
            &json!({
                "grant": session.clone(), "op": "submit_job", "args": args, "at": T0 + n as f64,
                "ids": (0..20).map(|i| format!("sj{n}-{i}")).collect::<Vec<_>>()
            }),
        )
    };

    let ambient = submit(None, "sj-ambient");
    assert_eq!(ambient["status"], 403, "{ambient}");
    assert!(
        ambient["body"]["error"]
            .as_str()
            .unwrap_or_default()
            .contains("authority on this Work"),
        "{ambient}"
    );

    // `plain` is explicitly granted to the session, but carries no submit_job authority.
    let unauthorized = submit(Some(&ids["plain"]), "sj-unauthorized");
    assert_eq!(unauthorized["status"], 403, "{unauthorized}");
    assert!(
        unauthorized["body"]["error"]
            .as_str()
            .unwrap_or_default()
            .contains("authority on this Work"),
        "{unauthorized}"
    );

    let authorized = submit(Some(&ids["job_request"]), "sj-authorized");
    assert_eq!(authorized["status"], 200, "{authorized}");
    assert_eq!(
        authorized["body"]["expectation"], ids["job_request"],
        "{authorized}"
    );
    assert!(
        authorized["body"]["operation"].as_str().is_some(),
        "{authorized}"
    );
    drop(submit);
    drop(writer);
    task.join();
}

#[test]
fn concurrent_delegations_of_one_key_are_recorded_once() {
    sixteen_at_once(
        "concurrent-delegate",
        |ids| {
            (
                handing(ids),
                json!({"participant": ids["builder"], "work": "one piece",
                       "activity": format!("{}#build", ids["build_workflow"].as_str().unwrap()),
                       "op_key": "same"}),
            )
        },
        "delegate",
        "work-delegated",
    );
}

#[test]
fn delegate_cost_is_independent_of_tenfold_unrelated_history() {
    let (base, ids) = seeded("delegate-tenfold");
    let probe = json!({
        "grant": handing(&ids), "op": "delegate",
        "args": {"participant": ids["builder"], "work": "one piece",
                 "activity": format!("{}#build", ids["build_workflow"].as_str().unwrap()),
                 "references": [ids["runs"]["dg"]["turn"]], "solution": "open",
                 "reasoning": "deep", "return_to_me": true, "op_key": "cost"},
        "at": T0, "ids": (0..12).map(|n| format!("dl-{n}")).collect::<Vec<_>>()
    });
    let small_root = base.with_file_name("dl-small");
    let large_root = base.with_file_name("dl-large");
    copy(&base, &small_root);
    copy(&base, &large_root);
    let run = |root: &Path| {
        let w = window(root);
        let (writer, task) = Writer::open(root, WriterConfig::default()).unwrap();
        let started = Instant::now();
        let answer = rust_answer(&writer, &w, &probe);
        let elapsed = started.elapsed();
        drop(writer);
        task.join();
        (answer, elapsed)
    };
    let (before, small) = run(&small_root);
    assert_eq!(before["status"], 200, "{before}");
    assert_eq!(before["body"]["persona_from"], "activity", "{before}");
    let grown = grow_unrelated(&large_root, 2_000);
    assert_eq!(grown["turns"], 2_000);
    let (after, large) = run(&large_root);
    assert_eq!(after, before, "unrelated history cannot change a delegation");
    eprintln!(
        "delegate over +{} unrelated Turns: {:?} -> {:?}",
        grown["turns"], small, large
    );
    assert!(
        large <= small.saturating_mul(10).max(Duration::from_millis(50)),
        "tenfold unrelated-history guard: {small:?} -> {large:?}"
    );
}

/// A claim made with a reply reads its own work only: the pieces it has out, what it waits on,
/// and the Workflow that governs it. Unrelated history changes neither the answer nor the cost.
#[test]
fn a_claim_with_a_reply_costs_the_same_over_tenfold_unrelated_history() {
    let (base, ids) = seeded("claim-tenfold");
    for (name, key, pending) in [
        ("cw", "cmw", "its run has not ended yet"),
        ("cg", "cmg", "its run has not ended yet"),
    ] {
        let probe = json!({
            "grant": answering(&ids, key), "op": "respond",
            "args": {"text": "Done, as far as it is mine.", "fulfils": true, "op_key": "cost"},
            "at": T0, "ids": (0..12).map(|n| format!("{name}-{n}")).collect::<Vec<_>>()
        });
        let small_root = base.with_file_name(format!("{name}-small"));
        let large_root = base.with_file_name(format!("{name}-large"));
        copy(&base, &small_root);
        copy(&base, &large_root);
        let run = |root: &Path| {
            let w = window(root);
            let (writer, task) = Writer::open(root, WriterConfig::default()).unwrap();
            let started = Instant::now();
            let answer = rust_answer(&writer, &w, &probe);
            let elapsed = started.elapsed();
            drop(writer);
            task.join();
            (answer, elapsed)
        };
        let (before, small) = run(&small_root);
        assert_eq!(before["status"], 200, "{before}");
        assert_eq!(before["body"]["reconciled"]["recorded"], "pending", "{before}");
        assert_eq!(before["body"]["reconciled"]["reasons"][0], pending, "{before}");
        assert!(before["body"]["fulfilled_by"].is_null(), "{before}");
        let reasons = before["body"]["reconciled"]["reasons"].as_array().unwrap();
        if key == "cmg" {
            assert!(reasons.contains(&json!("review required")), "{before}");
        } else {
            assert!(reasons.len() >= 3, "the pieces out hold it: {before}");
        }
        let grown = grow_unrelated(&large_root, 2_000);
        assert_eq!(grown["turns"], 2_000);
        let (after, large) = run(&large_root);
        assert_eq!(after, before, "unrelated history cannot change a claim");
        eprintln!(
            "respond with a claim ({key}) over +{} unrelated Turns: {:?} -> {:?}",
            grown["turns"], small, large
        );
        assert!(
            large <= small.saturating_mul(10).max(Duration::from_millis(50)),
            "tenfold unrelated-history guard: {small:?} -> {large:?}"
        );
    }
}

/// What keeps a claim of met pending once its run has ended is what Python's `_rules` says, in
/// its order: a run that failed, was cancelled or was refused, a later run, pieces still out, a
/// review that ended after the claim, the owner's late word, an open decision, a required
/// review. Each is read by the one waiting model, not by the run end's older fallback.
#[test]
fn a_run_s_end_reads_a_claim_by_python_s_rules_in_python_s_order() {
    let (base, ids) = seeded("claim-rules");
    let claims = &ids["rule_claims"];
    let file = base.with_file_name("rule-claims.json");
    std::fs::write(&file, serde_json::to_string(claims).unwrap()).unwrap();
    let python: Value =
        serde_json::from_str(&side(&["rules", base.to_str().unwrap(), file.to_str().unwrap()]))
            .unwrap();
    let (writer, task) = Writer::open(&base, WriterConfig::default()).unwrap();
    let mut held = 0;
    for (key, claim) in claims.as_object().unwrap() {
        let got = mentis_server::resumption::claim_rules(
            &writer,
            &base,
            claim["claim"].as_str().unwrap(),
            T0,
        )
        .unwrap();
        let (reasons, notes) = got.unwrap_or_else(|why| panic!("{key} is left unread: {why}"));
        println!("{key}: {reasons:?} {notes:?}");
        assert_eq!(json!([reasons, notes]), python[key], "{key}");
        held += usize::from(!reasons.is_empty());
    }
    drop(writer);
    task.join();
    assert_eq!(python["rc_plain"], json!([[], []]), "nothing holds a plain finished claim");
    assert_eq!(held, claims.as_object().unwrap().len() - 1, "every other claim is held");
}

/// Sixteen resends of one keyed claim are one answer, one claim and one pending act.
#[test]
fn concurrent_claims_of_one_key_are_recorded_once() {
    sixteen_at_once(
        "concurrent-claim",
        |ids| {
            (
                answering(ids, "cm1"),
                json!({"text": "All done.", "fulfils": true, "op_key": "same"}),
            )
        },
        "respond",
        "outcome-claimed",
    );
}

/// Work presented for approval with its claim (`decision_approval`): the questions asked on the
/// result post or joined to the run's open form, an existing form bound, each refusal kept beside
/// the claim or answered as the route answers it; every answer and row Python's.
#[test]
fn the_rust_door_binds_approvals_as_python_s_door_does() {
    let (base, ids) = seeded("approval");
    let (a, b) = (base.with_file_name("python"), base.with_file_name("rust"));
    copy(&base, &a);
    copy(&base, &b);
    let question = |v: Value| {
        let mut q = v;
        q.as_object_mut().unwrap().remove("op_key");
        q
    };
    let create = |questions: Vec<Value>| json!({"mode": "create", "questions": questions});
    let mut steps: Vec<Value> = Vec::new();
    let mut step = |g: &Value, op: &str, args: Value| {
        let n = steps.len() + 1;
        // (A form an approval names is an `opr-` id, as the record mints them.)
        let kind = if op == "request_decision" { "opr" } else { "id" };
        steps.push(json!({"grant": g, "op": op, "args": args, "at": T0 + n as f64,
                          "ids": (0..30).map(|i| format!("{kind}-{n:04}-{i}")).collect::<Vec<_>>()}));
        n
    };
    let said = |key: &str, text: &str, result: &str, approval: Value| {
        json!({"text": text, "op_key": key,
               "outcome": {"result": result, "summary": "ready to look at",
                           "approval": approval}})
    };
    let r = |key: &str| answering(&ids, key);
    let one = || question(one_choice("x"));
    // Asked on the result post, a claim of met pending on it; resent, the first answer.
    let met = said("ap1", "Built.", "met", create(vec![one()]));
    step(&r("cm1"), "respond", met.clone());
    step(&r("cm1"), "respond", met);
    // Several questions, one with its own reason, beside a claim short of met.
    let both = question(batch(&ids, "x"));
    step(&r("cm2"), "respond", said("ap2", "Half built.", "partly",
        json!({"mode": "create", "questions": both["questions"], "because": both["because"]})));
    // A form the run already asked on no post goes on the answer and takes the questions.
    step(&r("cm3"), "request_decision", one_choice("ap3a"));
    step(&r("cm3"), "respond", said("ap3", "Built.", "met", create(vec![one()])));
    // An existing form of this request, its exact question.
    let asked = step(&r("cm4"), "request_decision", one_choice("ap4a"));
    let form = format!("opr-{asked:04}-0");
    let first = format!("opr-{asked:04}-1");
    let existing = |form: &str, questions: Value| {
        json!({"mode": "existing", "form": form, "questions": questions})
    };
    step(&r("cm4"), "respond", said("ap4", "Built.", "met", existing(&form, json!([first]))));
    // Refused when bound, the claim standing with why: another request's form, a question not
    // in the named one, a form the record doesn't hold.
    step(&r("cm5"), "respond", said("ap5", "Built.", "met", existing(&form, json!([first]))));
    let mine = step(&r("cm6"), "request_decision", one_choice("ap6a"));
    step(&r("cm6"), "respond", said("ap6", "Built.", "partly",
        existing(&format!("opr-{mine:04}-0"), json!([format!("opr-{mine:04}-1"), first]))));
    step(&r("cm7"), "respond", said("ap7", "Built.", "met",
        existing("opr-ffffffffffff", json!(["opr-ffffffffffff"]))));
    // Descriptors the route refuses before anything is written.
    let bad = [
        Value::Null,
        json!("adm-ffffffffffff"),
        json!({"mode": "shorthand"}),
        json!({"mode": "create", "questions": []}),
        json!({"mode": "create", "questions": [one()], "artifact": "x"}),
        json!({"mode": "create", "questions": [{"question": "See ent-0123abcd"}]}),
        json!({"mode": "existing", "questions": [first]}),
        json!({"mode": "existing", "form": form, "questions": [first, first]}),
        json!({"mode": "existing", "form": form, "questions": "all"}),
    ];
    let refused_from = bad.len();
    let mut refused_at = Vec::new();
    for (n, approval) in bad.into_iter().enumerate() {
        refused_at.push(step(&r("cm8"), "respond",
            said(&format!("ap8{n}"), "Built.", "met", approval)));
    }
    assert_eq!(refused_from, refused_at.len());
    // An outcome block presenting work for approval, and one whose descriptor is refused.
    let inline = create(vec![one()]).to_string();
    step(&r("cm9"), "respond", json!({"op_key": "ap9", "text": format!(
        "Here.\n\n```outcome\nresult: met\nsummary: ready\napproval: {inline}\n```")}));
    let vague = create(vec![json!({"question": "See ent-0123abcd", "because": "b"})]).to_string();
    step(&r("cm10"), "respond", json!({"op_key": "ap10", "text": format!(
        "Here.\n\n```outcome\nresult: met\nsummary: ready\napproval: {vague}\n```")}));
    // Outcome blocks beside characters a claim's words drop, Python's line breaks and a word
    // that is no outcome fence (`mars::outcome` reads them as Python does).
    step(&r("cm11"), "respond", json!({"op_key": "ob1", "text":
        "done \u{200b}\n\n```outcome\nresult: not  met\nsummary: half\u{200d}\u{a0}built\n\
         evidence:\n-\tone\u{2028}-\u{3000}two\n\u{e9}t\u{e9}: x\n```"}));
    step(&r("cm12"), "respond", json!({"op_key": "ob2",
        "text": "See:\n\n```outcomes\nresult: met\n```"}));
    let file = base.with_file_name("steps.json");
    std::fs::write(&file, Value::from(steps.clone()).to_string()).unwrap();
    let python_says: Vec<Value> =
        serde_json::from_str(&side(&["run", a.to_str().unwrap(), file.to_str().unwrap()])).unwrap();
    let w = window(&b);
    let (writer, task) = Writer::open(&b, WriterConfig::default()).unwrap();
    let rust_says: Vec<Value> = steps.iter().map(|s| rust_answer(&writer, &w, s)).collect();
    for (i, (p, r)) in python_says.iter().zip(&rust_says).enumerate() {
        println!(
            "step {i} {}: {} {} {}",
            steps[i]["args"]["op_key"],
            p["status"],
            p["body"]["error"].as_str().unwrap_or_default(),
            p["body"]["reconciled"],
        );
        println!("    {}", p["body"]["outcome_unclaimed"]);
        assert_eq!(p, r, "step {i}: {}", steps[i]);
    }
    drop(writer);
    task.join();
    same_rows(&a, &b);
    // What was bound, and what was only kept as refused.
    let body = |key: &str| -> &Value {
        let at = steps.iter().position(|s| s["args"]["op_key"] == json!(key)).unwrap();
        &rust_says[at]["body"]
    };
    for key in ["ap1", "ap2", "ap3", "ap4", "ap9"] {
        assert!(body(key).get("claim").is_some(), "{key}: {}", body(key));
        assert!(body(key).get("outcome_unclaimed").is_none(), "{key}: {}", body(key));
    }
    for (key, code) in [
        ("ap5", "not_ordinary_form_of_carried_request"),
        ("ap6", "not_in_named_form"),
        ("ap7", "not_ordinary_form_of_carried_request"),
    ] {
        let refused = &body(key)["outcome_unclaimed"];
        assert_eq!(refused["problems"][0]["code"], json!(code), "{key}: {refused}");
    }
    assert_eq!(body("ap10")["outcome_unclaimed"]["kind"], json!("bad-approval"));
}

/// Requests Fluid routed (`message_context.accepted`): each resumed or refused as Python's door
/// does, a refusal audited row for row, and a follow-up shown in its accepted words. The Brain's
/// identity is of the folder served, so each side answers on that one folder in turn.
#[test]
fn the_rust_door_accepts_managed_requests_as_python_s_door_does() {
    let work = scratch("managed").join("work");
    let made = python()
        .arg("-c")
        .arg("import sys\nfrom mentis.api import create_corpus\ncreate_corpus(sys.argv[1]).close()")
        .arg(&work)
        .output()
        .unwrap();
    assert!(
        made.status.success(),
        "{}",
        String::from_utf8_lossy(&made.stderr)
    );
    let ids: Value =
        serde_json::from_str(&side(&["seed-managed", work.to_str().unwrap()])).unwrap();
    let base = work.with_file_name("seeded");
    copy(&work, &base);
    let s = |k: &str| ids[k].as_str().unwrap().to_owned();
    let run = |key: &str, ops: &[&str]| {
        let r = &ids[key];
        json!({"participant": ids["coach"], "instance": r["exe"], "runtime": "claude",
               "scope": "organising", "operations": ops, "expectation": r["exp"],
               "conversation": r["conversation"], "run": r["run"], "delivered": []})
    };
    let coordinating = run("coord", &["coordinate"]);
    let numbered = |n: usize, g: &Value, op: &str, args: Value| {
        json!({"grant": g, "op": op, "args": args, "at": T0 + n as f64,
               "ids": (0..40).map(|i| format!("id-{n:04}-{i}")).collect::<Vec<_>>()})
    };
    let resume = |which: &str, key: String| json!({"expectation": which, "op_key": key});
    let refused = [
        ("missing", "missing-managed-context"),
        ("stale_post", "stale-reference"),
        ("away_post", "restricted-reference"),
        ("away_artifact", "restricted-reference"),
        ("wrong_digest", "unavailable-reference"),
        ("elsewhere_brain", "wrong-brain"),
        ("bad_digest", "invalid-managed-context"),
        ("bad_alias", "invalid-managed-context"),
        ("wrong_words", "authored-revision-changed"),
        ("wrong_writer", "invalid-managed-context"),
        ("intent", "invalid-managed-intent"),
        ("lost_file", "unavailable-attachment"),
        ("edited", "authored-revision-changed"),
        ("deleted", "authored-revision-changed"),
        ("edited_deleted", "authored-revision-changed"),
        ("retired", "stale-perspective"),
        ("q_reretired", "stale-perspective"),
        ("q_changed", "stale-perspective"),
        ("q_elsewhere", "stale-perspective"),
        ("q_unasked", "stale-perspective"),
        ("q_lost", "unavailable-reference"),
        ("no_definition", "missing-magnet"),
        ("bad_magnet", "invalid-magnet"),
        ("collected_changed", "stale-reference"),
        ("collected_unbatched", "invalid-reference"),
        ("collected_unrecorded", "stale-reference"),
        ("collected_absent", "stale-reference"),
        ("collected_restricted", "restricted-reference"),
        ("quoting_deletion", "stale-reference"),
        ("handover_gone", "unavailable-input"),
    ];
    // Each alone: refused in Python's words, the refusal audited; asked again, audited again; its
    // resend is the first answer. Then two accepted ones, each alone.
    let mut asked: Vec<(&str, String)> = refused
        .iter()
        .map(|(key, _)| (*key, format!("m-{key}")))
        .collect();
    asked.push(("stale_post", "m-again".into()));
    asked.push(("stale_post", "m-stale_post".into()));
    for key in ["plain", "referring", "asking", "q_resumed", "collected", "handover_kept"] {
        asked.push((key, format!("m-{key}")));
    }
    let mut steps: Vec<Value> = asked
        .into_iter()
        .enumerate()
        .map(|(n, (which, key))| {
            numbered(n + 1, &coordinating, "resume_intake", resume(&s(which), key))
        })
        .collect();
    // A run shown a managed follow-up, in the words it was accepted with.
    steps.push(numbered(
        steps.len() + 1,
        &run("late", &["respond"]),
        "delegate",
        json!({"participant": s("builder"), "work": "the next piece", "op_key": "m-late"}),
    ));
    // A run shown a managed follow-up that may not be carried: Python raises the refusal out of
    // `_show_follow_ups` inside the op's transaction, so the route answers 400 `Refused` and
    // nothing is written, keyed or not, delegating or claiming met.
    let raising = [
        ("delegate", json!({"participant": s("builder"), "work": "more", "op_key": "m-bad1"})),
        ("delegate", json!({"participant": s("builder"), "work": "more"})),
        ("respond", json!({"text": "All done.", "fulfils": true, "op_key": "m-bad2"})),
        ("respond", json!({"text": "All done.", "fulfils": true})),
    ];
    let first_raising = steps.len();
    for (op, args) in raising.iter().cloned() {
        steps.push(numbered(steps.len() + 1, &run("late_bad", &["respond"]), op, args));
    }
    // Attached as a follow-up to work whose run ended, the same request resumes it, and
    // `resume_dispatch` raises reading its words: keyed, nothing is written; unkeyed, the attach
    // and the resumption stand as Python committed them. Both answer 400 `Refused`.
    let ended = ids["ended"]["exp"].clone();
    for args in [
        json!({"work": ended, "op_key": "m-bad3"}),
        json!({"work": ended}),
    ] {
        steps.push(numbered(steps.len() + 1, &run("bad_req", &["respond"]), "attach_follow_up", args));
    }
    // Shown a managed follow-up whose Magnet definition Python raises on past `accepted`: the
    // route answers 400 `{error: str(exc), kind: <class>}` and nothing is written, keyed or not.
    // A collected record of a Magnet with no or an unreadable definition is a stale selection at
    // `collection.member` (`stale-reference`, which the route answers as `Refused`).
    let first_other = steps.len();
    let other_raising = [
        ("r_unreadable", "Unreadable"),
        ("r_uncollectable", "Refused"),
        ("r_nodefinition", "Refused"),
        ("r_notamagnet", "BadRequest"),
    ];
    for (key, _) in other_raising {
        let args = json!({"text": "All done.", "fulfils": true, "op_key": format!("m-{key}")});
        steps.push(numbered(steps.len() + 1, &run(key, &["respond"]), "respond", args));
    }
    steps.push(numbered(
        steps.len() + 1,
        &run("r_unreadable", &["respond"]),
        "delegate",
        json!({"participant": s("builder"), "work": "more"}),
    ));
    // Attached to work whose run ended, a follow-up whose definition is unreadable resumes it and
    // `resume_dispatch` raises: keyed, nothing stands; unkeyed, the attach and resumption do.
    let ended_u = ids["ended_u"]["exp"].clone();
    for args in [
        json!({"work": ended_u, "op_key": "m-bad_u"}),
        json!({"work": ended_u}),
    ] {
        steps.push(numbered(steps.len() + 1, &run("bad_u", &["respond"]), "attach_follow_up", args));
    }
    let after_other = steps.len();
    // Then everything left, `"all"`: those that may be carried are; the rest are left out.
    steps.push(numbered(steps.len() + 1, &coordinating, "resume_intake",
        resume("all", "m-all".into())));
    let file = base.with_file_name("steps.json");
    std::fs::write(&file, Value::from(steps.clone()).to_string()).unwrap();
    let python_says: Vec<Value> = serde_json::from_str(&side(&[
        "run",
        work.to_str().unwrap(),
        file.to_str().unwrap(),
    ]))
    .unwrap();
    let python_rows = rows(&work);
    std::fs::remove_dir_all(&work).unwrap();
    copy(&base, &work);
    let w = window(&work);
    let (writer, task) = Writer::open(&work, WriterConfig::default()).unwrap();
    let rust_says: Vec<Value> = steps.iter().map(|s| rust_answer(&writer, &w, s)).collect();
    drop(writer);
    task.join();
    for (i, (p, r)) in python_says.iter().zip(&rust_says).enumerate() {
        println!("step {i} {}: {}", steps[i]["args"]["op_key"], p["body"]);
        assert_eq!(p, r, "step {i}: {}", steps[i]);
    }
    for (i, (key, code)) in refused.iter().enumerate() {
        assert_eq!(rust_says[i]["body"]["code"], json!(code), "{key}: {}", rust_says[i]);
    }
    for key in ["m-plain", "m-referring", "m-asking", "m-q_resumed", "m-collected",
                "m-handover_kept"] {
        let at = steps
            .iter()
            .position(|s| s["args"]["op_key"] == json!(key))
            .unwrap();
        assert_eq!(rust_says[at]["body"]["resumed"], json!(true), "{key}");
    }
    let shown = &rust_says[first_raising - 1]["body"]["follow_ups"][0]["words"];
    assert_eq!(shown, &json!("and stop after the first step"));
    for said in &rust_says[first_raising..first_other] {
        assert_eq!(
            said,
            &json!({"status": 400, "body": {
                "error": "the managed request snapshot is inconsistent", "kind": "Refused"}}),
        );
    }
    let unreadable = "the Magnet definition mag-unreadable0 is not one: \
                      definition mag-unreadable0: 'sources' is missing";
    for (i, (_, kind)) in other_raising.iter().enumerate() {
        let said = &rust_says[first_other + i];
        assert_eq!(said["status"], json!(400), "{said}");
        assert_eq!(said["body"]["kind"], json!(kind), "{said}");
    }
    let stale = "the selected collected record changed or is not in that collection";
    assert_eq!(rust_says[first_other]["body"]["error"], json!(unreadable));
    assert_eq!(rust_says[first_other + 1]["body"]["error"], json!(stale));
    assert_eq!(rust_says[first_other + 2]["body"]["error"], json!(stale));
    assert_eq!(rust_says[first_other + 3]["body"]["error"], json!("that is not a Magnet id"));
    for said in &rust_says[first_other + other_raising.len()..after_other] {
        assert_eq!(
            said,
            &json!({"status": 400, "body": {"error": unreadable, "kind": "Unreadable"}}),
        );
    }
    let rust_rows = rows(&work);
    for (table, p) in &python_rows {
        let r = &rust_rows[table];
        assert_eq!(p.len(), r.len(), "the same number of {table} rows");
        for (p, r) in p.iter().zip(r) {
            assert_eq!(p, r, "one {table} row, column for column");
        }
    }
}

/// `"all"` among managed requests: those that may be carried are, historic and accented ones
/// included; those that may not are left out, nothing audited.
#[test]
fn the_rust_door_sweeps_managed_requests_as_python_s_door_does() {
    let work = scratch("managed-all").join("work");
    let made = python()
        .arg("-c")
        .arg("import sys\nfrom mentis.api import create_corpus\ncreate_corpus(sys.argv[1]).close()")
        .arg(&work)
        .output()
        .unwrap();
    assert!(
        made.status.success(),
        "{}",
        String::from_utf8_lossy(&made.stderr)
    );
    let ids: Value = serde_json::from_str(&side(&[
        "seed-managed",
        work.to_str().unwrap(),
        "unedited",
    ]))
    .unwrap();
    let base = work.with_file_name("seeded");
    copy(&work, &base);
    let r = &ids["coord"];
    let coordinating = json!({"participant": ids["coach"], "instance": r["exe"],
        "runtime": "claude", "scope": "organising", "operations": ["coordinate"],
        "expectation": r["exp"], "conversation": r["conversation"], "run": r["run"],
        "delivered": []});
    let steps: Vec<Value> = ["a1", "a1", "a2"]
        .iter()
        .enumerate()
        .map(|(n, key)| {
            json!({"grant": coordinating, "op": "resume_intake",
                   "args": {"expectation": "all", "op_key": key}, "at": T0 + n as f64,
                   "ids": (0..80).map(|i| format!("id-{n:04}-{i:02}")).collect::<Vec<_>>()})
        })
        .collect();
    let file = base.with_file_name("steps.json");
    std::fs::write(&file, Value::from(steps.clone()).to_string()).unwrap();
    let python_says: Vec<Value> = serde_json::from_str(&side(&[
        "run",
        work.to_str().unwrap(),
        file.to_str().unwrap(),
    ]))
    .unwrap();
    let python_rows = rows(&work);
    std::fs::remove_dir_all(&work).unwrap();
    copy(&base, &work);
    let w = window(&work);
    let (writer, task) = Writer::open(&work, WriterConfig::default()).unwrap();
    let rust_says: Vec<Value> = steps.iter().map(|s| rust_answer(&writer, &w, s)).collect();
    drop(writer);
    task.join();
    for (i, (p, r)) in python_says.iter().zip(&rust_says).enumerate() {
        assert_eq!(p, r, "step {i}");
    }
    let resumed: Vec<&str> = rust_says[0]["body"]["resumed"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["expectation"].as_str().unwrap())
        .collect();
    let want: Vec<&str> = ["legacy", "plain", "accented", "referring"]
        .iter()
        .map(|k| ids[*k].as_str().unwrap())
        .collect();
    assert_eq!(resumed, want);
    let rust_rows = rows(&work);
    for (table, p) in &python_rows {
        let r = &rust_rows[table];
        assert_eq!(p.len(), r.len(), "the same number of {table} rows");
        for (p, r) in p.iter().zip(r) {
            assert_eq!(p, r, "one {table} row, column for column");
        }
    }
}

/// Requests intake left unassigned whose Magnet definition Python raises on past
/// `message_context.accepted` (not `Refused`): alone, `resume_intake` raises inside the request's
/// own transaction; `"all"` raises out of `resumable_intake` before anything is resumed. Either
/// way the route answers 400 `{error: str(exc), kind: <class>}` and nothing is written, keyed or
/// not, as Python's door does, byte for byte and row for row.
#[test]
fn the_rust_door_answers_what_resume_intake_raises_as_python_s_door_does() {
    let work = scratch("managed-raising").join("work");
    let made = python()
        .arg("-c")
        .arg("import sys\nfrom mentis.api import create_corpus\ncreate_corpus(sys.argv[1]).close()")
        .arg(&work)
        .output()
        .unwrap();
    assert!(
        made.status.success(),
        "{}",
        String::from_utf8_lossy(&made.stderr)
    );
    let ids: Value = serde_json::from_str(&side(&[
        "seed-managed",
        work.to_str().unwrap(),
        "raising",
    ]))
    .unwrap();
    let base = work.with_file_name("seeded");
    copy(&work, &base);
    let r = &ids["coord"];
    let coordinating = json!({"participant": ids["coach"], "instance": r["exe"],
        "runtime": "claude", "scope": "organising", "operations": ["coordinate"],
        "expectation": r["exp"], "conversation": r["conversation"], "run": r["run"],
        "delivered": []});
    let s = |k: &str| ids[k].as_str().unwrap().to_owned();
    let asked: Vec<(String, Option<&str>)> = vec![
        (s("u_unreadable"), Some("r1")),
        (s("u_unreadable"), None),
        (s("u_notamagnet"), Some("r2")),
        (s("u_notamagnet"), None),
        ("all".into(), Some("r3")),
        ("all".into(), None),
        // Alone, one that may be carried still is.
        (s("plain"), Some("r4")),
    ];
    let steps: Vec<Value> = asked
        .iter()
        .enumerate()
        .map(|(n, (which, key))| {
            let mut args = json!({"expectation": which});
            if let Some(key) = key {
                args["op_key"] = json!(key);
            }
            json!({"grant": coordinating, "op": "resume_intake", "args": args,
                   "at": T0 + n as f64,
                   "ids": (0..80).map(|i| format!("id-{n:04}-{i:02}")).collect::<Vec<_>>()})
        })
        .collect();
    let file = base.with_file_name("steps.json");
    std::fs::write(&file, Value::from(steps.clone()).to_string()).unwrap();
    let python_says: Vec<Value> = serde_json::from_str(&side(&[
        "run",
        work.to_str().unwrap(),
        file.to_str().unwrap(),
    ]))
    .unwrap();
    let python_rows = rows(&work);
    std::fs::remove_dir_all(&work).unwrap();
    copy(&base, &work);
    let w = window(&work);
    let (writer, task) = Writer::open(&work, WriterConfig::default()).unwrap();
    let rust_says: Vec<Value> = steps.iter().map(|s| rust_answer(&writer, &w, s)).collect();
    drop(writer);
    task.join();
    for (i, (p, r)) in python_says.iter().zip(&rust_says).enumerate() {
        println!("step {i}: {p}");
        assert_eq!(p, r, "step {i}: {}", steps[i]);
    }
    let unreadable = "the Magnet definition mag-unreadable0 is not one: \
                      definition mag-unreadable0: 'sources' is missing";
    for i in [0, 1, 4, 5] {
        assert_eq!(
            rust_says[i],
            json!({"status": 400, "body": {"error": unreadable, "kind": "Unreadable"}}),
            "step {i}"
        );
    }
    for i in [2, 3] {
        assert_eq!(
            rust_says[i],
            json!({"status": 400, "body": {"error": "that is not a Magnet id",
                                           "kind": "BadRequest"}}),
            "step {i}"
        );
    }
    assert_eq!(rust_says[6]["body"]["resumed"], json!(true), "{}", rust_says[6]);
    let rust_rows = rows(&work);
    for (table, p) in &python_rows {
        let r = &rust_rows[table];
        assert_eq!(p.len(), r.len(), "the same number of {table} rows");
        for (p, r) in p.iter().zip(r) {
            assert_eq!(p, r, "one {table} row, column for column");
        }
    }
}

/// `resume_intake` leaves to Python what it does not read, with nothing written: a name that
/// isn't text, and a run the authority in force does not admit.
#[test]
fn what_resume_intake_forwards_it_leaves_unwritten() {
    let (base, ids) = seeded("resume-intake-forward");
    let s = |k: &str| ids[k].as_str().unwrap().to_owned();
    let mut coordinating = grant(&s("coach"), "E-coord", Some(&s("coord_req")), &s("c1"));
    coordinating["scope"] = json!("organising");
    coordinating["operations"] = json!(["coordinate"]);
    // A run whose request the record grants no `coordinate`: what its grant was minted with is
    // not what decides (the authority in force is), so this is a request with none.
    let uncoordinated = grant(&s("coach"), "E-plain", Some(&s("plain")), &s("c1"));
    let cases = [
        (coordinating.clone(), json!({"expectation": ["a"], "op_key": "rf2"})),
        // Not admitted by the authority in force: Python's door words that refusal.
        (uncoordinated, json!({"expectation": s("in_open"), "op_key": "rf4"})),
    ];
    let before = rows(&base);
    let w = window(&base);
    let (writer, task) = Writer::open(&base, WriterConfig::default()).unwrap();
    for (i, (g, args)) in cases.iter().enumerate() {
        let step = json!({"grant": g, "op": "resume_intake", "args": args, "at": T0,
                          "ids": (0..20).map(|n| format!("rf{i}-{n}")).collect::<Vec<_>>()});
        let got = rust_answer(&writer, &w, &step);
        assert!(got.get("forwarded").is_some(), "case {i} forwards: {got}");
        println!("case {i}: {}", got["forwarded"]);
    }
    drop(writer);
    task.join();
    assert_eq!(rows(&base), before, "nothing written");
}

/// Two coordinating runs resuming one request at the same moment: exactly one carries it, and the
/// other is told it is already assigned. Idempotent by the record, not by a key.
#[test]
fn concurrent_resumptions_of_one_intake_request_assign_it_once() {
    let (base, ids) = seeded("resume-intake-concurrent");
    let s = |k: &str| ids[k].as_str().unwrap().to_owned();
    let mut coordinating = grant(&s("coach"), "E-coord", Some(&s("coord_req")), &s("c1"));
    coordinating["scope"] = json!("organising");
    coordinating["operations"] = json!(["coordinate"]);
    let w = window(&base);
    let (writer, task) = Writer::open(&base, WriterConfig::default()).unwrap();
    let writer = Arc::new(writer);
    let answers: Vec<Value> = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..16)
            .map(|i| {
                let (writer, w, g, which) =
                    (writer.clone(), w.clone(), coordinating.clone(), s("in_open"));
                scope.spawn(move || {
                    let step = json!({"grant": g, "op": "resume_intake",
                        "args": {"expectation": which, "op_key": format!("each-{i}")}, "at": T0,
                        "ids": (0..8).map(|n| format!("ri{i:02}-{n}")).collect::<Vec<_>>()});
                    rust_answer(&writer, &w, &step)
                })
            })
            .collect();
        handles.into_iter().map(|h| h.join().unwrap()).collect()
    });
    drop(writer);
    task.join();
    let resumed: Vec<&Value> = answers
        .iter()
        .filter(|a| a["body"]["resumed"] == json!(true))
        .collect();
    assert_eq!(resumed.len(), 1, "one resumption: {answers:?}");
    for a in answers.iter().filter(|a| a["body"]["resumed"] != json!(true)) {
        assert!(
            a["body"]["error"].as_str().unwrap().contains("already assigned"),
            "{a}"
        );
    }
    let assigned = rows(&base)["operational"]
        .iter()
        .filter(|r| r.contains("\"expectation-assigned\"") && r.contains(&s("in_open")))
        .count();
    assert_eq!(assigned, 1, "assigned once");
}

/// The fills (`answer`, `timer`): each step answered by Python's door and by the Rust job on a
/// copy of one seeded Brain, answer for answer and row for row.
fn fill_steps(ids: &Value) -> Vec<Value> {
    let s = |k: &str| ids[k].as_str().unwrap().to_owned();
    let f = |k: &str| ids["fills"][k].as_str().unwrap().to_owned();
    let c1 = s("c1");
    let plain = grant(&s("coach"), "E-plain", Some(&s("plain")), &c1);
    let found = grant(&s("builder"), "E-found", Some(&s("finding")), &c1);
    let none = grant(&s("coach"), "E-none", None, &c1);
    let mut out = Vec::new();
    let mut n = 0;
    let mut step = |g: &Value, op: &str, args: Value| {
        n += 1;
        out.push(json!({"grant": g, "op": op, "args": args, "at": T0 + n as f64,
                        "ids": (0..20).map(|i| format!("id-{n:04}-{i}")).collect::<Vec<_>>()}));
    };
    let (plan, set, first) = (f("plan"), f("plan_set"), f("first"));
    let op = "answer";
    // Over @Builder's head on the same field: both kept, a conflict; a resend; then an answer
    // naming both settles it, with a note.
    step(&plain, op, json!({"post": plan, "block": "plan", "field": "when", "value": "tuesday", "op_key": "f1"}));
    step(&plain, op, json!({"post": plan, "block": "plan", "field": "when", "value": "tuesday", "op_key": "f1"}));
    step(&plain, op, json!({"set": set, "field": "when", "value": "wed", "replaces": [first, "id-0001-0"],
                            "note": "  agreed  ", "op_key": "f2"}));
    // The block's rules: a value out of bounds is kept with its problem; one of the wrong shape
    // and an unknown field are refused.
    step(&plain, op, json!({"set": set, "field": "count", "value": "9", "op_key": "f3"}));
    step(&plain, op, json!({"set": set, "field": "count", "value": 9, "op_key": "f4"}));
    step(&plain, op, json!({"set": set, "field": "nosuch", "value": 1, "op_key": "f5"}));
    step(&plain, op, json!({"set": set, "field": "ok", "value": true, "note": " ", "op_key": "f6"}));
    // What the call must say.
    step(&plain, op, json!({"set": set, "value": 1, "op_key": "f7"}));
    step(&plain, op, json!({"set": set, "field": "when", "op_key": "f8"}));
    step(&none, op, json!({"set": set, "field": "when", "value": "x", "op_key": "f9"}));
    step(&plain, op, json!({"set": set, "row": {"a": 1}, "new_field": "x", "op_key": "f10"}));
    step(&plain, op, json!({"field": "when", "value": "x", "op_key": "f11"}));
    // Somebody's own set; a deleted post, by its post and by its set; a post since edited (its
    // set opened against the current version); a block with errors; one not there; a part not
    // there; a Conversation the run was not dispatched into; nothing at all.
    step(&plain, op, json!({"set": f("builder_own"), "field": "when", "value": "x", "op_key": "f12"}));
    step(&plain, op, json!({"post": f("gone"), "block": "plan", "field": "when", "value": "x", "op_key": "f13"}));
    step(&plain, op, json!({"set": f("gone_set"), "field": "when", "value": "x", "op_key": "f14"}));
    step(&plain, op, json!({"post": f("edited"), "block": " plan ", "field": "when", "value": "x", "op_key": "f15"}));
    step(&plain, op, json!({"post": plan, "block": "broken", "field": "kind", "value": "a", "op_key": "f16"}));
    step(&plain, op, json!({"post": plan, "block": "nosuch", "field": "when", "value": "x", "op_key": "f17"}));
    step(&plain, op, json!({"post": plan, "block": "plan", "part": 1, "field": "when", "value": "x", "op_key": "f18"}));
    step(&plain, op, json!({"post": f("away"), "block": "plan", "field": "when", "value": "x", "op_key": "f19"}));
    step(&plain, op, json!({"post": "ent-ffffffffffff", "block": "x", "field": "when", "value": "x", "op_key": "f20"}));
    step(&plain, op, json!({"set": "ent-ffffffffffff", "field": "when", "value": "x", "op_key": "f21"}));
    step(&plain, op, json!({"set": plan, "field": "when", "value": "x", "op_key": "f22"}));
    // What it replaces: another field's answer, one not in the set; a single id as a list of one.
    step(&plain, op, json!({"set": set, "field": "count", "value": "2", "replaces": first, "op_key": "f23"}));
    step(&plain, op, json!({"set": set, "field": "when", "value": "2", "replaces": ["ent-ffffffffffff"], "op_key": "f24"}));
    // A holder answers in their own set; a part Python's `or 0` reads as 0.
    step(&found, op, json!({"set": f("builder_own"), "field": "when", "value": "friday", "op_key": "f25"}));
    step(&plain, op, json!({"post": plan, "block": "plan", "part": 0.0, "field": "when", "value": "y"}));

    // Proposals (P2b): on the block addressed to the owner an agent only proposes, quoting the
    // owner's own words; a new row or field anywhere quotes somebody else's.
    let (cut, ow, bw) = (s("cutover"), f("owner_words"), f("builder_words"));
    let words = "after 22:00 tonight \u{1F44D}\u{1F3FD} fine";
    let cp = |a: usize, b: usize| words.chars().skip(a).take(b - a).collect::<String>();
    step(&plain, op, json!({"set": cut, "field": "when", "value": "22:00"}));
    step(&plain, op, json!({"set": cut, "field": "when", "value": "22:00", "words": ow, "passage": "x"}));
    step(&plain, op, json!({"set": cut, "field": "when", "value": "22:00", "words": bw,
                            "passage": {"start": 0, "end": 5, "expected_excerpt": "after"}}));
    step(&plain, op, json!({"set": cut, "field": "when", "value": "22:00", "words": ow,
                            "passage": {"start": 6, "end": 11, "expected_excerpt": cp(6, 11)}, "op_key": "p1"}));
    step(&plain, op, json!({"set": cut, "field": "when", "value": "22:00", "words": ow,
                            "passage": {"start": 6, "end": 11, "expected_excerpt": cp(6, 11)}, "op_key": "p1"}));
    step(&plain, op, json!({"set": cut, "field": "when", "value": 5, "words": ow,
                            "passage": {"start": 6, "end": 11, "expected_excerpt": cp(6, 11)}}));
    // Edges: inside the emoji's modifier, the whole emoji, in UTF-16 units, a mismatched excerpt,
    // an empty passage, a unit that is none, offsets that aren't integers.
    step(&plain, op, json!({"set": cut, "field": "when", "value": "x", "words": ow,
                            "passage": {"start": 20, "end": 21, "expected_excerpt": cp(20, 21)}}));
    step(&plain, op, json!({"set": cut, "field": "when", "value": "x", "words": ow,
                            "passage": {"start": 20, "end": 22, "expected_excerpt": cp(20, 22)}}));
    step(&plain, op, json!({"set": cut, "field": "when", "value": "x", "words": ow,
                            "passage": {"start": 20, "end": 24, "unit": "utf16", "expected_excerpt": cp(20, 22)}}));
    step(&plain, op, json!({"set": cut, "field": "when", "value": "x", "words": ow,
                            "passage": {"start": 20, "end": 23, "unit": "utf16", "expected_excerpt": "x"}}));
    step(&plain, op, json!({"set": cut, "field": "when", "value": "x", "words": ow,
                            "passage": {"start": 0, "end": 99, "unit": "utf16", "expected_excerpt": "x"}}));
    step(&plain, op, json!({"set": cut, "field": "when", "value": "x", "words": ow,
                            "passage": {"start": 0, "end": 5, "expected_excerpt": "AFTER"}}));
    step(&plain, op, json!({"set": cut, "field": "when", "value": "x", "words": ow,
                            "passage": {"start": 3, "end": 3, "expected_excerpt": ""}}));
    step(&plain, op, json!({"set": cut, "field": "when", "value": "x", "words": ow,
                            "passage": {"start": 0, "end": 5, "unit": "bytes", "expected_excerpt": "after"}}));
    step(&plain, op, json!({"set": cut, "field": "when", "value": "x", "words": ow,
                            "passage": {"start": "0", "end": 5, "expected_excerpt": "after"}}));
    // A block of the post with no set yet: no own words to quote.
    step(&plain, op, json!({"post": s("block_post"), "block": "later", "field": "why", "value": "x"}));
    // A row and a field on the plan, quoting @Builder's words; a field it already has; a row of
    // nothing; one's own words.
    let quote = json!({"start": 0, "end": 5, "expected_excerpt": "three"});
    step(&plain, op, json!({"set": set, "row": {"who": "three", "when": "Friday"}, "words": bw, "passage": quote, "op_key": "p2"}));
    step(&plain, op, json!({"set": set, "row": {}, "words": bw, "passage": quote}));
    step(&plain, op, json!({"set": set, "row": {"who": 3}, "words": bw, "passage": quote}));
    step(&plain, op, json!({"set": set, "new_field": {"id": "when", "kind": "text"}, "words": bw, "passage": quote}));
    step(&plain, op, json!({"set": set, "new_field": {"id": "who", "kind": "text", "label": "Who?"}, "words": bw, "passage": quote, "op_key": "p3"}));
    step(&plain, op, json!({"set": set, "new_field": {"id": " ", "kind": "text"}, "words": bw, "passage": quote}));
    step(&plain, op, json!({"post": plan, "block": "plan", "new_field": "why", "words": bw, "passage": quote}));
    step(&found, op, json!({"set": set, "row": {"who": "me"}, "words": bw, "passage": quote}));

    let op = "timer";
    let timer = f("timer");
    step(&plain, op, json!({"post": timer, "block": "focus", "op_key": "m1"}));
    step(&plain, op, json!({"post": timer, "block": "focus", "tz": "America/New_York"}));
    step(&plain, op, json!({"post": timer, "block": "focus", "utc_offset": -300}));
    step(&plain, op, json!({"post": timer, "block": "focus", "utc_offset": 99999}));
    step(&plain, op, json!({"post": timer, "block": "focus", "tz": "Not/AZone"}));
    step(&plain, op, json!({"about": c1}));
    step(&plain, op, json!({"about": c1, "holder": s("coach"), "tz": "Europe/London"}));
    step(&plain, op, json!({"about": plan}));
    step(&plain, op, json!({"about": "ent-ffffffffffff"}));
    step(&plain, op, json!({"about": "  "}));
    step(&plain, op, json!({"about": c1, "action": "start"}));
    step(&plain, op, json!({}));
    step(&plain, op, json!({"post": f("bare_timer"), "block": "idle", "holder": s("builder")}));
    step(&plain, op, json!({"post": timer, "block": "nosuch"}));
    step(&plain, op, json!({"post": plan, "block": "plan"}));
    step(&plain, op, json!({"post": f("away"), "block": "plan"}));
    step(&plain, op, json!({"post": "ent-ffffffffffff", "block": "focus"}));
    step(&none, op, json!({"post": timer, "block": "focus"}));

    // Marks, on the owner's direction: the request this run carries names the timer exactly.
    let tm = grant(&s("coach"), "E-tm", Some(&f("directed")), &c1);
    let tm2 = grant(&s("coach"), "E-tm2", Some(&f("directed")), &c1);
    let bare = grant(&s("coach"), "E-bare", Some(&f("undirected")), &c1);
    let iso = |at: f64| {
        let t = at as i64;
        let (d, r) = (t.div_euclid(86_400), t.rem_euclid(86_400));
        // 2026-11-18 is day 20775 since the epoch; the seed's clock never leaves it.
        assert_eq!(d, 20775, "the fills' clock stays on 2026-11-18");
        format!("2026-11-18T{:02}:{:02}:{:02}Z", r / 3600, r % 3600 / 60, r % 60)
    };
    let mk = |action: &str| json!({"post": timer, "block": "focus", "action": action});
    // Refused: no carried request (lineage), a request not of the owner, one naming the timer by
    // a bare word, a block that is not a timer, a timer the request does not name, an action
    // that is none, a time on a start, a replaced mark on a start.
    step(&none, op, mk("start"));
    step(&found, op, mk("start"));
    step(&bare, op, mk("start"));
    step(&tm, op, json!({"post": plan, "block": "plan", "action": "start"}));
    step(&tm, op, json!({"post": f("bare_timer"), "block": "idle", "action": "start"}));
    step(&tm, op, mk("pause"));
    step(&tm, op, json!({"post": timer, "block": "focus", "action": "start", "at": iso(T0)}));
    step(&tm, op, json!({"post": timer, "block": "focus", "action": "box-end", "replaces": f("first_stop")}));
    step(&tm, op, json!({"post": timer, "block": "focus", "action": "start", "run": f("first_start")}));
    // A second start while the owner's run goes is kept with its problem; box-end and continue
    // belong to the run going now; a continue naming another run is refused.
    step(&tm, op, json!({"post": timer, "block": "focus", "action": "start", "op_key": "tm1"}));
    step(&tm, op, json!({"post": timer, "block": "focus", "action": "start", "op_key": "tm1"}));
    step(&tm, op, mk("box-end"));
    step(&tm, op, json!({"post": timer, "block": "focus", "action": "continue", "run": f("first_start")}));
    step(&tm, op, json!({"post": timer, "block": "focus", "action": "continue", "reason": "  still at it "}));
    // Stops: a correction of the first run's stop needs its time, between its start and the next
    // start; then the run going now; then nothing is.
    step(&tm, op, json!({"post": timer, "block": "focus", "action": "stop", "run": f("first_start")}));
    step(&tm, op, json!({"post": timer, "block": "focus", "action": "stop", "replaces": [f("first_stop")]}));
    step(&tm, op, json!({"post": timer, "block": "focus", "action": "stop", "replaces": [f("first_stop")], "at": iso(T0 - 1000.0)}));
    step(&tm, op, json!({"post": timer, "block": "focus", "action": "stop", "replaces": [f("first_stop")], "at": iso(T0 - 8000.0)}));
    step(&tm, op, json!({"post": timer, "block": "focus", "action": "stop", "replaces": [f("first_stop")], "at": "yesterday"}));
    step(&tm, op, json!({"post": timer, "block": "focus", "action": "stop", "replaces": [f("first_stop")], "at": "2026-11-18T10:00:00"}));
    step(&tm, op, json!({"post": timer, "block": "focus", "action": "stop", "replaces": [f("first_stop")],
                         "at": iso(T0 - 4000.0), "reason": "I stopped earlier", "op_key": "tm2"}));
    step(&tm, op, json!({"post": timer, "block": "focus", "action": "stop", "replaces": [f("first_stop")],
                         "at": iso(T0 - 3900.0)}));
    step(&tm, op, json!({"post": timer, "block": "focus", "action": "stop", "run": "ent-ffffffffffff"}));
    step(&tm, op, json!({"post": timer, "block": "focus", "action": "stop", "op_key": "tm3"}));
    step(&tm, op, mk("stop"));
    step(&tm, op, mk("box-end"));
    step(&tm, op, json!({"post": timer, "block": "focus"}));
    // Another run under the same request: the owner's direction ended with the first.
    step(&tm2, op, mk("start"));
    out
}

#[test]
fn the_rust_door_fills_as_python_s_door_does() {
    let (base, ids) = seeded("fills");
    let (a, b) = (base.with_file_name("python"), base.with_file_name("rust"));
    copy(&base, &a);
    copy(&base, &b);
    let steps = fill_steps(&ids);
    let file = base.with_file_name("steps.json");
    std::fs::write(&file, Value::from(steps.clone()).to_string()).unwrap();
    let python_says: Vec<Value> =
        serde_json::from_str(&side(&["run", a.to_str().unwrap(), file.to_str().unwrap()])).unwrap();
    let w = window(&b);
    let (writer, task) = Writer::open(&b, WriterConfig::default()).unwrap();
    let rust_says: Vec<Value> = steps.iter().map(|s| rust_answer(&writer, &w, s)).collect();
    drop(writer);
    task.join();
    assert_eq!(python_says.len(), rust_says.len());
    let mut wrong = Vec::new();
    for (i, (p, r)) in python_says.iter().zip(&rust_says).enumerate() {
        println!(
            "step {i} {} {}: {}",
            steps[i]["op"],
            steps[i]["args"],
            p["body"]["error"].as_str().map_or(format!("{}", p["status"]), |e| e.chars().take(100).collect())
        );
        if p != r {
            println!("  PYTHON {p}\n  RUST   {r}");
            wrong.push(i);
        }
    }
    assert!(wrong.is_empty(), "steps that differ: {wrong:?}");
    same_rows(&a, &b);
}

/// What the fills leave to Python forwards, with nothing written: an inner conversation key (`op`),
/// and arguments Python's `str()`/`list()`/equality would read its own way.
#[test]
fn what_the_fills_leave_to_python_forwards_with_nothing_written() {
    let (base, ids) = seeded("fills-forward");
    let s = |k: &str| ids[k].as_str().unwrap().to_owned();
    let f = |k: &str| ids["fills"][k].as_str().unwrap().to_owned();
    let plain = grant(&s("coach"), "E-plain", Some(&s("plain")), &s("c1"));
    let set = f("plan_set");
    let cases = [
        ("answer", json!({"set": set, "field": "when", "value": "x", "op": "k", "op_key": "x5"})),
        ("answer", json!({"set": set, "row": {"who": "x"}, "op": "k"})),
        ("answer", json!({"set": set, "field": "when", "value": "x", "replaces": [1]})),
        ("answer", json!({"set": set, "field": "when", "value": "x", "replaces": {"a": 1}})),
        ("answer", json!({"post": f("plan"), "block": "plan", "part": "0", "field": "when", "value": "x"})),
        ("timer", json!({"post": f("timer"), "block": "focus", "action": "stop", "op": "k"})),
        ("timer", json!({"about": ["x"]})),
    ];
    let before = rows(&base);
    let w = window(&base);
    let (writer, task) = Writer::open(&base, WriterConfig::default()).unwrap();
    for (i, (op, args)) in cases.iter().enumerate() {
        let step = json!({"grant": plain, "op": op, "args": args, "at": T0,
                          "ids": (0..20).map(|n| format!("x{i}-{n}")).collect::<Vec<_>>()});
        let got = rust_answer(&writer, &w, &step);
        assert!(got.get("forwarded").is_some(), "case {i} forwards: {got}");
        println!("case {i}: {}", got["forwarded"]);
    }
    drop(writer);
    task.join();
    assert_eq!(rows(&base), before, "nothing written");
}

#[test]
fn concurrent_answers_of_one_key_are_recorded_once() {
    sixteen_at_once(
        "fills-sixteen",
        |ids| {
            let s = |k: &str| ids[k].as_str().unwrap().to_owned();
            let set = ids["fills"]["plan_set"].as_str().unwrap().to_owned();
            (
                grant(&s("coach"), "E-plain", Some(&s("plain")), &s("c1")),
                json!({"set": set, "field": "ok", "value": true, "op_key": "sixteen"}),
            )
        },
        "answer",
        "answer-recorded",
    );
}

#[test]
fn concurrent_marks_of_one_key_are_recorded_once() {
    sixteen_at_once(
        "fills-sixteen-marks",
        |ids| {
            let s = |k: &str| ids[k].as_str().unwrap().to_owned();
            let f = |k: &str| ids["fills"][k].as_str().unwrap().to_owned();
            (
                grant(&s("coach"), "E-tm", Some(&f("directed")), &s("c1")),
                json!({"post": f("timer"), "block": "focus", "action": "box-end", "op_key": "sixteen"}),
            )
        },
        "timer",
        "timer-marked",
    );
}

/// The fills read the block's post, its sets and their members, and the request's own acts: none
/// of it grows with unrelated history, so neither does what each costs. (`time_spent` reads every
/// timer set, as Python's `entries_of_kind` does; unrelated Turns add none.)
#[test]
fn fills_cost_is_independent_of_tenfold_unrelated_history() {
    let (base, ids) = seeded("fills-tenfold");
    let s = |k: &str| ids[k].as_str().unwrap().to_owned();
    let f = |k: &str| ids["fills"][k].as_str().unwrap().to_owned();
    let c1 = s("c1");
    let plain = grant(&s("coach"), "E-plain", Some(&s("plain")), &c1);
    let tm = grant(&s("coach"), "E-tm", Some(&f("directed")), &c1);
    let probes = [
        (plain.clone(), "answer", json!({"post": f("plan"), "block": "plan", "field": "when", "value": "x", "op_key": "t1"})),
        (plain.clone(), "answer", json!({"set": s("cutover"), "field": "when", "value": "22:00", "words": f("owner_words"),
                                         "passage": {"start": 6, "end": 11, "expected_excerpt": "22:00"}, "op_key": "t2"})),
        (plain.clone(), "timer", json!({"post": f("timer"), "block": "focus", "tz": "Europe/Paris"})),
        (plain.clone(), "timer", json!({"about": c1})),
        (tm, "timer", json!({"post": f("timer"), "block": "focus", "action": "box-end", "op_key": "t3"})),
    ];
    let small_root = base.with_file_name("fills-small");
    let large_root = base.with_file_name("fills-large");
    copy(&base, &small_root);
    copy(&base, &large_root);
    let run = |root: &Path| {
        let w = window(root);
        let (writer, task) = Writer::open(root, WriterConfig::default()).unwrap();
        let mut out = Vec::new();
        for (i, (g, op, args)) in probes.iter().enumerate() {
            let step = json!({"grant": g, "op": op, "args": args, "at": T0,
                              "ids": (0..12).map(|n| format!("tf{i}-{n}")).collect::<Vec<_>>()});
            let started = Instant::now();
            let answer = rust_answer(&writer, &w, &step);
            out.push((answer, started.elapsed()));
        }
        drop(writer);
        task.join();
        out
    };
    let before = run(&small_root);
    let grown = grow_unrelated(&large_root, 2_000);
    assert_eq!(grown["turns"], 2_000);
    let after = run(&large_root);
    for (i, ((a, small), (b, large))) in before.iter().zip(&after).enumerate() {
        assert_eq!(a["status"], 200, "probe {i}: {a}");
        assert_eq!(a, b, "probe {i}: unrelated history cannot change what the fills answer");
        eprintln!("fills probe {i} over +{} unrelated Turns: {small:?} -> {large:?}", grown["turns"]);
        assert!(
            *large <= small.saturating_mul(10).max(Duration::from_millis(50)),
            "tenfold unrelated-history guard, probe {i}: {small:?} -> {large:?}"
        );
    }
}

/// SECVERIFY (area 2, authority at the native door). `propose_material` is an organising
/// operation (`ORGANISES`): Python's door holds a run to the authority IN FORCE
/// (`_authority_now`) before `permitted`, so a run minted with it, whose request the owner has
/// since narrowed (here: a request the record grants no organising authority at all), is
/// refused. The Rust door took the minted operations and its job read nothing more, so it
/// wrote the material. It must forward with nothing written, as every other organising op does.
#[test]
fn propose_material_is_held_to_the_authority_in_force_not_the_minted_grant() {
    let (base, ids) = seeded("propose-material-narrowed");
    let s = |k: &str| ids[k].as_str().unwrap().to_owned();
    let mut minted = grant(&s("coach"), "E-plain", Some(&s("plain")), &s("c1"));
    minted["scope"] = json!("organising");
    minted["operations"] = json!(["propose_material"]);
    let step = json!({"grant": minted, "op": "propose_material",
        "args": {"kind": "note", "body": {"text": "kept anyway"}, "op_key": "pm-narrowed"},
        "at": T0, "ids": (0..20).map(|n| format!("pmn-{n}")).collect::<Vec<_>>()});
    // Python's door: not admitted.
    let a = base.with_file_name("python");
    copy(&base, &a);
    let file = base.with_file_name("narrowed.json");
    std::fs::write(&file, Value::from(vec![step.clone()]).to_string()).unwrap();
    let python_says: Vec<Value> =
        serde_json::from_str(&side(&["run", a.to_str().unwrap(), file.to_str().unwrap()])).unwrap();
    assert_eq!(python_says, vec![json!({"status": "not admitted"})]);
    // The Rust job: forwards, nothing written.
    let before = rows(&base);
    let w = window(&base);
    let (writer, task) = Writer::open(&base, WriterConfig::default()).unwrap();
    let got = rust_answer(&writer, &w, &step);
    drop(writer);
    task.join();
    assert!(got.get("forwarded").is_some(), "forwards: {got}");
    assert_eq!(rows(&base), before, "nothing written");
    // And the door hands it to the job rather than deciding from the minted operations.
    assert!(turns::admits_in_job("propose_material"));
}

/// Every R-class authority site reconB named is stopped by the same pre-shape door gate. The
/// operation modules still repeat this check at the writer's record position; this list prevents
/// any one of those forwards becoming a compatibility/availability answer at the front again.
#[test]
fn every_r_class_authority_site_is_admitted_at_the_native_door() {
    for op in [
        "open_conversation",
        "open_topic",
        "respond",
        "summon_participant",
        "propose_material",
        "deep_dive",
        "resume_intake",
        "change_workflow",
        "delegate",
        "attach_follow_up",
        "workspace_objects",
    ] {
        assert!(turns::admits_in_job(op), "R-class site omitted: {op}");
    }
}

/// SECVERIFY (area 2, narrowing by what a run was delivered): a dispatched run proposes successors
/// only to material it was delivered -- by `of` (a revision) or by `replaces` -- so a run can
/// improve the Discipline it worked under and reach no other (`worker.py`, "ONE GATE FOR BOTH
/// DOORS"). Python refuses each; the Rust job forwards each and writes nothing; delivered, the
/// same revision is the job's own.
#[test]
fn a_dispatched_run_proposes_no_successor_to_material_it_was_not_delivered() {
    let (base, ids) = seeded("undelivered-successor");
    let s = |k: &str| ids[k].as_str().unwrap().to_owned();
    let c1 = s("c1");
    let mut material = grant(&s("coach"), "E-plain", Some(&s("plain")), &c1);
    material["persona"] = json!(s("persona"));
    let mut n = 0;
    let mut step = |g: &Value, op: &str, args: Value| {
        n += 1;
        json!({"grant": g, "op": op, "args": args, "at": T0 + n as f64,
               "ids": (0..20).map(|i| format!("ud-{n:02}-{i}")).collect::<Vec<_>>()})
    };
    let lesson = step(&material, "record_material", json!({"kind": "lesson",
        "body": {"text": "warm before measuring"}, "basis": [c1.clone()], "op_key": "ud1"}));
    let other = step(&material, "record_material", json!({"kind": "lesson",
        "body": {"text": "warm twice"}, "basis": [c1.clone()], "op_key": "ud2"}));
    let (first, second) = ("ud-01-0", "ud-02-0");
    let refused = vec![
        step(&material, "propose_revision", json!({"of": first,
            "body": {"text": "warm three times"}, "because": "x", "op_key": "ud3"})),
        step(&material, "request_adoption", json!({"of": first,
            "body": {"text": "warm four times"}, "because": "x", "op_key": "ud4"})),
        step(&material, "request_adoption", json!({"entry": second, "replaces": [first],
            "because": "x", "op_key": "ud5"})),
    ];
    // Python's door refuses each, naming what was not delivered.
    let a = base.with_file_name("python");
    copy(&base, &a);
    let file = base.with_file_name("undelivered.json");
    let mut all = vec![lesson.clone(), other.clone()];
    all.extend(refused.iter().cloned());
    std::fs::write(&file, Value::from(all).to_string()).unwrap();
    let python_says: Vec<Value> =
        serde_json::from_str(&side(&["run", a.to_str().unwrap(), file.to_str().unwrap()])).unwrap();
    for said in &python_says[2..] {
        assert!(said.to_string().contains("was not delivered to this run"), "{said}");
    }
    // The Rust job: the two lessons are its own; each successor to undelivered material forwards
    // and writes nothing.
    let w = window(&base);
    let (writer, task) = Writer::open(&base, WriterConfig::default()).unwrap();
    for made in [&lesson, &other] {
        let got = rust_answer(&writer, &w, made);
        assert!(got.get("forwarded").is_none(), "{got}");
    }
    drop(writer);
    task.join();
    let before = rows(&base);
    let (writer, task) = Writer::open(&base, WriterConfig::default()).unwrap();
    // Revisions and the plain request with `replaces` are answered natively, in Python's words.
    for asked in &refused {
        let got = rust_answer(&writer, &w, asked);
        assert!(got.get("forwarded").is_none(), "answered natively: {got}");
        assert!(got.to_string().contains("was not delivered to this run"), "{got}");
    }
    drop(writer);
    task.join();
    assert_eq!(rows(&base), before, "nothing written");
    // Delivered, the same revision is answered natively.
    let mut delivered = material.clone();
    delivered["delivered"] = json!([first]);
    let revision = step(&delivered, "propose_revision", json!({"of": first,
        "body": {"text": "warm three times"}, "because": "x", "op_key": "ud6"}));
    let (writer, task) = Writer::open(&base, WriterConfig::default()).unwrap();
    let got = rust_answer(&writer, &w, &revision);
    drop(writer);
    task.join();
    assert!(got.get("forwarded").is_none(), "delivered, it is the job's: {got}");
}

/// The shared artifact `describe` read helper (`mentis_ops::window::objects::describe_artifact` /
/// `describe_artifacts`): verifies every state (`held`, `held-but-missing`, `held-but-corrupt`,
/// `not-an-artifact`, `unknown`), the fixed 2-statement budget, and that both `record_material`
/// and `contribute` match Python when a held blob is corrupted in-place (same byte length).
#[test]
fn describe_artifact_helper_checks_held_missing_corrupt_and_fixed_statements() {
    use mentis_ops::window::objects::{
        DESCRIBE_STATEMENTS, Verify, describe_artifact, describe_artifacts,
    };
    use mentis_record::{Brain, BrainOpener, ReadClass, RecordReader};

    let (base, ids) = seeded("describe-helper");
    let f0 = ids["files"][0].as_str().unwrap().to_owned();
    let f1 = ids["files"][1].as_str().unwrap().to_owned();
    let f2 = ids["files"][2].as_str().unwrap().to_owned();
    let d0 = ids["file_digests"][0].as_str().unwrap().to_owned();
    let d1 = ids["file_digests"][1].as_str().unwrap().to_owned();
    let c1 = ids["c1"].as_str().unwrap().to_owned();
    let missing = "adm-000000000000".to_owned();

    let w = window(&base);
    let record = Brain::open(&base).unwrap();
    let refs = vec![f0.clone(), f1.clone(), f2.clone(), c1.clone(), missing.clone()];
    let mut scope = record.read_scope(ReadClass::Foreground).unwrap();
    let before = scope.statements();
    let batch = describe_artifacts(&w, scope.as_mut(), &refs, Verify::Full).unwrap();
    assert_eq!(scope.statements() - before, DESCRIBE_STATEMENTS);
    drop(scope);

    assert!(batch[&f0].is_held());
    assert_eq!(batch[&f0].held_ref(), Some((d0.as_str(), 12)));
    assert!(batch[&f0].matches_digest_prefix(&d0[..12]));
    assert!(!batch[&f0].matches_digest_prefix("aaaaaaaaaaaa"));
    assert!(batch[&f1].is_held());
    assert_eq!(batch[&f1].held_ref(), Some((d1.as_str(), 8)));
    assert_eq!(batch[&f2].state, "held-but-missing");
    assert!(!batch[&f2].is_held());
    assert_eq!(batch[&f2].held_ref(), None);
    assert_eq!(batch[&c1].state, "not-an-artifact");
    assert_eq!(batch[&missing].state, "unknown");

    // Corrupt `f1` in-place with the exact same byte length (8 bytes).
    let blob = base.join("artifacts").join("sha256").join(&d1[..2]).join(&d1);
    std::fs::write(&blob, b"CORRUPT!").unwrap();

    let mut scope = record.read_scope(ReadClass::Foreground).unwrap();
    let exists = describe_artifact(&w, scope.as_mut(), &f1, Verify::Exists).unwrap();
    let full = describe_artifact(&w, scope.as_mut(), &f1, Verify::Full).unwrap();
    drop(scope);
    drop(record);
    assert_eq!(exists.state, "held");
    assert_eq!(full.state, "held-but-corrupt");
    assert!(!full.is_held());
    assert_eq!(full.held_ref(), None);

    // Both `record_material` (plain + byte-range) and `contribute` (plain + byte-range) must match
    // Python byte-for-byte on the corrupted artifact.
    let s = |k: &str| ids[k].as_str().unwrap().to_owned();
    let mut organising = grant(&s("coach"), "E-corrupt", Some(&s("plain")), &c1);
    organising["scope"] = json!("organising");
    let cli = session_grant(&ids, "S-corrupt-1111", Some("devbox"));
    let f1_cite = format!("{f1}@{}[0:4]", &d1[..12]);
    let script = vec![
        json!({"grant": organising.clone(), "op": "record_material",
               "args": {"kind": "lesson", "body": {"text": "x"}, "basis": [f1.clone()], "op_key": "cor1"},
               "at": T0 + 1.0, "ids": (0..20).map(|i| format!("cor-1-{i}")).collect::<Vec<_>>()}),
        json!({"grant": organising, "op": "record_material",
               "args": {"kind": "lesson", "body": {"text": "x"}, "basis": [f1_cite.clone()], "op_key": "cor2"},
               "at": T0 + 2.0, "ids": (0..20).map(|i| format!("cor-2-{i}")).collect::<Vec<_>>()}),
        json!({"grant": cli, "op": "contribute",
               "args": {"kind": "finding", "text": "corrupt evidence ignored", "evidence": [f1.clone(), f1_cite], "op_key": "cor3"},
               "at": T0 + 3.0, "ids": (0..20).map(|i| format!("cor-3-{i}")).collect::<Vec<_>>()}),
    ];

    let py_copy = base.with_file_name("corrupt-python");
    let rs_copy = base.with_file_name("corrupt-rust");
    copy(&base, &py_copy);
    copy(&base, &rs_copy);
    let file = base.with_file_name("corrupt-steps.json");
    std::fs::write(&file, Value::from(script.clone()).to_string()).unwrap();
    let python_says: Vec<Value> =
        serde_json::from_str(&side(&["run", py_copy.to_str().unwrap(), file.to_str().unwrap()])).unwrap();

    let rs_w = window(&rs_copy);
    let (writer, task) = Writer::open(&rs_copy, WriterConfig::default()).unwrap();
    let rust_says: Vec<Value> = script.iter().map(|st| rust_answer(&writer, &rs_w, st)).collect();
    drop(writer);
    task.join();

    for (i, (py, rs)) in python_says.iter().zip(rust_says.iter()).enumerate() {
        assert!(rs.get("forwarded").is_none(), "corrupt step {i} forwarded: {rs}");
        assert_eq!(rs, py, "corrupt step {i} differs");
    }
    assert_eq!(rows(&rs_copy), rows(&py_copy), "corrupt database rows differ");
}

/// `transfer_coordination` and the owner's transfer: one coordinator per Work, recorded; handed on
/// only by the owner, by the current coordinator holding `coordinate`, or -- while nobody
/// coordinates -- by the carrier holding `coordinate`; every other attempt refused, writing nothing.
#[test]
fn coordination_changes_hands_only_by_who_may() {
    let (base, ids) = seeded("coordination");
    let s = |k: &str| ids[k].as_str().unwrap().to_owned();
    let c1 = s("c1");
    let w = window(&base);
    let (writer, task) = Writer::open(&base, WriterConfig::default()).unwrap();
    let mut n = 0;
    let mut ask = |g: &Value, args: Value| {
        n += 1;
        rust_answer(
            &writer,
            &w,
            &json!({"grant": g, "op": "transfer_coordination", "args": args, "at": T0 + n as f64,
                    "ids": (0..8).map(|i| format!("co-{n}-{i}")).collect::<Vec<_>>()}),
        )
    };
    let boundary = |got: &Value| got["body"]["refusal"]["boundary"].as_str().map(str::to_owned);
    let plain = grant(&s("coach"), "E-plain", Some(&s("plain")), &c1);
    let coach = grant(&s("coach"), "E-coord", Some(&s("coord_req")), &c1);
    let builder = grant(&s("builder"), "E-builder", Some(&s("coord_req")), &c1);

    // No organising authority on the request this run carries.
    let got = ask(&plain, json!({"to": s("builder"), "because": "b", "op_key": "t1"}));
    assert_eq!(boundary(&got).as_deref(), Some("coordination"), "{got}");
    // Not a Participant; no reason; nobody named.
    let got = ask(&coach, json!({"to": s("c1"), "because": "b", "op_key": "t2"}));
    assert_eq!(boundary(&got).as_deref(), Some("target"), "{got}");
    let got = ask(&coach, json!({"to": "ent-ffffffffffff", "because": "b", "op_key": "t3"}));
    assert_eq!(boundary(&got).as_deref(), Some("missing"), "{got}");
    let got = ask(&coach, json!({"to": s("builder"), "op_key": "t4"}));
    assert_eq!(got["status"], 403, "{got}");
    let got = ask(&coach, json!({"because": "b", "op_key": "t5"}));
    assert_eq!(got["status"], 403, "{got}");
    // `coordinate` held on the request this run carries reaches no other: `plain` permits none.
    let got = ask(&coach, json!({"expectation": s("plain"), "to": s("builder"), "because": "b", "op_key": "t5a"}));
    assert_eq!(boundary(&got).as_deref(), Some("coordination"), "{got}");
    // Its carrier, but from a run carrying another request, may not name the first coordinator,
    // though both requests permit `coordinate`.
    let elsewhere = grant(&s("coach"), "E-elsewhere", Some(&s("coord_other")), &c1);
    let got = ask(&elsewhere, json!({"expectation": s("coord_req"), "to": s("builder"), "because": "b", "op_key": "t5b"}));
    assert_eq!(boundary(&got).as_deref(), Some("ownership"), "{got}");
    // Nobody coordinates it, and the builder does not carry it.
    let got = ask(&builder, json!({"to": s("builder"), "because": "b", "op_key": "t6"}));
    assert_eq!(boundary(&got).as_deref(), Some("ownership"), "{got}");
    // Its carrier, holding coordinate, names the first coordinator.
    let got = ask(&coach, json!({"to": s("builder"), "because": "the builder integrates", "op_key": "t7"}));
    assert_eq!(got["status"], 200, "{got}");
    assert_eq!(got["body"]["coordinator"], json!(s("builder")));
    assert_eq!(got["body"]["from"], Value::Null);
    // Now only the coordinator hands it on: the carrier may not take it back.
    let got = ask(&coach, json!({"to": s("coach"), "because": "mine again", "op_key": "t8"}));
    assert_eq!(boundary(&got).as_deref(), Some("ownership"), "{got}");
    let got = ask(&builder, json!({"to": s("builder"), "because": "again", "op_key": "t9"}));
    assert_eq!(boundary(&got).as_deref(), Some("state"), "{got}");
    let got = ask(&builder, json!({"to": s("coach"), "because": "handing back", "op_key": "t10"}));
    assert_eq!(got["status"], 200, "{got}");
    assert_eq!(got["body"]["from"], json!(s("builder")));
    // A resend under its key is the first answer, and records nothing more.
    let again = ask(&builder, json!({"to": s("coach"), "because": "handing back", "op_key": "t10"}));
    assert_eq!(again["body"]["act"], got["body"]["act"], "{again}");

    // The owner may record a transfer at any time; it names who held it before.
    let owner = |work: &str, body: Value| {
        mentis_server::coordination::owner_transfer(
            &writer,
            &base,
            work.to_owned(),
            &body,
            T0 + 100.0,
            Box::new(|p: &str| format!("{p}-owner-{}", rand_suffix())),
        )
        .unwrap()
    };
    let done = owner(&s("coord_req"), json!({"to": s("builder"), "because": "owner's call"})).unwrap();
    assert_eq!(done["from"], json!(s("coach")));
    let (status, said) = owner(&s("coord_req"), json!({"to": s("builder"), "because": "again"})).unwrap_err();
    assert_eq!((status, said["kind"].as_str()), (409, Some("state")), "{said}");
    let (status, _) = owner("opr-ffffffffffff", json!({"to": s("builder"), "because": "x"})).unwrap_err();
    assert_eq!(status, 404);
    let (status, _) = owner(&s("coord_req"), json!({"to": s("builder")})).unwrap_err();
    assert_eq!(status, 400);
    let (status, _) = owner(&s("coord_req"), json!({"to": s("coach"), "because": "x", "extra": 1})).unwrap_err();
    assert_eq!(status, 400);

    // Exactly three transfers were recorded, each caused by the Work, newest naming the builder.
    let acts: Vec<(String, String)> = writer
        .run({
            let work = s("coord_req");
            move |tx| {
                let mut got = Vec::new();
                tx.query(
                    "SELECT actor, json_extract(detail, '$.coordinator') FROM operational \
                     WHERE act = 'coordination-assigned' AND caused_by = ?1 ORDER BY seq",
                    &[mentis_record::Param::Text(&work)],
                    &mut |row| {
                        got.push((
                            row.value(0)?.text().unwrap_or("").to_owned(),
                            row.value(1)?.text().unwrap_or("").to_owned(),
                        ));
                        Ok(mentis_record::Flow::Continue)
                    },
                )?;
                Ok(got)
            }
        })
        .unwrap();
    assert_eq!(
        acts,
        [
            (s("coach"), s("builder")),
            (s("builder"), s("coach")),
            (s("owner"), s("builder")),
        ]
    );
    drop(writer);
    task.join();
}

fn rand_suffix() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static N: AtomicU64 = AtomicU64::new(0);
    format!("{:012x}", N.fetch_add(1, Ordering::Relaxed))
}

/// `coordinate_work` (`dependency.rs`): what depends on a request is read by anyone it is admitted
/// to; a hold or restart of work is the coordinator's (or, for a hold, the carrier's own); a
/// suspension the carrier declared is routed to the coordinator once; a continuation contract is
/// bounded and never continues work that waits on something.
#[test]
fn coordinate_work_holds_restarts_and_routes_only_as_the_record_allows() {
    let (base, ids) = seeded("coordwork");
    let s = |k: &str| ids[k].as_str().unwrap().to_owned();
    let c1 = s("c1");
    let w = window(&base);
    let (writer, task) = Writer::open(&base, WriterConfig::default()).unwrap();
    let mut n = 0;
    let mut ask = |g: &Value, op: &str, args: Value| {
        n += 1;
        rust_answer(
            &writer,
            &w,
            &json!({"grant": g, "op": op, "args": args, "at": T0 + n as f64,
                    "ids": (0..12).map(|i| format!("cw-{n}-{i}")).collect::<Vec<_>>()}),
        )
    };
    let boundary = |got: &Value| got["body"]["refusal"]["boundary"].as_str().map(str::to_owned);
    let coach = grant(&s("coach"), "E-coord", Some(&s("coord_req")), &c1);
    let builder = grant(&s("builder"), "E-builder", Some(&s("coord_req")), &c1);
    let (work, dep, other) = (s("coord_req"), s("plain"), s("coord_other"));

    // Reading what depends on a request needs no standing over it.
    let got = ask(&builder, "coordinate_work", json!({"action": "affected", "expectation": dep, "op_key": "a1"}));
    assert_eq!(got["status"], 200, "{got}");
    // Nobody coordinates the Work yet, and the builder does not carry it: no hold.
    let got = ask(&builder, "coordinate_work", json!({"action": "hold", "on": dep, "because": "b", "op_key": "h1"}));
    assert_eq!(boundary(&got).as_deref(), Some("coordination"), "{got}");
    // The carrier names the builder coordinator; the coordinator holds the Work on a dependency,
    // its context invalidated.
    let got = ask(&coach, "transfer_coordination", json!({"to": s("builder"), "because": "integrates", "op_key": "t1"}));
    assert_eq!(got["status"], 200, "{got}");
    let got = ask(&builder, "coordinate_work", json!({"action": "hold", "on": work, "because": "b", "op_key": "h2"}));
    assert_eq!(boundary(&got).as_deref(), Some("dependency"), "a request cannot wait on itself: {got}");
    let got = ask(&builder, "coordinate_work", json!({"action": "hold", "on": dep, "context": "invalidated",
        "because": "the schema it builds on changed", "op_key": "h3"}));
    assert_eq!(got["status"], 200, "{got}");
    assert_eq!(got["body"]["context"], "invalidated");
    // The runs it asked to stop, which the door cancels once the act is durable.
    assert!(got["body"]["cancel"].is_array(), "{got}");
    let got = ask(&builder, "coordinate_work", json!({"action": "affected", "expectation": dep, "op_key": "a2"}));
    let awaiting = got["body"]["awaiting"].as_array().unwrap();
    assert!(awaiting.iter().any(|a| a["expectation"] == json!(work)), "{got}");
    // "affected on X" reads X, named in `on` as in `expectation` (e2e S4 on TEST: it read the
    // carried request instead); naming two different requests is refused.
    let got = ask(&builder, "coordinate_work", json!({"action": "affected", "on": dep, "op_key": "a3"}));
    assert_eq!(got["body"]["expectation"]["expectation"], json!(dep), "{got}");
    assert!(got["body"]["awaiting"].as_array().unwrap().iter().any(|a| a["expectation"] == json!(work)), "{got}");
    let got = ask(&builder, "coordinate_work", json!({"action": "affected", "on": dep, "expectation": other, "op_key": "a4"}));
    assert_eq!(boundary(&got).as_deref(), Some("arguments"), "{got}");
    assert!(got["body"].to_string().contains("affected reads one request"), "{got}");
    // It still waits, so it is not restarted now: it is released when the dependency changes.
    let got = ask(&builder, "coordinate_work", json!({"action": "restart", "on": dep, "because": "b", "op_key": "r1"}));
    assert_eq!(boundary(&got).as_deref(), Some("state"), "{got}");
    // A contract past its ceilings is refused; within them it is recorded.
    let got = ask(&builder, "coordinate_work", json!({"action": "bound", "runs_most": 21, "because": "b", "op_key": "b1"}));
    assert_eq!(boundary(&got).as_deref(), Some("bound"), "{got}");
    let got = ask(&builder, "coordinate_work", json!({"action": "bound", "pause_s": 5, "because": "b", "op_key": "b2"}));
    assert_eq!(boundary(&got).as_deref(), Some("bound"), "{got}");
    let got = ask(&builder, "coordinate_work", json!({"action": "bound", "runs_most": 2, "deadline_s": 3600,
        "because": "keep it moving", "op_key": "b3"}));
    assert_eq!(got["status"], 200, "{got}");

    let mut m = 0;
    let mut after = |work: &str| {
        m += 1;
        let tag = m;
        mentis_server::dependency::after_end(
            &writer,
            &base,
            work,
            T0 + 1000.0 + m as f64,
            Box::new(move |p: &str| format!("{p}-ae{tag}-{}", rand_suffix())),
        )
        .unwrap()
    };
    // A run of it ends: it waits on the dependency, so the contract does not continue it, and the
    // coordinator declared the wait itself, so nothing is routed.
    let ended = after(&work);
    assert_eq!(ended, mentis_server::dependency::AfterEnd::default(), "{ended:?}");
    // The carrier finds a second dependency during its run and holds its own work on it: that is
    // routed to the coordinator (an agent), once.
    let got = ask(&coach, "coordinate_work", json!({"action": "hold", "on": other, "because": "found it", "op_key": "h4"}));
    assert_eq!(got["status"], 200, "{got}");
    let ended = after(&work);
    assert_eq!(ended.dispatch.len(), 1, "routed once to the coordinator: {ended:?}");
    assert!(ended.continue_after.is_none());
    let again = after(&work);
    assert!(again.dispatch.is_empty(), "never twice for one wait: {again:?}");

    // The owner ends the contract; a second end finds none in force.
    let owner = |body: Value| {
        mentis_server::dependency::owner_coordinate(
            &writer,
            &base,
            work.clone(),
            &body,
            T0 + 2000.0,
            Box::new(|p: &str| format!("{p}-own-{}", rand_suffix())),
        )
        .unwrap()
    };
    assert!(owner(json!({"action": "unbound", "because": "enough"})).is_ok());
    let (status, said) = owner(json!({"action": "unbound", "because": "again"})).err().unwrap();
    assert_eq!((status, said["kind"].as_str()), (409, Some("state")), "{said}");
    let (status, _) = owner(json!({"action": "hold", "on": dep, "because": "x", "extra": 1})).err().unwrap();
    assert_eq!(status, 400);

    let count = |act: &'static str| -> i64 {
        let work = work.clone();
        writer
            .run(move |tx| {
                let mut got = 0;
                tx.query(
                    "SELECT count(*) FROM operational WHERE act = ?1 AND caused_by = ?2",
                    &[mentis_record::Param::Text(act), mentis_record::Param::Text(&work)],
                    &mut |row| {
                        got = row.value(0)?.integer().unwrap_or(0);
                        Ok(mentis_record::Flow::Stop)
                    },
                )?;
                Ok(got)
            })
            .unwrap()
    };
    assert_eq!(count("dependency-routed"), 1);
    assert_eq!(count("work-continued"), 0);
    assert_eq!(count("assignment-bounded"), 1);
    assert_eq!(count("assignment-unbounded"), 1);
    drop(writer);
    task.join();
}

/// `ladder_writes.outcome_refs` on any Kind (non-contextual and contextual): happy paths
/// (`in_context` naming a held Conversation or Turn, `outcome_of` naming a held entry, both
/// together with and without `basis`, falsy values ignored, `propose_material` with omitted
/// `because` defaulting to `"proposed for owner adoption"`), refusals (missing ref, non-string
/// truthy ref, non-Turn/Conversation `in_context`, inert targets: deleted Turn/note, earlier
/// version, deletion record, deletion link, anchor into deleted Turn, blank `because` rollback,
/// check ordering vs `basis` and declared fields), and missing `in-context` / `outcome-of`
/// vocabulary on Brains predating the ladder.
#[test]
fn outcome_refs_on_any_kind_match_python() {
    let run_pair = |label: &str, missing_rel: Option<&str>, build: &dyn Fn(&Value) -> Vec<Value>| {
        let dir = scratch(label);
        let base = dir.join("base");
        let mut seed_args = vec!["seed-context", base.to_str().unwrap()];
        if let Some(rel) = missing_rel {
            seed_args.push(rel);
        }
        let ids: Value = serde_json::from_str(&side(&seed_args)).unwrap();
        let script = build(&ids);
        let py_copy = dir.join("python");
        let rs_copy = dir.join("rust");
        copy(&base, &py_copy);
        copy(&base, &rs_copy);
        let file = dir.join("steps.json");
        std::fs::write(&file, Value::from(script.clone()).to_string()).unwrap();
        let python_says: Vec<Value> = serde_json::from_str(&side(&[
            "run",
            py_copy.to_str().unwrap(),
            file.to_str().unwrap(),
        ]))
        .unwrap();

        let rs_w = window(&rs_copy);
        let (writer, task) = Writer::open(&rs_copy, WriterConfig::default()).unwrap();
        let rust_says: Vec<Value> = script.iter().map(|st| rust_answer(&writer, &rs_w, st)).collect();
        drop(writer);
        task.join();

        for (i, (py, rs)) in python_says.iter().zip(rust_says.iter()).enumerate() {
            assert!(
                rs.get("forwarded").is_none(),
                "{label} step {i} forwarded: {rs}"
            );
            assert_eq!(rs, py, "{label} step {i} differs");
        }
        assert_eq!(rows(&rs_copy), rows(&py_copy), "{label} database rows differ");
    };

    run_pair("outcome-refs-full", None, &|ids| {
        let s = |k: &str| ids[k].as_str().unwrap().to_owned();
        let session = session_grant(ids, "S-ctx", Some("devbox"));
        let mut run = grant(&s("coach"), "E-ctx", Some(&s("exp")), &s("c1"));
        run["scope"] = json!("organising");
        run["operations"] = json!(["propose_material", "record_material"]);
        let c1 = s("c1");
        let turn = s("turn");
        let lesson = s("lesson");

        let mut steps = Vec::new();
        let mut push = |g: &Value, op: &str, args: Value| {
            let i = steps.len();
            steps.push(json!({
                "grant": g,
                "op": op,
                "args": args,
                "at": T0 + (i as f64),
                "ids": (0..24).map(|n| format!("ctx-{i:02}-{n}")).collect::<Vec<_>>(),
            }));
        };

        // Happy paths on non-contextual Kinds (including the exact `agent-bridge` flow:
        // session `propose_material` of a `rule` with `in_context` and no `because`).
        push(&session, "propose_material", json!({
            "kind": "rule", "body": {"text": "Count waders at low water."},
            "in_context": c1, "op_key": "oc1"
        }));
        push(&session, "propose_material", json!({
            "kind": "rule", "body": {"text": "Count waders at the turn."},
            "in_context": turn, "because": "observed on the turn", "op_key": "oc2"
        }));
        push(&run, "record_material", json!({
            "kind": "note", "body": {"text": "note in conversation"},
            "in_context": c1, "op_key": "oc3"
        }));
        push(&run, "record_material", json!({
            "kind": "note", "body": {"text": "note on turn"},
            "in_context": turn, "op_key": "oc4"
        }));
        push(&run, "record_material", json!({
            "kind": "note", "body": {"text": "note as outcome_of"},
            "outcome_of": lesson, "op_key": "oc5"
        }));
        push(&run, "record_material", json!({
            "kind": "note", "body": {"text": "note with both links"},
            "outcome_of": lesson, "in_context": c1, "op_key": "oc6"
        }));
        push(&run, "record_material", json!({
            "kind": "lesson", "body": {"text": "lesson with basis and context"},
            "basis": [turn], "outcome_of": lesson, "in_context": c1, "op_key": "oc7"
        }));
        push(&run, "record_material", json!({
            "kind": "note", "body": {"text": "falsy links ignored"},
            "outcome_of": "", "in_context": false, "op_key": "oc8"
        }));
        push(&run, "record_material", json!({
            "kind": "note", "body": {"text": "live anchor as outcome_of"},
            "outcome_of": s("live_anchor"), "op_key": "oc9"
        }));

        // Refusals: missing refs, non-string truthy refs, wrong kind for `in_context`,
        // inert targets, check ordering, and blank `because` rollback on `propose_material`.
        push(&session, "propose_material", json!({
            "kind": "rule", "body": {"text": "Count waders at high water."},
            "in_context": "ent-000000000000", "op_key": "or1"
        }));
        push(&run, "record_material", json!({
            "kind": "note", "body": {"text": "in_context not turn or conv"},
            "in_context": lesson, "op_key": "or2"
        }));
        push(&run, "record_material", json!({
            "kind": "note", "body": {"text": "missing outcome_of"},
            "outcome_of": "ent-000000000000", "op_key": "or3"
        }));
        push(&run, "record_material", json!({
            "kind": "note", "body": {"text": "int outcome_of"},
            "outcome_of": 42, "op_key": "or4"
        }));
        push(&run, "record_material", json!({
            "kind": "note", "body": {"text": "bool in_context"},
            "in_context": true, "op_key": "or5"
        }));
        push(&run, "record_material", json!({
            "kind": "note", "body": {"text": "outcome_of checked before in_context"},
            "outcome_of": "ent-111111111111", "in_context": "ent-222222222222", "op_key": "or6"
        }));
        push(&run, "record_material", json!({
            "kind": "lesson", "body": {"text": "requires_basis before outcome_refs"},
            "in_context": "ent-000000000000", "op_key": "or7"
        }));
        push(&run, "record_material", json!({
            "kind": "note", "body": {"text": "basis ref before outcome_refs"},
            "basis": ["ent-333333333333"], "in_context": "ent-000000000000", "op_key": "or8"
        }));
        push(&run, "record_material", json!({
            "kind": "note", "body": {"text": "outcome_refs before extra body fields", "bogus": 1},
            "in_context": lesson, "op_key": "or9"
        }));
        push(&run, "record_material", json!({
            "kind": "note", "body": {"text": "deleted turn as in_context"},
            "in_context": s("deleted_turn"), "op_key": "or10"
        }));
        push(&run, "record_material", json!({
            "kind": "note", "body": {"text": "deleted note as outcome_of"},
            "outcome_of": s("deleted_note"), "op_key": "or11"
        }));
        push(&run, "record_material", json!({
            "kind": "note", "body": {"text": "earlier version of deleted note"},
            "outcome_of": s("earlier_version"), "op_key": "or12"
        }));
        push(&run, "record_material", json!({
            "kind": "note", "body": {"text": "deletion record as outcome_of"},
            "outcome_of": s("deletion_record"), "op_key": "or13"
        }));
        push(&run, "record_material", json!({
            "kind": "note", "body": {"text": "deletion link as outcome_of"},
            "outcome_of": s("deletion_link"), "op_key": "or14"
        }));
        push(&run, "record_material", json!({
            "kind": "note", "body": {"text": "anchor into deleted turn"},
            "outcome_of": s("dead_anchor"), "op_key": "or15"
        }));
        push(&session, "propose_material", json!({
            "kind": "rule", "body": {"text": "whitespace because rolls back"},
            "in_context": c1, "because": "   ", "op_key": "or16"
        }));
        push(&run, "record_material", json!({
            "kind": "outcome", "body": {"text": "contextual non-string outcome_of",
                                        "result": "worked", "attempted": true},
            "outcome_of": 7, "in_context": c1, "op_key": "or17"
        }));
        push(&run, "record_material", json!({
            "kind": "outcome", "body": {"text": "contextual deleted in_context",
                                        "result": "worked", "attempted": true},
            "outcome_of": lesson, "in_context": s("deleted_turn"), "op_key": "or18"
        }));
        steps
    });

    // Missing `in-context` relation vocabulary: refused in `outcome_refs` BEFORE held/kind/body-field checks.
    run_pair("outcome-refs-no-in-context", Some("in-context"), &|ids| {
        let s = |k: &str| ids[k].as_str().unwrap().to_owned();
        let session = session_grant(ids, "S-ctx", Some("devbox"));
        let c1 = s("c1");
        let lesson = s("lesson");
        vec![
            json!({"grant": session.clone(), "op": "propose_material",
                   "args": {"kind": "rule", "body": {"text": "needs in-context"}, "in_context": c1, "op_key": "vi1"},
                   "at": T0 + 1.0, "ids": (0..24).map(|n| format!("vi1-{n}")).collect::<Vec<_>>()}),
            json!({"grant": session.clone(), "op": "record_material",
                   "args": {"kind": "note", "body": {"text": "vocab before held and extra", "bogus": 1},
                            "in_context": "ent-000000000000", "op_key": "vi2"},
                   "at": T0 + 2.0, "ids": (0..24).map(|n| format!("vi2-{n}")).collect::<Vec<_>>()}),
            // `outcome_of` alone still succeeds when only `in-context` is absent.
            json!({"grant": session, "op": "record_material",
                   "args": {"kind": "note", "body": {"text": "outcome_of still works"},
                            "outcome_of": lesson, "op_key": "vi3"},
                   "at": T0 + 3.0, "ids": (0..24).map(|n| format!("vi3-{n}")).collect::<Vec<_>>()}),
        ]
    });

    // Missing `outcome-of` relation vocabulary: refused in `write_grounds` AFTER declared-fields check.
    run_pair("outcome-refs-no-outcome-of", Some("outcome-of"), &|ids| {
        let s = |k: &str| ids[k].as_str().unwrap().to_owned();
        let session = session_grant(ids, "S-ctx", Some("devbox"));
        let c1 = s("c1");
        let lesson = s("lesson");
        vec![
            json!({"grant": session.clone(), "op": "record_material",
                   "args": {"kind": "note", "body": {"text": "missing outcome-of vocab"},
                            "outcome_of": lesson, "op_key": "vo1"},
                   "at": T0 + 1.0, "ids": (0..24).map(|n| format!("vo1-{n}")).collect::<Vec<_>>()}),
            json!({"grant": session.clone(), "op": "record_material",
                   "args": {"kind": "note", "body": {"text": "extra field before outcome-of vocab", "bogus": 1},
                            "outcome_of": lesson, "op_key": "vo2"},
                   "at": T0 + 2.0, "ids": (0..24).map(|n| format!("vo2-{n}")).collect::<Vec<_>>()}),
            // `in_context` alone still succeeds when only `outcome-of` is absent.
            json!({"grant": session, "op": "propose_material",
                   "args": {"kind": "rule", "body": {"text": "in_context still works"},
                            "in_context": c1, "op_key": "vo3"},
                   "at": T0 + 3.0, "ids": (0..24).map(|n| format!("vo3-{n}")).collect::<Vec<_>>()}),
        ]
    });
}

/// A step's answer through the door's job for its op: an artifact op's, a workspace read's, or a
/// Turn op's.
fn rust_door_answer(w: &Writer, window: &Arc<Window>, root: &Path, s: &Value) -> Value {
    let op = s["op"].as_str().unwrap();
    if !mentis_server::artifacts::MOVED.contains(&op) {
        return rust_answer(w, window, s);
    }
    let s = s.clone();
    let root = root.to_path_buf();
    let ran = w.run(move |tx| {
        let mut ids: Vec<String> = s["ids"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| i.as_str().unwrap().to_owned())
            .collect();
        let mut next = |_: &str| ids.remove(0);
        let mut world = mentis_server::artifacts::World {
            now: s["at"].as_f64().unwrap(),
            root: &root,
            new_id: &mut next,
        };
        let args = pyjson::loads(&s["args"].to_string()).unwrap();
        let g = grant_of(&s["grant"]);
        mentis_server::artifacts::answer(tx, s["op"].as_str().unwrap(), &g, &args, &mut world)
    });
    let ran = ran.or_else(|e| turns::unwritten(&e).ok_or(e));
    match ran {
        Ok(Answer { status, body }) => json!({"status": status,
            "body": serde_json::from_str::<Value>(&body.dumps()).unwrap()}),
        Err(e) => json!({"forwarded": turns::forwarded(&e).expect("a forward, not a failure")}),
    }
}

/// HAND-STARTED SESSIONS CARRY WORK (D3), natively and as Python does it -- the same answers and
/// the same rows: a session with no request posts, replies, returns a file and posts its ref, and
/// records a request carrying it; it reads a file held in a Conversation it takes part in and is
/// refused one held where it does not; under the request it recorded it answers it, asks the
/// owner, waits, and returns and reads under it; under a request another session recorded it is
/// refused for ownership.
#[test]
fn a_session_posts_returns_reads_and_carries_work_as_python_does() {
    let (base, ids) = seeded("session-carried");
    let (a, b) = (base.with_file_name("carried-python"), base.with_file_name("carried-rust"));
    copy(&base, &a);
    copy(&base, &b);
    let s = |k: &str| ids[k].as_str().unwrap().to_owned();
    let me = session_grant(&ids, "S-carried-aaaa", Some("devbox"));
    let mut other = session_grant(&ids, "S-carried-bbbb", None);
    other["participant"] = ids["other_session"].clone();
    let (c1, c3) = (s("c1"), s("c3"));
    let file0 = ids["files"][0].as_str().unwrap().to_owned();
    let w = window(&b);
    let (writer, task) = Writer::open(&b, WriterConfig::default()).unwrap();
    let mut n = 0usize;
    let mut phase = |steps: Vec<(Value, &str, Value)>| -> Vec<Value> {
        let steps: Vec<Value> = steps
            .into_iter()
            .map(|(grant, op, args)| {
                n += 1;
                json!({"grant": grant, "op": op, "args": args, "at": T0 + n as f64,
                       "ids": (0..40).map(|i| format!("ent-sc{n:02}{i:06x}")).collect::<Vec<_>>()})
            })
            .collect();
        let file = base.with_file_name(format!("carried-steps-{n}.json"));
        std::fs::write(&file, Value::from(steps.clone()).to_string()).unwrap();
        let python_says: Vec<Value> = serde_json::from_str(&side(&[
            "run",
            a.to_str().unwrap(),
            file.to_str().unwrap(),
        ]))
        .unwrap();
        let mut got = Vec::new();
        for (i, step) in steps.iter().enumerate() {
            let rust = rust_door_answer(&writer, &w, &b, step);
            assert!(rust.get("forwarded").is_none(), "{} {}: {rust}; Python: {}", step["op"], step["args"], python_says[i]);
            assert_eq!(rust, python_says[i], "{} {}", step["op"], step["args"]);
            got.push(rust);
        }
        got
    };
    let body = |v: &Value, k: &str| v["body"][k].as_str().unwrap_or_default().to_owned();

    // WITHOUT A REQUEST: return a file (held as its own), post it, reply, and be refused a claim,
    // a reply outside the Conversation and a Conversation that isn't one.
    let first = phase(vec![
        (me.clone(), "return_artifact", json!({"bytes_b64": "aGVsbG8gc2Vzc2lvbg==",
            "claimed_name": "notes.txt", "media_type": "text/plain", "op_key": "sr1"})),
        (other.clone(), "return_artifact", json!({"bytes_b64": "b3RoZXIgZmlsZQ==",
            "claimed_name": "other.txt", "media_type": "text/plain", "op_key": "sr2"})),
        (me.clone(), "respond", json!({"conversation": c1, "text": "a plain post",
            "op_key": "sp1"})),
        (me.clone(), "respond", json!({"conversation": "ent-nothere00", "text": "x",
            "op_key": "sp2"})),
        (me.clone(), "respond", json!({"conversation": c1, "text": "x", "fulfils": true,
            "op_key": "sp3"})),
        (me.clone(), "respond", json!({"conversation": c1, "text": "  ", "op_key": "sp4"})),
    ]);
    let (mine, theirs) = (body(&first[0], "ref"), body(&first[1], "ref"));
    let posted = body(&first[2], "turn");
    let second = phase(vec![
        // Posted by its returner: then held in that Conversation.
        (me.clone(), "respond", json!({"conversation": c1, "reply_to": posted,
            "parts": [{"type": "text", "text": "the notes"},
                      {"type": "file", "ref": mine, "alt": "notes.txt"}],
            "op_key": "sp5"})),
        (other.clone(), "respond", json!({"conversation": c3,
            "parts": [{"type": "file", "ref": theirs, "alt": "other.txt"}], "op_key": "sp6"})),
        (me.clone(), "respond", json!({"conversation": c3, "reply_to": posted, "text": "x",
            "op_key": "sp7"})),
        (me.clone(), "respond", json!({"conversation": c1,
            "parts": [{"type": "file", "ref": theirs}], "op_key": "sp8"})),
        // Reach: its own return; one held in c1, where it posts; one held only in c3, where it
        // takes no part.
        (me.clone(), "read_artifact", json!({"ref": mine})),
        (me.clone(), "read_artifact", json!({"ref": file0})),
        (me.clone(), "read_artifact", json!({"ref": theirs})),
        // A request carrying the file, as the `adm-` it is held as.
        (me.clone(), "record_request", json!({"conversation": c1, "text": "use these notes",
            "parts": [{"type": "file", "ref": mine, "alt": "notes.txt"}],
            "authorized_by": {"source": "owner-in-chat"}, "op_key": "sq1"})),
    ]);
    let request = body(&second[7], "expectation");
    let third = phase(vec![
        (me.clone(), "record_request", json!({"conversation": c1, "text": "and wait on that",
            "op_key": "sq2"})),
        (me.clone(), "record_request", json!({"conversation": c1, "text": "and finish this",
            "op_key": "sq3"})),
    ]);
    let (waiting, finishing) = (body(&third[0], "expectation"), body(&third[1], "expectation"));
    // The owner's request to @Coach, which no session recorded, took up or was granted.
    let plain = s("with_files");
    let plan_post = ids["fills"]["plan"].as_str().unwrap().to_owned();
    // UNDER THE REQUEST IT CARRIES, and refused under one it does not (the owner's own).
    phase(vec![
        (me.clone(), "return_artifact", json!({"bytes_b64": "dW5kZXIgaXQ=",
            "claimed_name": "under.txt", "under": request, "op_key": "su1"})),
        (me.clone(), "read_artifact", json!({"ref": mine, "under": request})),
        (me.clone(), "request_decision", {
            let mut q = one_choice("su2");
            q["under"] = json!(request);
            q
        }),
        (me.clone(), "respond", json!({"under": request, "text": "asked; waiting on the owner",
            "op_key": "su3"})),
        (me.clone(), "await_work", json!({"under": waiting, "expectation": request,
            "op_key": "su4"})),
        (me.clone(), "record_verdict", json!({"under": waiting, "verdict": "pass",
            "summary": "reviewed", "op_key": "su5"})),
        (me.clone(), "respond", json!({"under": finishing, "text": "done; the notes are read",
            "fulfils": true, "op_key": "su6"})),
        // Asks for the owner's input on a form in the request's Conversation, and answers one.
        (me.clone(), "request_input", json!({"under": waiting, "post": plan_post,
            "block": "plan", "op_key": "su6i"})),
        (me.clone(), "answer", json!({"under": waiting, "post": plan_post, "block": "plan",
            "field": "count", "value": "3", "op_key": "su6a"})),
        (me.clone(), "respond", json!({"under": plain, "text": "x", "op_key": "su7"})),
        (me.clone(), "read_artifact", json!({"ref": mine, "under": plain})),
        (me.clone(), "return_artifact", json!({"bytes_b64": "eA==", "under": plain,
            "op_key": "su8"})),
        (me.clone(), "request_decision", {
            let mut q = one_choice("su9");
            q["under"] = json!(plain);
            q
        }),
        (me.clone(), "await_work", json!({"under": plain, "expectation": request,
            "op_key": "su10"})),
        (me.clone(), "record_verdict", json!({"under": plain, "verdict": "pass",
            "summary": "s", "op_key": "su11"})),
        // ANOTHER SESSION'S REQUEST (release review A-1): a different session's Participant, not
        // an earlier identity of the same agent, carries none of it.
        (other.clone(), "respond", json!({"under": waiting, "text": "x", "op_key": "so1"})),
        (other.clone(), "request_decision", {
            let mut q = one_choice("so2");
            q["under"] = json!(waiting);
            q
        }),
        (other.clone(), "return_artifact", json!({"bytes_b64": "eA==", "under": waiting,
            "op_key": "so3"})),
        (other.clone(), "read_artifact", json!({"ref": mine, "under": waiting})),
    ]);
    drop(phase);
    drop(writer);
    task.join();
    same_rows(&a, &b);
}
