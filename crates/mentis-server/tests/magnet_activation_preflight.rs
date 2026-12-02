//! The native activation preflight's definition answer (`front::activate::prepared`) against
//! Python's own (`mentis.magnet.activation._snapshot`), over TEST's twelve real Magnet definitions
//! (`crates/mentis-ops/tests/fixtures/test-brain-magnets`, kept byte for byte), each of them edited
//! the ways an owner or a later build could, and the M1 activation conformance definitions.
//! Every case is answered natively and the same: `ready` with the same checked value and digest,
//! or the same status and the same bytes. MAGNET-FOLLOWUPS F4.

#[path = "../../mentis-rules/tests/support/mod.rs"]
mod support;

use std::io::Write as _;
use std::process::Stdio;

use mentis_server::front::activate::{prepared, sha256_hex};
use serde_json::{Value as Json, json};

/// Python's `_snapshot`, each definition written where its read finds it, in a root of its own.
const ORACLE: &str = r#"
import hashlib, json, sys, tempfile, types
from pathlib import Path
from mentis.magnet import activation as A

out = []
for mid, hexed in json.load(sys.stdin):
    raw = bytes.fromhex(hexed)
    with tempfile.TemporaryDirectory() as root:
        folder = Path(root) / "presentation" / "magnets"
        folder.mkdir(parents=True)
        (folder / f"{mid}.json").write_bytes(raw)
        st = types.SimpleNamespace(corpus=types.SimpleNamespace(root=root))
        try:
            got, text, value = A._snapshot(st, mid, "ent-author", "an-op")
            out.append({"ready": json.dumps(value), "sha256": hashlib.sha256(got).hexdigest()})
        except A._Stop as stop:
            out.append({"status": stop.status, "body": json.dumps(stop.body)})
print(json.dumps(out))
"#;

fn oracle(cases: &[(String, String, Vec<u8>)]) -> Vec<Json> {
    let hex = |raw: &[u8]| raw.iter().map(|b| format!("{b:02x}")).collect::<String>();
    let asked: Vec<Json> = cases
        .iter()
        .map(|(_, mid, raw)| json!([mid, hex(raw)]))
        .collect();
    let mut child = support::python()
        .arg("-c")
        .arg(ORACLE)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(Json::Array(asked).to_string().as_bytes())
        .unwrap();
    let done = child.wait_with_output().unwrap();
    assert!(
        done.status.success(),
        "{}",
        String::from_utf8_lossy(&done.stderr)
    );
    serde_json::from_slice(&done.stdout).unwrap()
}

fn real() -> Vec<(String, Vec<u8>)> {
    let dir = support::repo_root().join("crates/mentis-ops/tests/fixtures/test-brain-magnets");
    let mut out: Vec<(String, Vec<u8>)> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "json"))
        .map(|p| {
            (
                p.file_stem().unwrap().to_str().unwrap().to_owned(),
                std::fs::read(&p).unwrap(),
            )
        })
        .collect();
    out.sort();
    assert_eq!(out.len(), 12);
    out
}

/// Each real definition edited at `pointer` to `value` (`null` removes it).
fn edits() -> Vec<(&'static str, &'static str, Json)> {
    vec![
        ("activation removed", "/activation", Json::Null),
        ("activation scheduled", "/activation", json!({"mode": "scheduled"})),
        ("collection continuous", "/collection", json!({"mode": "continuous"})),
        ("collection paused", "/collection", json!({"mode": "paused"})),
        ("synthesis scheduled", "/synthesis", json!({"mode": "scheduled"})),
        (
            "notifications on",
            "/notifications",
            json!({"newItems": true, "changes": false, "failures": false}),
        ),
        ("processing removed", "/processing", Json::Null),
        ("processing empty", "/processing", json!({"operations": []})),
        (
            "two operations",
            "/processing",
            json!({"operations": [{"op": "extract"}, {"op": "extract"}]}),
        ),
        (
            "options m1-page",
            "/processing",
            json!({"operations": [{"op": "extract", "options": {"mode": "m1-page"}}]}),
        ),
        (
            "options other",
            "/processing",
            json!({"operations": [{"op": "extract", "options": {"mode": "m2"}}]}),
        ),
        (
            "operation named",
            "/processing",
            json!({"operations": [{"op": "extract", "name": "Gather"}]}),
        ),
        ("ai none", "/ai", json!({"mode": "none"})),
        ("ai runtime", "/ai", json!({"mode": "runtime"})),
        ("outputs records", "/outputs", json!(["records"])),
        ("outputs findings", "/outputs", json!(["findings"])),
        ("outputs empty", "/outputs", json!([])),
        (
            "destination own",
            "/destinations",
            json!([{"kind": "magnet-conversation"}]),
        ),
        ("destination none", "/destinations", json!([])),
        ("sources none", "/sources", json!([])),
        (
            "web only",
            "/sources",
            json!([{"kind": "web", "url": "https://example.com/"}]),
        ),
        (
            "file whole",
            "/sources",
            json!([{"kind": "file", "collection": "col-3027c08e5b09"}]),
        ),
        (
            "file prefix",
            "/sources",
            json!([{"kind": "file", "collection": "col-3027c08e5b09", "path": "www-nasa-gov/"}]),
        ),
        (
            "file traversal",
            "/sources",
            json!([{"kind": "file", "collection": "col-3027c08e5b09", "path": "../x"}]),
        ),
        (
            "file empty part",
            "/sources",
            json!([{"kind": "file", "collection": "col-3027c08e5b09", "path": "a//b"}]),
        ),
        (
            "file wildcard",
            "/sources",
            json!([{"kind": "file", "collection": "col-3027c08e5b09", "path": "*.md"}]),
        ),
        (
            "file drive",
            "/sources",
            json!([{"kind": "file", "collection": "col-3027c08e5b09", "path": "c:x"}]),
        ),
        (
            "file padded",
            "/sources",
            json!([{"kind": "file", "collection": "col-3027c08e5b09", "path": " a.md"}]),
        ),
        (
            "file beside conversation",
            "/sources",
            json!([{"kind": "conversation", "conversation": "ent-aae5fb2dd737"},
                   {"kind": "file", "collection": "col-5260ed8d10f2", "path": "README.md"}]),
        ),
        ("identity named", "/identity", json!({"name": "Named — ü"})),
        ("conversation none", "/conversation", Json::Null),
        ("schema 1", "/schema_version", json!(1)),
        ("schema later", "/schema_version", json!(2)),
        ("schema text", "/schema_version", json!("2")),
        ("schema huge", "/schema_version", json!(12345678901234567890u64)),
        ("schema negative", "/schema_version", json!(-3)),
        ("schema true", "/schema_version", json!(true)),
        ("presentation ring", "/presentation", json!({"renderer": "ring"})),
        (
            "selection criteria",
            "/selection",
            json!({"criteria": "something", "informationTypes": ["post"]}),
        ),
        ("another id", "/id", json!("mag-another")),
        ("unknown facet", "/colour", json!("blue")),
    ]
}

fn edited(raw: &[u8], pointer: &str, value: &Json) -> Vec<u8> {
    let mut definition: Json = serde_json::from_slice(raw).unwrap();
    let key = pointer.trim_start_matches('/');
    let object = definition.as_object_mut().unwrap();
    if value.is_null() && key != "conversation" {
        object.remove(key);
    } else {
        object.insert(key.to_owned(), value.clone());
    }
    serde_json::to_vec_pretty(&definition).unwrap()
}

fn conformance() -> Vec<(String, String, Vec<u8>)> {
    let path = support::repo_root()
        .join("tests/fixtures/magnet-conformance/activation/definitions.json");
    let fixture: Json = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    let magnet = fixture["magnet"].as_str().unwrap().to_owned();
    let mut out = Vec::new();
    for row in fixture["executable"].as_array().unwrap() {
        out.push((
            format!("conformance {}", row["id"].as_str().unwrap()),
            magnet.clone(),
            serde_json::to_vec_pretty(&row["definition"]).unwrap(),
        ));
    }
    for row in fixture["files"].as_array().unwrap() {
        // `absent` is the read's `b""`: here an empty file, which Python's read says the same of.
        use base64::Engine as _;
        let raw = match row["file_base64"].as_str() {
            Some(text) => base64::engine::general_purpose::STANDARD.decode(text).unwrap(),
            None if row["id"] == "absent" => Vec::new(),
            None => continue,
        };
        out.push((
            format!("conformance file {}", row["id"].as_str().unwrap()),
            magnet.clone(),
            raw,
        ));
    }
    out
}

/// What only Python can word: a lone surrogate `pyjson` doesn't hold.
const LEFT_TO_PYTHON: &[&str] = &["conformance file surrogate-in-value"];

#[test]
fn every_definition_is_prepared_natively_as_python_s_preflight_prepares_it() {
    let mut cases: Vec<(String, String, Vec<u8>)> = Vec::new();
    for (mid, raw) in real() {
        cases.push((format!("{mid} as it is"), mid.clone(), raw.clone()));
        for (label, pointer, value) in edits() {
            cases.push((format!("{mid} {label}"), mid.clone(), edited(&raw, pointer, &value)));
        }
    }
    cases.extend(conformance());
    let python = oracle(&cases);
    assert_eq!(python.len(), cases.len());
    let (mut ready, mut refused, mut left) = (0, 0, 0);
    for ((label, mid, raw), python) in cases.iter().zip(&python) {
        match prepared(mid, raw) {
            None => {
                assert!(LEFT_TO_PYTHON.contains(&label.as_str()), "{label}: Python says {python}");
                left += 1;
            }
            Some(Ok((value, ..))) => {
                assert_eq!(
                    Some(value.dumps().as_str()),
                    python["ready"].as_str(),
                    "{label}: Python says {python}"
                );
                assert_eq!(
                    python["sha256"].as_str(),
                    Some(sha256_hex(raw).as_str()),
                    "{label}"
                );
                ready += 1;
            }
            Some(Err((status, body))) => {
                assert_eq!(
                    (u64::from(status), body.dumps()),
                    (
                        python["status"].as_u64().unwrap_or(0),
                        python["body"].as_str().unwrap_or("").to_owned()
                    ),
                    "{label}: Python says {python}"
                );
                refused += 1;
            }
        }
    }
    println!(
        "{} cases: {ready} ready, {refused} refused alike, {left} left to Python",
        cases.len()
    );
    assert_eq!(left, LEFT_TO_PYTHON.len());
    assert!(ready >= 6 * 10 && refused >= 6 * 20, "{ready} ready, {refused} refused");
}
