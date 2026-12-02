//! `mentis_ops::magnet::schema` against `mentis.magnet.read` itself: every facet, valid and
//! malformed, the conformance record's definitions, a Brain's catalogue as
//! `mentis.magnet.definitions` reads it (one Python's writer kept, and the plan Brain where
//! `MENTIS_PLAN_BRAIN` names one), and `datetime.fromisoformat` over generated dates. Where Rust
//! answers it answers exactly as Python does (the config byte for byte, or the same `Unreadable`
//! words); it is unsure only where a case is listed as one it may be unsure of.

#[path = "../../mentis-rules/tests/support/mod.rs"]
mod support;

use std::io::Write;
use std::process::Stdio;

use mentis_ops::magnet::schema::{self, Schema};
use serde_json::{Value as Json, json};

const ORACLE: &str = r#"
import datetime, json, pathlib, sys, tempfile
from mentis import magnet
from mentis.fluid._checks import Unreadable
asked = json.load(sys.stdin)
out = {"defs": [], "dates": []}
root = tempfile.mkdtemp()
folder = pathlib.Path(root) / "presentation" / "magnets"
folder.mkdir(parents=True)
for mid, raw in asked["defs"]:
    (folder / f"{mid}.json").write_bytes(bytes.fromhex(raw))
    try:
        out["defs"].append({"ok": json.dumps(magnet.read(root, mid))})
    except Unreadable as exc:
        out["defs"].append({"unreadable": str(exc)})
    except Exception as exc:
        out["defs"].append({"raised": type(exc).__name__})
for said in asked["dates"]:
    try:
        datetime.datetime.fromisoformat(said)
        out["dates"].append(True)
    except ValueError:
        out["dates"].append(False)
print(json.dumps(out))
"#;

const MID: &str = "mag-test1";

fn base() -> Json {
    json!({
        "id": MID,
        "sources": [
            {"kind": "conversation", "conversation": "ent-abc"},
            {"kind": "web", "url": "https://x.org/a", "domain": "x.org"},
            {"kind": "other", "type": "rss-feed", "ref": "r1"},
            {"kind": "file", "collection": "col1", "path": "a/b"},
            {"kind": "agent-results", "runtime": "codex"},
            {"kind": "connector", "connector": "c1", "location": "inbox"},
            {"kind": "database", "collection": "col2", "table": "t"},
            {"kind": "brain", "brain": "b1"}
        ],
        "selection": {
            "criteria": "",
            "phrases": ["a phrase"],
            "topics": ["ent-t1"],
            "informationTypes": ["post", "link"],
            "dates": {"after": "2026-01-01", "before": "2026-12-31T10:00:00Z"},
            "filters": {"x": 1, "y": true, "z": "s", "w": 1.5}
        },
        "collection": {"mode": "scheduled", "schedule": "PT1H"},
        "synthesis": {"mode": "manual"},
        "notifications": {"newItems": false, "changes": true, "failures": false},
        "presentation": {"renderer": "ring", "theme": "glass"},
        "activation": {"mode": "event", "event": "on new"},
        "processing": {"operations": [
            {"op": "extract", "name": "n", "options": {"mode": "m1-page", "k": 2}},
            {"op": "classify"}
        ]},
        "ai": {"mode": "runtime", "runtime": "codex", "model": "m"},
        "outputs": ["records", "findings"],
        "destinations": [{"kind": "magnet-conversation"}, {"kind": "brain", "ref": "x"}],
        "identity": {"name": "My Magnet"},
        "conversation": "ent-conv",
        "schema_version": 1
    })
}

fn long(n: usize) -> Json {
    Json::String("a".repeat(n))
}

/// `(label, pointer, value)`: `None` deletes what the pointer names.
fn mutations() -> Vec<(&'static str, &'static str, Option<Json>)> {
    let many = |n: usize, f: &dyn Fn(usize) -> Json| Json::Array((0..n).map(f).collect());
    let filters = |n: usize| Json::Object((0..n).map(|i| (format!("k{i}"), json!(i))).collect());
    vec![
        ("as is", "", None),
        ("no schema_version", "/schema_version", None),
        ("schema 2", "/schema_version", Some(json!(2))),
        ("schema true", "/schema_version", Some(json!(true))),
        ("schema text", "/schema_version", Some(json!("1"))),
        ("schema float", "/schema_version", Some(json!(1.0))),
        ("schema 0", "/schema_version", Some(json!(0))),
        ("id short", "/id", Some(json!("mag-"))),
        ("id bad", "/id", Some(json!("bad"))),
        ("id number", "/id", Some(json!(5))),
        ("id other", "/id", Some(json!("mag-other"))),
        ("no id", "/id", None),
        ("no sources", "/sources", None),
        ("no selection", "/selection", None),
        ("no notifications", "/notifications", None),
        ("no presentation", "/presentation", None),
        ("no collection", "/collection", None),
        ("extra top", "/zzz", Some(json!(1))),
        ("extra top early", "/aaa", Some(json!(1))),
        ("sources mapping", "/sources", Some(json!({}))),
        ("sources none", "/sources", Some(json!([]))),
        (
            "sources 21",
            "/sources",
            Some(many(
                21,
                &|i| json!({"kind": "brain", "brain": format!("b{i}")}),
            )),
        ),
        (
            "sources 20",
            "/sources",
            Some(many(
                20,
                &|i| json!({"kind": "brain", "brain": format!("b{i}")}),
            )),
        ),
        (
            "source twice",
            "/sources",
            Some(json!([{"kind": "brain", "brain": "b"}, {"kind": "brain", "brain": "b"}])),
        ),
        ("source text", "/sources/0", Some(json!("x"))),
        ("source kind", "/sources/0/kind", Some(json!("nope"))),
        ("source no kind", "/sources/0/kind", None),
        ("source extra", "/sources/0/extra", Some(json!(1))),
        (
            "source bad id",
            "/sources/0/conversation",
            Some(json!("bad id!")),
        ),
        (
            "source id number",
            "/sources/0/conversation",
            Some(json!(7)),
        ),
        ("source no id", "/sources/0/conversation", None),
        ("web ftp", "/sources/1/url", Some(json!("ftp://x"))),
        ("web empty url", "/sources/1/url", Some(json!(""))),
        ("web long domain", "/sources/1/domain", Some(long(254))),
        ("web only", "/sources", Some(json!([{"kind": "web"}]))),
        ("other bad type", "/sources/2/type", Some(json!("Bad"))),
        ("other no type", "/sources/2/type", None),
        ("other no ref", "/sources/2/ref", None),
        (
            "other neither",
            "/sources/2",
            Some(json!({"kind": "other"})),
        ),
        (
            "other neither extra",
            "/sources/2",
            Some(json!({"kind": "other", "x": 1})),
        ),
        ("file control", "/sources/3/path", Some(json!("a\u{1}"))),
        ("file long path", "/sources/3/path", Some(long(301))),
        ("connector no location", "/sources/5/location", None),
        ("selection list", "/selection", Some(json!([]))),
        ("selection empty", "/selection", Some(json!({}))),
        ("selection extra", "/selection/zz", Some(json!(1))),
        ("criteria long", "/selection/criteria", Some(long(2001))),
        ("criteria null", "/selection/criteria", Some(Json::Null)),
        ("criteria number", "/selection/criteria", Some(json!(3))),
        ("phrases text", "/selection/phrases", Some(json!("x"))),
        ("phrases blank", "/selection/phrases", Some(json!([""]))),
        (
            "phrases 21",
            "/selection/phrases",
            Some(many(21, &|i| json!(format!("p{i}")))),
        ),
        (
            "phrase long",
            "/selection/phrases",
            Some(json!(["a".repeat(501)])),
        ),
        ("topics bad", "/selection/topics", Some(json!(["bad id!"]))),
        (
            "topics 51",
            "/selection/topics",
            Some(many(51, &|i| json!(format!("t{i}")))),
        ),
        (
            "types twice",
            "/selection/informationTypes",
            Some(json!(["post", "post"])),
        ),
        (
            "types bad",
            "/selection/informationTypes",
            Some(json!(["nope"])),
        ),
        (
            "types 8",
            "/selection/informationTypes",
            Some(many(8, &|_| json!("post"))),
        ),
        (
            "types text",
            "/selection/informationTypes",
            Some(json!("post")),
        ),
        (
            "date words",
            "/selection/dates",
            Some(json!({"after": "yesterday"})),
        ),
        (
            "date no day",
            "/selection/dates",
            Some(json!({"after": "2026-02-30"})),
        ),
        (
            "date compact",
            "/selection/dates",
            Some(json!({"after": "20260101"})),
        ),
        (
            "date short",
            "/selection/dates",
            Some(json!({"after": "2026-1"})),
        ),
        ("date extra", "/selection/dates", Some(json!({"x": 1}))),
        (
            "date null",
            "/selection/dates",
            Some(json!({"after": null})),
        ),
        ("dates empty", "/selection/dates", Some(json!({}))),
        (
            "date long",
            "/selection/dates",
            Some(json!({"before": "2026-01-01T00:00:00.000000+00:00000000000"})),
        ),
        (
            "date offset",
            "/selection/dates",
            Some(json!({"before": "2026-01-01T10:00-05:00"})),
        ),
        (
            "date fraction",
            "/selection/dates",
            Some(json!({"before": "2026-01-01 10:00:00.5"})),
        ),
        (
            "filters bad key",
            "/selection/filters",
            Some(json!({"bad key": 1})),
        ),
        (
            "filters list",
            "/selection/filters",
            Some(json!({"x": [1]})),
        ),
        (
            "filters big",
            "/selection/filters",
            Some(json!({"x": 1e16})),
        ),
        (
            "filters big int",
            "/selection/filters",
            Some(json!({"x": 10_000_000_000_000_001_u64})),
        ),
        (
            "filters edge int",
            "/selection/filters",
            Some(json!({"x": -1_000_000_000_000_000_i64})),
        ),
        (
            "filters edge float",
            "/selection/filters",
            Some(json!({"x": 1e15})),
        ),
        ("filters 21", "/selection/filters", Some(filters(21))),
        ("filters 20", "/selection/filters", Some(filters(20))),
        (
            "filters null",
            "/selection/filters",
            Some(json!({"x": null})),
        ),
        (
            "filters long text",
            "/selection/filters",
            Some(json!({"x": "a".repeat(501)})),
        ),
        ("filters mapping", "/selection/filters", Some(json!([]))),
        (
            "collection unscheduled",
            "/collection",
            Some(json!({"mode": "scheduled"})),
        ),
        (
            "collection once scheduled",
            "/collection",
            Some(json!({"mode": "one-time", "schedule": "PT1H"})),
        ),
        (
            "collection once null",
            "/collection",
            Some(json!({"mode": "one-time", "schedule": null})),
        ),
        (
            "schedule words",
            "/collection/schedule",
            Some(json!("every hour")),
        ),
        (
            "schedule cron",
            "/collection/schedule",
            Some(json!("0 * * * 1-5")),
        ),
        (
            "schedule four",
            "/collection/schedule",
            Some(json!("0 * * *")),
        ),
        ("schedule P", "/collection/schedule", Some(json!("P"))),
        ("schedule PT", "/collection/schedule", Some(json!("PT"))),
        ("schedule long", "/collection/schedule", Some(long(121))),
        ("collection mode", "/collection/mode", Some(json!("x"))),
        ("collection no mode", "/collection/mode", None),
        (
            "synthesis scheduled",
            "/synthesis",
            Some(json!({"mode": "scheduled", "schedule": "P1D"})),
        ),
        (
            "synthesis continuous",
            "/synthesis",
            Some(json!({"mode": "continuous"})),
        ),
        (
            "notifications number",
            "/notifications/newItems",
            Some(json!(1)),
        ),
        ("notifications missing", "/notifications/changes", None),
        ("renderer", "/presentation/renderer", Some(json!("x"))),
        ("theme", "/presentation/theme", Some(json!("x"))),
        ("theme null", "/presentation/theme", Some(Json::Null)),
        ("presentation extra", "/presentation/x", Some(json!(1))),
        (
            "activation unscheduled",
            "/activation",
            Some(json!({"mode": "scheduled"})),
        ),
        (
            "activation manual event",
            "/activation",
            Some(json!({"mode": "manual", "event": "x"})),
        ),
        (
            "activation blank condition",
            "/activation",
            Some(json!({"mode": "condition", "condition": ""})),
        ),
        (
            "activation cron",
            "/activation",
            Some(json!({"mode": "scheduled", "schedule": "0 0 * * *"})),
        ),
        ("activation null", "/activation", Some(Json::Null)),
        (
            "activation source-change",
            "/activation",
            Some(json!({"mode": "source-change"})),
        ),
        ("activation mode", "/activation/mode", Some(json!("x"))),
        (
            "operations 21",
            "/processing/operations",
            Some(many(21, &|_| json!({"op": "other"}))),
        ),
        (
            "operations text",
            "/processing/operations",
            Some(json!("x")),
        ),
        ("op bad", "/processing/operations/1/op", Some(json!("x"))),
        ("op extra", "/processing/operations/1/x", Some(json!(1))),
        (
            "op options key",
            "/processing/operations/0/options",
            Some(json!({"bad-key": 1})),
        ),
        (
            "op options list",
            "/processing/operations/0/options",
            Some(json!([])),
        ),
        (
            "op options long",
            "/processing/operations/0/options",
            Some(json!({"k": "a".repeat(2001)})),
        ),
        (
            "op name long",
            "/processing/operations/0/name",
            Some(long(201)),
        ),
        (
            "op name null",
            "/processing/operations/0/name",
            Some(Json::Null),
        ),
        ("processing extra", "/processing/x", Some(json!(1))),
        (
            "ai none named",
            "/ai",
            Some(json!({"mode": "none", "model": "x"})),
        ),
        ("ai none", "/ai", Some(json!({"mode": "none"}))),
        ("ai mode", "/ai/mode", Some(json!("x"))),
        (
            "ai blank agent",
            "/ai",
            Some(json!({"mode": "local", "agent": ""})),
        ),
        (
            "outputs twice",
            "/outputs",
            Some(json!(["records", "records"])),
        ),
        ("outputs bad", "/outputs", Some(json!(["x"]))),
        ("outputs text", "/outputs", Some(json!("records"))),
        ("outputs null", "/outputs", Some(Json::Null)),
        (
            "destination kind",
            "/destinations",
            Some(json!([{"kind": "x"}])),
        ),
        (
            "destination no kind",
            "/destinations",
            Some(json!([{"ref": "x"}])),
        ),
        (
            "destination long ref",
            "/destinations",
            Some(json!([{"kind": "brain", "ref": "a".repeat(301)}])),
        ),
        (
            "destinations 21",
            "/destinations",
            Some(many(21, &|_| json!({"kind": "brain"}))),
        ),
        ("identity blank", "/identity", Some(json!({"name": ""}))),
        (
            "identity long",
            "/identity",
            Some(json!({"name": "a".repeat(81)})),
        ),
        ("identity unnamed", "/identity", Some(json!({"name": null}))),
        ("identity extra", "/identity", Some(json!({"x": 1}))),
        (
            "identity accented",
            "/identity",
            Some(json!({"name": "Caf\u{e9} \u{2603}"})),
        ),
        ("conversation null", "/conversation", Some(Json::Null)),
        ("conversation bad", "/conversation", Some(json!("bad id!"))),
        ("conversation number", "/conversation", Some(json!(5))),
        ("no conversation", "/conversation", None),
        ("kind accented", "/sources/0/kind", Some(json!("caf\u{e9}"))),
        (
            "kind cjk",
            "/sources/0/kind",
            Some(json!("\u{985e}\u{ac00}")),
        ),
        (
            "kind control",
            "/sources/0/kind",
            Some(json!("a\u{85}\u{3000}\u{e9}'\t\n\r\u{7f}\u{1}")),
        ),
        ("kind quoted", "/sources/0/kind", Some(json!("\u{e9}'\"\\"))),
        ("kind astral", "/sources/0/kind", Some(json!("a\u{1F600}"))),
        ("kind symbol", "/sources/0/kind", Some(json!("caf\u{2603}"))),
    ]
}

/// Labels of cases this may answer `Unsure` for: Python decides them.
const UNSURE_OK: &[&str] = &[
    // Nesting past `pyjson`'s depth and a lone surrogate: Python reads on, so only it can say.
    "raw deep",
    "raw lone surrogate",
    "raw lone low surrogate",
    "raw deep then syntax",
    // A character only Python's Unicode tables place (`str.isprintable` decides).
    "kind symbol",
    "kind astral",
];

/// Cases where Python's `magnet.read` raises `OverflowError` (an int past a float's range in a
/// number field) and Rust refuses the definition as Unreadable.
const PYTHON_OVERFLOWS: &[&str] = &["raw int at the limit", "raw int past a float"];

/// Python's words for a case; more than one where they aren't one answer: `PYTHONHASHSEED`
/// orders a set differently in each process, so a source missing both of `other`'s names is
/// refused naming either.
fn either_word(label: &str, python: &str) -> Vec<String> {
    let mut words = vec![python.to_owned()];
    if label.ends_with("other neither") {
        for (a, b) in [
            ("'ref' is missing", "'type' is missing"),
            ("'type' is missing", "'ref' is missing"),
        ] {
            words.push(python.replace(a, b));
        }
    }
    words
}

fn mutated(label: &str, pointer: &str, value: &Option<Json>) -> Json {
    let mut def = base();
    if label == "as is" {
        return def;
    }
    let (parent, last) = pointer.rsplit_once('/').unwrap();
    let holder = def.pointer_mut(parent).unwrap();
    match (holder, value) {
        (Json::Object(map), Some(v)) => {
            map.insert(last.to_owned(), v.clone());
        }
        (Json::Object(map), None) => {
            map.remove(last);
        }
        (Json::Array(list), Some(v)) => list[last.parse::<usize>().unwrap()] = v.clone(),
        (Json::Array(list), None) => {
            list.remove(last.parse::<usize>().unwrap());
        }
        _ => panic!("{label}"),
    }
    def
}

fn raw_cases() -> Vec<(String, String, Vec<u8>)> {
    let text = base().to_string();
    let mut out = vec![
        (
            "raw not json".to_owned(),
            MID.to_owned(),
            b"{not json".to_vec(),
        ),
        ("raw list".to_owned(), MID.to_owned(), b"[1]".to_vec()),
        ("raw null".to_owned(), MID.to_owned(), b"null".to_vec()),
        (
            "raw bom".to_owned(),
            MID.to_owned(),
            format!("\u{feff}{text}").into_bytes(),
        ),
        (
            "raw latin1".to_owned(),
            MID.to_owned(),
            b"{\"id\": \"mag-test1\xe9\"}".to_vec(),
        ),
        (
            "raw nan big".to_owned(),
            MID.to_owned(),
            text.replace("\"w\":1.5", "\"w\":NaN").into_bytes(),
        ),
        (
            "raw infinity".to_owned(),
            MID.to_owned(),
            text.replace("\"w\":1.5", "\"w\":Infinity").into_bytes(),
        ),
        (
            "raw huge int".to_owned(),
            MID.to_owned(),
            text.replace("\"w\":1.5", &format!("\"w\":{}", "9".repeat(5000)))
                .into_bytes(),
        ),
        (
            "raw duplicate key".to_owned(),
            MID.to_owned(),
            text.replacen(
                "{\"activation\"",
                "{\"identity\":{\"name\":\"first\"},\"activation\"",
                1,
            )
            .into_bytes(),
        ),
        (
            "raw minus zero".to_owned(),
            MID.to_owned(),
            text.replace("\"w\":1.5", "\"w\":-0").into_bytes(),
        ),
        (
            "raw exponent".to_owned(),
            MID.to_owned(),
            text.replace("\"w\":1.5", "\"w\":1E3").into_bytes(),
        ),
        (
            "raw crlf".to_owned(),
            MID.to_owned(),
            serde_json::to_string_pretty(&base())
                .unwrap()
                .replace('\n', "\r\n")
                .into_bytes(),
        ),
        (
            "raw deep".to_owned(),
            MID.to_owned(),
            format!("{}{}", "[".repeat(5000), "]".repeat(5000)).into_bytes(),
        ),
    ];
    let nine = |n: usize| "9".repeat(n);
    let w = |said: &str| text.replace("\"w\":1.5", &format!("\"w\":{said}"));
    for (label, raw) in [
        ("raw empty", String::new()),
        ("raw spaces", " \r\n\t".to_owned()),
        ("raw extra data", format!("{text} {{}}")),
        ("raw trailing comma", text.replacen('}', ",}", 1)),
        ("raw trailing comma list", "[1,]".to_owned()),
        ("raw bad escape", w(r#""\x""#)),
        ("raw short unicode", w(r#""\u12""#)),
        ("raw control in text", w("\"a\tb\"")),
        ("raw single quotes", "{'id': 1}".to_owned()),
        ("raw leading zero", w("01")),
        ("raw bare minus", w("-")),
        ("raw dot no digit", w("1.")),
        ("raw nul", "nul".to_owned()),
        ("raw minus infinity word", w("-Infinite")),
        (
            "raw int then syntax",
            format!("{{\"w\": {}, ,}}", nine(5000)),
        ),
        (
            "raw syntax then int",
            format!("{{, \"w\": {}}}", nine(5000)),
        ),
        ("raw int at the limit", w(&nine(4300))),
        ("raw int past a float", w(&nine(400))),
        (
            "raw int within a float",
            w(&format!("1{}", "0".repeat(307))),
        ),
        ("raw int past the limit", w(&format!("-{}", nine(4301)))),
        ("raw long float", w(&format!("{}.5", nine(5000)))),
        ("raw pair then syntax", r#"{"a": "😀", }"#.to_owned()),
        ("raw lone surrogate", w(r#""\ud800""#)),
        ("raw lone low surrogate", w(r#""\udc00x""#)),
        (
            "raw deep then syntax",
            format!("{}{}", "[".repeat(300), "]".repeat(299)),
        ),
        (
            "raw syntax before deep",
            format!("[,{}{}", "[".repeat(300), "]".repeat(301)),
        ),
    ] {
        out.push((label.to_owned(), MID.to_owned(), raw.into_bytes()));
    }
    // Out of the order Python writes: the config comes back in its own.
    let reordered = r#"{"schema_version": 1, "presentation": {"theme": "minimal", "renderer": "list"}, "notifications": {"failures": true, "changes": false, "newItems": true}, "synthesis": {"schedule": null, "mode": "manual"}, "collection": {"schedule": "P1W2DT3H", "mode": "scheduled"}, "selection": {"filters": {"b": 2, "a": 1}, "dates": {"before": "2027-01-01", "after": "2026-01-01"}, "informationTypes": ["link", "post"]}, "sources": [{"location": "l", "connector": "c", "kind": "connector"}, {"domain": "d.org", "kind": "web"}], "id": "mag-test1", "conversation": null}"#;
    out.push((
        "raw reordered".to_owned(),
        MID.to_owned(),
        reordered.as_bytes().to_vec(),
    ));
    out
}

/// Generated dates: what Rust is sure of must be what `fromisoformat` says.
fn dates() -> Vec<String> {
    let mut out = Vec::new();
    let days = [
        "2026-01-01",
        "2024-02-29",
        "2026-02-29",
        "2026-02-28",
        "0000-01-01",
        "0001-01-01",
        "9999-12-31",
        "2026-13-01",
        "2026-00-10",
        "2026-04-31",
        "2026-04-30",
        "1900-02-29",
        "2000-02-29",
        "2026-1-01",
        "20260101",
        "2026-W01",
        "2026-W01-1",
        "2026-001",
        "2026W01",
        "2026W011",
        "2026W017",
        "2026W018",
        "2026-W53",
        "2026-W53-7",
        "2025-W53",
        "2020-W53-1",
        "2026-W00",
        "2026-W01-0",
        "0001-W01-1",
        "0000-W01-1",
        "0000-W52-7",
        "9999-W52-5",
        "9999-W52-6",
        "9999-W52-7",
        "2026-W1",
        "2026W1",
        "2026-W01-",
        "2026-W011",
        "2026W01-1",
        "202601",
        "2026-0101",
        "202601-01",
    ];
    let times = [
        "",
        "T10",
        "T10:00",
        "T10:00:00",
        "T10:00:00.1",
        "T10:00:00.123456",
        "T10:00:00.1234567",
        "T24:00",
        "T23:59:59",
        "T23:60",
        "T10:00:60",
        " 10:00",
        "x10:00",
        "T",
        "T10:0",
        "T1000",
        "T10:00:00.",
        "T10:00.5",
        "T10:00:00,5",
    ];
    let zones = [
        "",
        "+00:00",
        "-05:30",
        "+23:59",
        "+24:00",
        "+0000",
        "+00",
        "+00:00:00",
        "Z",
        "+00:60",
        "-",
    ];
    for d in days {
        for t in times {
            for z in zones {
                if t.is_empty() && !z.is_empty() && z != "Z" {
                    continue;
                }
                out.push(format!("{d}{t}{z}").replace('Z', "+00:00"));
            }
        }
    }
    for odd in [
        "",
        "2026",
        "202",
        "2026-1",
        "abcdefg",
        "yesterday",
        "2026-01-01Z",
        " 2026-01-01",
        "2026-01-01 ",
        "2026/01/01",
        "٢٠٢٦-01-01",
        "2026-01-01T10:00:00+00:00Z",
    ] {
        out.push(odd.replace('Z', "+00:00"));
    }
    for z in [
        "+05:99",
        "+0599",
        "+23:59:59.999999",
        "+23:59:60",
        "-00:00",
        "+05:00:00.5",
        "+05:00x",
        "+5",
        "+",
        "+05:",
        "+05:0",
        "+050",
        "++05",
    ] {
        out.push(format!("2026-01-01T10:00{z}"));
    }
    for t in [
        "T10:00:00.+05:00",
        "T10:00:00.1234567xyz+05:00",
        "T10:00:00.1234567xyz",
        "T1000.5",
        "T10,5",
        "T10.5",
        "T100000",
        "T100000.5",
        "T10:0000",
        "T1000:00",
        "T10:00:",
        "T10:",
        "T+05:00",
        "T-",
        "T10-",
        "T10Z",
        "T10:00:00.12x+05:00",
        "Tx",
        "T10x",
        "T 10",
        "10:00",
    ] {
        out.push(format!("2026-01-01{t}").replace('Z', "+00:00"));
    }
    for w in [
        "2026-W01-1T10",
        "2026-W01-10",
        "2026-W01-1-10:00",
        "2026W0110:00",
        "2026W01110:00",
        "2026W01T10",
        "2026W011T10",
        "2026-W01T10",
        "2026-W01-1x",
        "20260101T10",
        "20260101 10:00",
        "2026W0111",
        "2026W01111",
        "2026W011111",
        "2026-W01-1+05:00",
        "2026-W01+05:00",
    ] {
        out.push(w.to_owned());
    }
    // Strings drawn from the grammar's own characters, so every branch of the reader is met.
    let alphabet: &[u8] = b"0123456789--::++..,TTWW Zx";
    let mut seed: u64 = 0x5eed_1234_abcd_0001;
    let mut next = move || {
        seed = seed
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (seed >> 33) as usize
    };
    let stems = [
        "2026-01-01",
        "20260101",
        "2026-W01-1",
        "2026W011",
        "2026-W01",
        "2026W01",
    ];
    for _ in 0..6000 {
        let mut said = if next() % 3 == 0 {
            "2026".to_owned()
        } else {
            stems[next() % stems.len()].to_owned()
        };
        for _ in 0..(next() % 16) {
            said.push(char::from(alphabet[next() % alphabet.len()]));
        }
        out.push(said.replace('Z', "+00:00"));
    }
    out
}

fn oracle(defs: &[(String, Vec<u8>)], dates: &[String]) -> Json {
    let hex = |raw: &[u8]| raw.iter().map(|b| format!("{b:02x}")).collect::<String>();
    let asked = json!({
        "defs": defs.iter().map(|(mid, raw)| json!([mid, hex(raw)])).collect::<Vec<_>>(),
        "dates": dates,
    });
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
        .write_all(asked.to_string().as_bytes())
        .unwrap();
    let done = child.wait_with_output().unwrap();
    assert!(
        done.status.success(),
        "{}",
        String::from_utf8_lossy(&done.stderr)
    );
    serde_json::from_slice(&done.stdout).unwrap()
}

fn compare(label: &str, mid: &str, raw: &[u8], python: &Json, unsure_ok: bool) -> bool {
    let rust = schema::definition(mid, raw);
    match (&rust, python) {
        (Ok(config), p) if p.get("ok").is_some() => {
            assert_eq!(config.dumps(), p["ok"].as_str().unwrap(), "{label}");
        }
        (Err(Schema::Refused(words)), p) if p.get("unreadable").is_some() => {
            let python = either_word(label, p["unreadable"].as_str().unwrap());
            assert!(
                python.contains(words),
                "{label}: Rust {words:?}, Python {python:?}"
            );
        }
        // A pre-existing Python defect (docs/rust/MAGNET-FOLLOWUPS.md): `_num` takes `float(v)` of
        // an int past a float's range and raises `OverflowError` out of `magnet.read`, where any
        // other number out of range is `Unreadable`. Rust refuses it as one: the definition is
        // unusable either way, and Rust's answer is the clean one.
        (Err(Schema::Refused(words)), p)
            if p["raised"] == json!("OverflowError") && PYTHON_OVERFLOWS.contains(&label) =>
        {
            println!(
                "PYTHON RAISES {label}: OverflowError; Rust refuses: {:.120}",
                words
            );
        }
        (Err(Schema::Unsure(why)), _) => {
            assert!(
                unsure_ok,
                "{label}: unsure ({why}) where Python says {python}"
            );
            println!("UNSURE {label}: {why}; Python: {python}");
            return false;
        }
        _ => panic!("{label}: Rust {rust:?}, Python {python}"),
    }
    true
}

#[test]
fn every_facet_is_checked_as_python_checks_it() {
    let mut cases: Vec<(String, String, Vec<u8>)> = mutations()
        .iter()
        .map(|(label, pointer, value)| {
            (
                (*label).to_owned(),
                MID.to_owned(),
                mutated(label, pointer, value).to_string().into_bytes(),
            )
        })
        .collect();
    cases.extend(raw_cases());
    // The conformance record's definitions, as `mentis.magnet` wrote them.
    let root = support::repo_root().join("tests/fixtures/magnet-conformance");
    for file in ["definitions.json", "activation/definitions.json"] {
        let held: Json =
            serde_json::from_str(&std::fs::read_to_string(root.join(file)).unwrap()).unwrap();
        let mut found = Vec::new();
        collect_definitions(&held, &mut found);
        for (i, def) in found.into_iter().enumerate() {
            let mid = def["id"].as_str().unwrap().to_owned();
            if !mid.starts_with("mag-") || mid.len() > 64 {
                continue;
            }
            cases.push((format!("{file} #{i}"), mid, def.to_string().into_bytes()));
        }
    }
    let defs: Vec<(String, Vec<u8>)> = cases
        .iter()
        .map(|(_, m, r)| (m.clone(), r.clone()))
        .collect();
    let python = oracle(&defs, &[]);
    let answers = python["defs"].as_array().unwrap();
    let (mut native, mut ok, mut refused) = (0, 0, 0);
    for ((label, mid, raw), p) in cases.iter().zip(answers) {
        let unsure_ok = UNSURE_OK.contains(&label.as_str());
        if compare(label, mid, raw, p, unsure_ok) {
            native += 1;
            if p.get("ok").is_some() {
                ok += 1;
            } else {
                refused += 1;
            }
        }
    }
    println!(
        "{native} of {} answered natively: {ok} configs, {refused} refusals",
        cases.len()
    );
    assert!(
        ok >= 20 && refused >= 70,
        "the cases still cover both answers"
    );
}

fn collect_definitions(value: &Json, out: &mut Vec<Json>) {
    match value {
        Json::Object(map) => {
            if map.get("id").and_then(Json::as_str).is_some() && map.contains_key("sources") {
                out.push(value.clone());
            }
            map.values().for_each(|v| collect_definitions(v, out));
        }
        Json::Array(list) => list.iter().for_each(|v| collect_definitions(v, out)),
        _ => {}
    }
}

/// `mentis.magnet.definitions(root)` itself: every definition the Brain holds, in its order,
/// and the ones it could not read, each with its words.
const CATALOGUE: &str = r#"
import json, sys
from mentis import magnet
rows, bad = magnet.definitions(sys.argv[1])
print(json.dumps({"rows": [[r["id"], json.dumps(r)] for r in rows], "bad": bad}))
"#;

/// Whether `name` is a Magnet id (`MAGNET_ID.fullmatch`: `mag-[A-Za-z0-9_-]{1,60}`).
fn is_magnet_id(name: &str) -> bool {
    name.strip_prefix("mag-").is_some_and(|rest| {
        (1..=60).contains(&rest.len())
            && rest
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    })
}

/// The Brain's definitions, found where `mentis.magnet.definitions` finds them: the files
/// `<brain>/presentation/magnets/<id>.json` whose name is a Magnet id (backup and conflict copies
/// beside them are not definitions), by name; none when there is no such folder. Each as
/// `(id, bytes)`.
fn held_definitions(root: &std::path::Path) -> Vec<(String, Vec<u8>)> {
    let folder = root.join("presentation").join("magnets");
    if !folder.is_dir() {
        return Vec::new();
    }
    let mut held: Vec<(String, Vec<u8>)> = std::fs::read_dir(&folder)
        .unwrap()
        .filter_map(|entry| {
            let path = entry.unwrap().path();
            let mid = path
                .file_name()?
                .to_str()?
                .strip_suffix(".json")?
                .to_owned();
            (is_magnet_id(&mid) && path.is_file()).then(|| {
                let raw = std::fs::read(&path).unwrap();
                (mid, raw)
            })
        })
        .collect();
    held.sort();
    held
}

/// Every definition a Brain holds, read natively, against `mentis.magnet.definitions(root)`: the
/// same ids in the same order, each config byte for byte, and the same unreadable ones in the
/// same words. Returns (definitions found, answered natively).
fn the_catalogue_is_python_s(root: &std::path::Path) -> (usize, usize) {
    let done = support::python()
        .arg("-c")
        .arg(CATALOGUE)
        .arg(root)
        .output()
        .unwrap();
    assert!(
        done.status.success(),
        "{}",
        String::from_utf8_lossy(&done.stderr)
    );
    let python: Json = serde_json::from_slice(&done.stdout).unwrap();
    let held = held_definitions(root);
    let (mut rows, mut bad, mut native) = (Vec::new(), serde_json::Map::new(), 0);
    for (mid, raw) in &held {
        match schema::definition(mid, raw) {
            Ok(config) => {
                native += 1;
                rows.push(json!([mid, config.dumps()]));
            }
            Err(Schema::Refused(words)) => {
                native += 1;
                bad.insert(mid.clone(), json!(words));
            }
            // Python's answer stands for it (the caller forwards).
            Err(Schema::Unsure(_)) => {
                let python_row = python["rows"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|r| r[0] == json!(mid))
                    .cloned();
                if let Some(row) = python_row {
                    rows.push(row);
                } else if let Some(words) = python["bad"].get(mid.as_str()) {
                    bad.insert(mid.clone(), words.clone());
                }
            }
        }
    }
    assert_eq!(
        Json::from(rows),
        python["rows"],
        "the definitions, in order"
    );
    assert_eq!(Json::from(bad), python["bad"], "the unreadable ones");
    (held.len(), native)
}

/// THE PLAN BRAIN'S OWN DEFINITIONS (devbox: `MENTIS_PLAN_BRAIN`), found and read as
/// `mentis.magnet.definitions` finds and reads them. (The plan Brain of 2026-12-02 holds none:
/// it has no `presentation/magnets`, and Python lists none either. The seeded case below is what
/// proves definitions are found and read.)
#[test]
fn the_plan_brains_definitions_are_read_as_python_reads_them() {
    let Some(brain) = std::env::var_os("MENTIS_PLAN_BRAIN") else {
        println!("MENTIS_PLAN_BRAIN is not set: the coordinator's devbox gate runs this");
        return;
    };
    let brain = std::path::PathBuf::from(brain);
    let root = if brain.is_file() {
        brain.parent().unwrap().to_path_buf()
    } else {
        brain
    };
    assert!(
        root.join("corpus.db").is_file(),
        "MENTIS_PLAN_BRAIN names no Brain: {}",
        root.display()
    );
    let (held, native) = the_catalogue_is_python_s(&root);
    println!("{native} of {held} plan Brain definitions answered natively; Python lists the same");
}

/// A Brain whose definitions Python's own writer kept (`mentis.magnet.write`, and `lift`'s copy
/// of an embedded config that disagrees, kept beside it), with a file that isn't JSON, one naming
/// another id and one whose name is no Magnet id: found and read as `mentis.magnet.definitions`
/// finds and reads them.
#[test]
fn a_brains_definitions_are_found_and_read_as_python_finds_them() {
    const SEED: &str = r#"
import json, pathlib, sys
from mentis import magnet
root, defs = sys.argv[1], json.load(sys.stdin)
kept = []
for data in defs:
    mid = data["id"]
    try:
        config = magnet.checked(mid, data)
    except magnet.Unreadable:
        continue
    if mid in kept:
        continue
    magnet.write(root, mid, config)
    kept.append(mid)
# An arrangement's embedded copy that disagrees with what is kept: kept beside it, not listed.
other = dict(magnet.read(root, kept[0]), name="an older name")
magnet.lift(root, "home", kept[0], other)
folder = pathlib.Path(root) / "presentation" / "magnets"
(folder / "mag-broken.json").write_text("{not json", encoding="utf-8")
(folder / "mag-renamed.json").write_text(
    json.dumps({**magnet.read(root, kept[0]), "schema_version": 1}), encoding="utf-8")
(folder / "notes.json").write_text("{}", encoding="utf-8")
print(json.dumps(kept))
"#;
    let root = std::path::Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("magnet-catalogue-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let fixtures = support::repo_root().join("tests/fixtures/magnet-conformance");
    let mut found = Vec::new();
    for file in ["definitions.json", "activation/definitions.json"] {
        let held: Json =
            serde_json::from_str(&std::fs::read_to_string(fixtures.join(file)).unwrap()).unwrap();
        collect_definitions(&held, &mut found);
    }
    let mut seed = support::python()
        .arg("-c")
        .arg(SEED)
        .arg(&root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    seed.stdin
        .take()
        .unwrap()
        .write_all(Json::from(found).to_string().as_bytes())
        .unwrap();
    let done = seed.wait_with_output().unwrap();
    assert!(
        done.status.success(),
        "{}",
        String::from_utf8_lossy(&done.stderr)
    );
    let kept: Vec<String> = serde_json::from_slice(&done.stdout).unwrap();
    assert!(
        kept.len() >= 3,
        "Python's writer kept real definitions: {kept:?}"
    );
    let (held, native) = the_catalogue_is_python_s(&root);
    assert_eq!(
        held,
        kept.len() + 2,
        "every kept definition, the broken one and the renamed one"
    );
    // Every one, the file that isn't JSON too (`JSONDecodeError`, in Python's words).
    assert_eq!(native, held, "every one answered natively");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn dates_this_is_sure_of_are_what_fromisoformat_says() {
    let dates = dates();
    let python = oracle(&[], &dates);
    let (mut sure, mut unsure) = (0, 0);
    for (said, p) in dates.iter().zip(python["dates"].as_array().unwrap()) {
        match schema::iso_date(said) {
            Some(rust) => {
                assert_eq!(Some(rust), p.as_bool(), "{said:?}");
                sure += 1;
            }
            None => {
                assert!(
                    !said.is_ascii(),
                    "{said:?}: only text outside ASCII is left to Python"
                );
                unsure += 1;
            }
        }
    }
    println!("{sure} dates sure, {unsure} left to Python");
    assert!(sure > 6000 && unsure <= 1, "{sure} sure, {unsure} not");
}

/// TEST's Brain's own Magnet definitions (`presentation/magnets`, copied read-only into
/// `tests/fixtures/test-brain-magnets` on 2026-12-02): twelve definitions the owner made through
/// Python's writer while Magnets were in hands-on testing -- no sources, conversation sources,
/// file collections with and without paths, scheduled collection (`PT6H`, `P1D`), `ai`,
/// `outputs`, `destinations`, `identity`, empty `dates`, older ones without `activation`. Found
/// and read as `mentis.magnet.definitions` finds and reads them, each config byte for byte, every
/// one native; then each edited as an owner might edit it (a facet changed, broken, or left
/// out), every answer Python's and native.
#[test]
fn test_s_real_definitions_and_their_edits_are_read_as_python_reads_them() {
    let fixtures =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/test-brain-magnets");
    let root = std::path::Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("magnet-test-brain-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let folder = root.join("presentation").join("magnets");
    std::fs::create_dir_all(&folder).unwrap();
    let mut real = Vec::new();
    for entry in std::fs::read_dir(&fixtures).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_none_or(|e| e != "json") {
            continue;
        }
        let raw = std::fs::read(&path).unwrap();
        std::fs::write(folder.join(path.file_name().unwrap()), &raw).unwrap();
        let mid = path.file_stem().unwrap().to_str().unwrap().to_owned();
        real.push((mid, raw));
    }
    real.sort();
    assert_eq!(real.len(), 12, "TEST's twelve definitions");
    let (held, native) = the_catalogue_is_python_s(&root);
    assert_eq!(
        (held, native),
        (12, 12),
        "every real definition read natively"
    );
    let _ = std::fs::remove_dir_all(&root);

    let edits: Vec<(&str, &str, Option<Json>)> = vec![
        ("as is", "", None),
        ("no schema_version", "/schema_version", None),
        ("schema_version 2", "/schema_version", Some(json!(2))),
        (
            "accented name",
            "/identity/name",
            Some(json!("R\u{e9}sum\u{e9} \u{2014} \u{30c6}\u{30b9}\u{30c8}")),
        ),
        (
            "name too long",
            "/identity/name",
            Some(json!("n".repeat(81))),
        ),
        (
            "criteria",
            "/selection/criteria",
            Some(json!("Launches \u{2014} and what was found.")),
        ),
        (
            "dates iso",
            "/selection/dates",
            Some(json!({"after": "2026-01-01", "before": "2026-12-31T23:59:59Z"})),
        ),
        (
            "dates compact",
            "/selection/dates",
            Some(json!({"after": "20260101"})),
        ),
        (
            "dates week",
            "/selection/dates",
            Some(json!({"after": "2026-W10-2"})),
        ),
        (
            "dates impossible",
            "/selection/dates",
            Some(json!({"after": "2026-02-30"})),
        ),
        (
            "dates words",
            "/selection/dates",
            Some(json!({"after": "last week"})),
        ),
        (
            "scheduled cron",
            "/collection",
            Some(json!({"mode": "scheduled", "schedule": "0 9 * * 1-5"})),
        ),
        (
            "scheduled duration",
            "/collection",
            Some(json!({"mode": "scheduled", "schedule": "P1W"})),
        ),
        (
            "scheduled nonsense",
            "/collection",
            Some(json!({"mode": "scheduled", "schedule": "hourly"})),
        ),
        ("paused", "/collection", Some(json!({"mode": "paused"}))),
        (
            "activation scheduled",
            "/activation",
            Some(json!({"mode": "scheduled", "schedule": "PT1H"})),
        ),
        (
            "activation event",
            "/activation",
            Some(json!({"mode": "event", "event": "on new"})),
        ),
        (
            "activation unknown",
            "/activation",
            Some(json!({"mode": "sometimes"})),
        ),
        ("no activation", "/activation", None),
        (
            "ai runtime",
            "/ai",
            Some(json!({"mode": "runtime", "runtime": "codex", "model": "m"})),
        ),
        ("ai unknown", "/ai", Some(json!({"mode": "always"}))),
        (
            "renderer unknown",
            "/presentation",
            Some(json!({"renderer": "nope"})),
        ),
        ("conversation null", "/conversation", Some(Json::Null)),
        (
            "conversation bad",
            "/conversation",
            Some(json!("not an id")),
        ),
        ("id elsewhere", "/id", Some(json!("mag-0000000000000000"))),
        ("unknown facet", "/colour", Some(json!("blue"))),
        ("no sources", "/sources", None),
        (
            "source other",
            "/sources/-",
            Some(json!({"kind": "other", "type": "rss-feed", "ref": "r1"})),
        ),
        (
            "source other neither",
            "/sources/-",
            Some(json!({"kind": "other"})),
        ),
        (
            "source web",
            "/sources/-",
            Some(json!({"kind": "web", "url": "https://x.org/a", "domain": "x.org"})),
        ),
        (
            "source web ftp",
            "/sources/-",
            Some(json!({"kind": "web", "url": "ftp://x.org/a"})),
        ),
        (
            "source kind accented",
            "/sources/-",
            Some(json!({"kind": "caf\u{e9}"})),
        ),
        ("source twice", "/sources/-", Some(json!("first again"))),
        (
            "operations unknown",
            "/processing",
            Some(json!({"operations": [{"op": "summon"}]})),
        ),
        (
            "filters",
            "/selection/filters",
            Some(json!({"w": 1.5, "x": 1, "y": true, "z": "s"})),
        ),
    ];
    let mut cases = Vec::new();
    for (mid, raw) in &real {
        let original: Json = serde_json::from_slice(raw).unwrap();
        for (label, pointer, value) in &edits {
            let mut def = original.clone();
            if !pointer.is_empty() {
                let (parent, last) = pointer.rsplit_once('/').unwrap();
                if !parent.is_empty() && def.pointer(parent).is_none() {
                    // A facet this definition doesn't have: given whole, holding the field.
                    let Some(v) = value else { continue };
                    let facet = parent.trim_start_matches('/');
                    def[facet] = json!({ last: v });
                } else {
                    let holder = if parent.is_empty() {
                        &mut def
                    } else {
                        def.pointer_mut(parent).unwrap()
                    };
                    match (holder, value) {
                        (Json::Array(items), Some(Json::String(again)))
                            if again == "first again" =>
                        {
                            let Some(first) = items.first().cloned() else {
                                continue;
                            };
                            items.push(first);
                        }
                        (Json::Array(items), Some(v)) if last == "-" => items.push(v.clone()),
                        (Json::Object(map), Some(v)) => {
                            map.insert(last.to_owned(), v.clone());
                        }
                        (Json::Object(map), None) => {
                            if map.remove(last).is_none() {
                                continue;
                            }
                        }
                        _ => continue,
                    }
                }
            }
            let pretty = serde_json::to_string_pretty(&def).unwrap();
            cases.push((format!("{mid} {label}"), mid.clone(), pretty.into_bytes()));
        }
    }
    let defs: Vec<(String, Vec<u8>)> = cases
        .iter()
        .map(|(_, m, r)| (m.clone(), r.clone()))
        .collect();
    let python = oracle(&defs, &[]);
    let answers = python["defs"].as_array().unwrap();
    let (mut ok, mut refused) = (0, 0);
    for ((label, mid, raw), p) in cases.iter().zip(answers) {
        let label = label.replace(mid.as_str(), "").trim().to_owned();
        assert!(
            compare(&label, mid, raw, p, false),
            "{mid} {label}: every edit of a real definition is answered natively"
        );
        if p.get("ok").is_some() {
            ok += 1;
        } else {
            refused += 1;
        }
    }
    println!(
        "{} edits of TEST's real definitions, all native and Python's: {ok} configs, {refused} refusals",
        cases.len()
    );
    assert!(
        ok >= 12 * 12 && refused >= 12 * 12,
        "both answers, for every definition"
    );
}
