//! The owner's `POST /api/sources/declare` (`web/sources.py` -> `registry.Sources.declare` ->
//! `lifecycle.declare`): record a collection and acquire nothing. Quiet's Magnet panel declares
//! a source through it, and the Add a source wizard can.
//!
//! Checked in Python's order, each refusal in its words: the body's field types (`_malformed`),
//! who it is by (`_by`, asked of the record), the connector's option names (`registry._options`),
//! whether the connector is available, the name and patterns (`lifecycle.declare`), and the
//! connector's own `checked_options` -- Git's here ([`git_options`]); the public-web kinds' through
//! the optional capability host that checks their scopes for every other native web route. SQLite's
//! options are its relational rules, which only Python reads: that declaration stays Python's.
//!
//! The write is [`crate::source_records::append_declaration_detail`], the one every native
//! declaration uses; the answer is `{**detail, "declaration": act}`.

use mentis_ops::python;
use mentis_record::pyjson::{Py, dict};
use serde_json::{Map, Value as Json};

use crate::source_reads::DESCRIPTORS;

/// `web/sources.py`'s `_TEXT`: body fields that must be text where given.
const TEXT: [&str; 15] = [
    "collection",
    "plan",
    "within",
    "because",
    "name",
    "connector",
    "root",
    "remote",
    "object",
    "decision_plan",
    "folder",
    "table",
    "mode",
    "purpose",
    "start",
];

/// The largest connector option value `_malformed` takes, as canonical JSON bytes.
const OPTION_BYTES: usize = 65_536;

/// `git.DEFAULT_COMMITS`, `git.MAX_COMMITS`.
const DEFAULT_COMMITS: i64 = 10;
const MAX_COMMITS: i64 = 1000;

/// What the route decided before anything is written.
#[derive(Debug, PartialEq)]
pub enum Checked {
    /// Python's whole answer: a refusal in `_refusal`'s shape, or `_by`'s own.
    Said(Py),
    /// A declaration to write. `host` is set where the capability host checks the options.
    Declare(Declaration),
    /// A case only Python can say.
    Forward(&'static str),
}

/// One declaration, checked.
#[derive(Clone, Debug, PartialEq)]
pub struct Declaration {
    pub actor: String,
    pub name: String,
    pub connector: String,
    pub include: Vec<String>,
    pub exclude: Vec<String>,
    /// `None`: the connector declares no options, and the detail has none.
    pub options: Option<Py>,
    /// The options a public-web connector's capability host checks, as given (`None` for none).
    pub host: Option<Option<Json>>,
}

/// `_refusal(Refused(why))`.
pub fn refusal(why: &str) -> Py {
    dict([
        ("error", Py::str(why)),
        ("kind", Py::str("Refused")),
        ("refused", Py::Bool(true)),
    ])
}

fn json_py(value: &Json) -> Py {
    mentis_record::pyjson::loads(&value.to_string()).unwrap_or(Py::None)
}

fn repr(text: &str) -> Option<String> {
    python::repr(text)
}

/// `isinstance(x, int) and not isinstance(x, bool)` of a JSON value.
fn whole(value: &Json) -> bool {
    matches!(value, Json::Number(number) if number.is_i64() || number.is_u64())
}

/// `_malformed(["declare"], body)`: why this body can't be acted on. `Err` where the answer turns
/// on a size this can't measure exactly as Python would.
fn malformed(body: &Map<String, Json>) -> Result<Option<String>, &'static str> {
    for key in TEXT {
        if let Some(value) = body.get(key)
            && !value.is_null()
            && !value.is_string()
        {
            return Ok(Some(format!("`{key}` must be text")));
        }
    }
    for key in ["include", "exclude"] {
        if let Some(value) = body.get(key)
            && !value.is_null()
            && !value
                .as_array()
                .is_some_and(|items| items.iter().all(Json::is_string))
        {
            return Ok(Some(format!("`{key}` must be a list of text patterns")));
        }
    }
    if let Some(options) = body.get("options")
        && !options.is_null()
    {
        let bad = || Ok(Some("`options` must be an object of text or whole numbers".to_owned()));
        let Some(options) = options.as_object() else {
            return bad();
        };
        for value in options.values() {
            match value {
                Json::Null | Json::String(_) => {}
                Json::Object(_) | Json::Array(_) => {
                    // `len(canonical(x).encode())`: sorted keys, no spaces, not ASCII-escaped.
                    let size = serde_json::to_string(value).map_or(usize::MAX, |text| text.len());
                    if size.abs_diff(OPTION_BYTES) < 256 {
                        return Err("an option value at the size bound");
                    }
                    if size > OPTION_BYTES {
                        return bad();
                    }
                }
                value if whole(value) => {}
                _ => return bad(),
            }
        }
    }
    if let Some(draft) = body.get("draft")
        && !draft.is_null()
        && !draft.is_string()
    {
        return Ok(Some("`draft` must be the draft's reference, as text".to_owned()));
    }
    Ok(None)
}

/// `_attributed(body, "by", corpus)`: who, or its answer. `exists` asks the record.
fn attributed(body: &Map<String, Json>, exists: &dyn Fn(&str) -> Option<bool>) -> Result<Result<String, Py>, &'static str> {
    let given = body.get("by");
    if let Some(Json::String(who)) = given {
        let who = python::strip(who);
        if !who.is_empty() {
            return match exists(who) {
                Some(true) => Ok(Ok(who.to_owned())),
                Some(false) => Ok(Err(dict([
                    (
                        "error",
                        Py::str(
                            "the record holds nothing by that id, so it cannot say who this act \
                             is by. An attribution it cannot resolve is traceable to nobody.",
                        ),
                    ),
                    ("field", Py::str("by")),
                    ("given", Py::str(who)),
                ]))),
                None => Err("the record could not be asked who this is by"),
            };
        }
    }
    Ok(Err(dict([
        (
            "error",
            Py::str(
                "this writes to the record, so it needs to say who it is by. Name the \
                 Participant in `by`: there is no honest default for who did something.",
            ),
        ),
        ("field", Py::str("by")),
        ("given", given.map_or(Py::None, json_py)),
    ])))
}

/// One connector's descriptor (`registry.descriptor`).
fn descriptor(connector: &str) -> Option<Json> {
    static ALL: std::sync::OnceLock<Vec<Json>> = std::sync::OnceLock::new();
    ALL.get_or_init(|| serde_json::from_str(DESCRIPTORS).unwrap_or_default())
        .iter()
        .find(|one| one.get("id").and_then(Json::as_str) == Some(connector))
        .cloned()
}

/// `lifecycle._patterns(ps, default)`.
fn patterns(given: Option<&Json>, default: &[&str]) -> Result<Vec<String>, String> {
    let given: Vec<&str> = match given.and_then(Json::as_array) {
        Some(items) => items.iter().filter_map(Json::as_str).collect(),
        None => default.to_vec(),
    };
    given
        .into_iter()
        .map(|pattern| {
            let pattern = python::strip(&pattern.replace('\\', "/")).to_owned();
            if pattern.is_empty() {
                Err("an empty filter pattern means nothing; leave it out".to_owned())
            } else {
                Ok(pattern)
            }
        })
        .collect()
}

/// `str.isdigit()` over ASCII: anything wider is `int()`'s to judge, which this doesn't imitate.
fn digits(text: &str) -> Option<bool> {
    if text.is_ascii() {
        Some(!text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit()))
    } else {
        None
    }
}

/// `git._REF`: `^[^\s\x00-\x1f\x7f~^:?*\[\\]+$`.
fn git_ref(text: &str) -> bool {
    !text.is_empty()
        && text.chars().all(|c| {
            !python::is_space(c)
                && !('\u{0}'..='\u{1f}').contains(&c)
                && !matches!(c, '\u{7f}' | '~' | '^' | ':' | '?' | '*' | '[' | '\\')
        })
}

/// `git.checked_options(options)` of a declaration (no base, no bound root): `{ref, commits}`, or
/// its refusal. `Err` where Python's `str()`/`repr()` of a value would say what this doesn't.
pub fn git_options(options: Option<&Map<String, Json>>) -> Result<Result<Py, String>, &'static str> {
    let got: Vec<(&String, &Json)> = options
        .into_iter()
        .flatten()
        .filter(|(_, value)| !value.is_null())
        .collect();
    let mut unknown: Vec<&String> = got
        .iter()
        .map(|(key, _)| *key)
        .filter(|key| !matches!(key.as_str(), "ref" | "commits"))
        .collect();
    unknown.sort();
    if let Some(first) = unknown.first() {
        return Ok(Err(format!(
            "a Git collection has no option {}",
            repr(first).ok_or("an unprintable option name")?
        )));
    }
    let find = |name: &str| got.iter().find(|(key, _)| *key == name).map(|(_, v)| *v);
    // `str(got.get("ref") or "").strip()`.
    let raw_ref = match find("ref") {
        None | Some(Json::Bool(false)) => String::new(),
        Some(Json::String(text)) => text.clone(),
        Some(value) if whole(value) => {
            if value.as_i64() == Some(0) {
                String::new()
            } else {
                value.to_string()
            }
        }
        Some(_) => return Err("a ref Python would make text of itself"),
    };
    let reference = python::strip(&raw_ref).to_owned();
    if reference.is_empty() {
        return Ok(Err(
            "a Git collection follows a ref: name the branch, tag or commit".to_owned()
        ));
    }
    if reference.starts_with('-') || !git_ref(&reference) || reference.chars().count() > 255 {
        return Ok(Err(format!(
            "{} is not a ref Git could name",
            repr(&reference).ok_or("an unprintable ref")?
        )));
    }
    let commits = match find("commits") {
        None => DEFAULT_COMMITS,
        Some(value) if whole(value) => value.as_i64().ok_or("a count past i64")?,
        Some(Json::String(text)) => match digits(python::strip(text)) {
            Some(true) => python::strip(text)
                .parse::<i64>()
                .map_err(|_| "a count past i64")?,
            Some(false) => {
                return Ok(Err(format!(
                    "`commits` must be a whole number, not {}",
                    repr(text).ok_or("an unprintable count")?
                )));
            }
            None => return Err("a count Python's isdigit reads"),
        },
        Some(_) => return Err("a count whose repr this doesn't make"),
    };
    if !(0..=MAX_COMMITS).contains(&commits) {
        return Ok(Err(format!("`commits` must be from 0 to {MAX_COMMITS}")));
    }
    Ok(Ok(dict([
        ("ref", Py::str(reference)),
        ("commits", Py::int(commits)),
    ])))
}

/// Everything `declare` checks before it writes, in Python's order. `exists(id)` asks the record
/// whether it holds an entry by that id (`corpus.read([id])`).
pub fn check(body: &Json, exists: &dyn Fn(&str) -> Option<bool>) -> Checked {
    let Some(body) = body.as_object() else {
        return Checked::Said(refusal("the request body must be a JSON object"));
    };
    match malformed(body) {
        Ok(Some(why)) => return Checked::Said(refusal(&why)),
        Ok(None) => {}
        Err(why) => return Checked::Forward(why),
    }
    let actor = match attributed(body, exists) {
        Ok(Ok(actor)) => actor,
        Ok(Err(answer)) => return Checked::Said(answer),
        Err(why) => return Checked::Forward(why),
    };
    // `body.get("connector") or "filesystem"`.
    let connector = match body.get("connector").and_then(Json::as_str) {
        Some(connector) if !connector.is_empty() => connector.to_owned(),
        _ => "filesystem".to_owned(),
    };
    // `registry.descriptor(connector)`.
    let Some(described) = descriptor(&connector) else {
        return match repr(&connector) {
            Some(shown) => Checked::Said(refusal(&format!("{shown} is not a connector Mentis knows"))),
            None => Checked::Forward("an unprintable connector"),
        };
    };
    let label = described.get("label").and_then(Json::as_str).unwrap_or_default();
    // `self._named(connector)` is evaluated before its arguments: `_module` refuses a described
    // connector that isn't built, then `registry._options` checks the option names.
    if described.get("available").and_then(Json::as_bool) != Some(true) {
        return Checked::Said(refusal(&format!("the {label} connector is not available yet")));
    }
    let fields: Vec<&Json> = described
        .get("scope_fields")
        .and_then(Json::as_array)
        .map(|fields| fields.iter().collect())
        .unwrap_or_default();
    let named: Vec<&str> = fields
        .iter()
        .filter(|field| field.get("option").and_then(Json::as_bool) == Some(true))
        .filter_map(|field| field.get("name").and_then(Json::as_str))
        .collect();
    let given = body.get("options").and_then(Json::as_object);
    let options: Option<&Map<String, Json>> = match given {
        None => None,
        Some(options) if named.is_empty() => {
            if !options.is_empty() {
                return Checked::Said(refusal(&format!("the {label} connector has no scope options")));
            }
            None
        }
        Some(options) => {
            let mut unknown: Vec<&String> =
                options.keys().filter(|key| !named.contains(&key.as_str())).collect();
            unknown.sort();
            if let Some(first) = unknown.first() {
                let Some(shown) = repr(first) else {
                    return Checked::Forward("an unprintable option name");
                };
                return Checked::Said(refusal(&format!(
                    "{shown} is not one of the {label} connector's scope options"
                )));
            }
            for field in &fields {
                let Some(name) = field.get("name").and_then(Json::as_str) else {
                    continue;
                };
                if field.get("option").and_then(Json::as_bool) == Some(true)
                    && matches!(field.get("type").and_then(Json::as_str), Some("text" | "number"))
                    && options.get(name).is_some_and(|value| value.is_object() || value.is_array())
                {
                    return Checked::Said(refusal(&format!(
                        "options.{name} must be text or a whole number"
                    )));
                }
            }
            Some(options)
        }
    };
    // `lifecycle.declare`.
    let name = python::strip(body.get("name").and_then(Json::as_str).unwrap_or_default());
    if name.is_empty() {
        return Checked::Said(refusal("a collection needs a name"));
    }
    let include = match patterns(body.get("include").filter(|v| !v.is_null()), &["*"]) {
        Ok(include) => include,
        Err(why) => return Checked::Said(refusal(&why)),
    };
    let exclude = match patterns(body.get("exclude").filter(|v| !v.is_null()), &[]) {
        Ok(exclude) => exclude,
        Err(why) => return Checked::Said(refusal(&why)),
    };
    let (options, host) = match connector.as_str() {
        "filesystem" => (None, None),
        "git" => match git_options(options) {
            Ok(Ok(options)) => (Some(options), None),
            Ok(Err(why)) => return Checked::Said(refusal(&why)),
            Err(why) => return Checked::Forward(why),
        },
        "web" | "rss-atom" | "web-search" => (
            None,
            Some(options.map(|options| Json::Object(options.clone()))),
        ),
        // `sqlite_rules.checked_options`: relational rules only Python reads.
        _ => return Checked::Forward("a connector whose options only Python checks"),
    };
    Checked::Declare(Declaration {
        actor,
        name: name.to_owned(),
        connector,
        include,
        exclude,
        options,
        host,
    })
}

/// `{**detail, "declaration": act}`: what was written, as Python answers it.
pub fn answer(
    declaration: &Declaration,
    collection: &str,
    act: &str,
    now: f64,
    written_by: Option<&str>,
) -> Py {
    let strings = |items: &[String]| Py::List(items.iter().map(Py::str).collect());
    let mut out = dict([
        ("collection", Py::str(collection)),
        ("name", Py::str(&declaration.name)),
        ("connector", Py::str(&declaration.connector)),
        ("include", strings(&declaration.include)),
        ("exclude", strings(&declaration.exclude)),
    ]);
    if let Some(options) = &declaration.options {
        out.set("options", options.clone());
    }
    out.set("declared_by", Py::str(&declaration.actor));
    out.set("declared_at", Py::Float(now));
    out.set("written_by", Py::opt_str(written_by));
    out.set("declaration", Py::str(act));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn said(body: Json) -> String {
        match check(&body, &|who| Some(who == "ent-owner")) {
            Checked::Said(py) => py.dumps(),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn refusals_are_python_s_in_python_s_order() {
        assert_eq!(
            said(json!({"name": 3, "by": "nobody"})),
            r#"{"error": "`name` must be text", "kind": "Refused", "refused": true}"#
        );
        assert!(said(json!({"name": "x"})).contains("\"field\": \"by\", \"given\": null"));
        assert!(said(json!({"name": "x", "by": "ent-x"})).contains("\"given\": \"ent-x\""));
        assert!(said(json!({"name": "x", "by": "ent-owner", "connector": "nope"}))
            .contains("'nope' is not a connector Mentis knows"));
        assert!(said(json!({"name": "x", "by": "ent-owner", "options": {"a": 1}}))
            .contains("the Folder on this machine connector has no scope options"));
        assert!(said(json!({"name": "x", "by": "ent-owner", "connector": "slack"}))
            .contains("the Slack connector is not available yet"));
        assert!(said(json!({"name": "  ", "by": "ent-owner"})).contains("a collection needs a name"));
        assert!(said(json!({"name": "x", "by": "ent-owner", "include": [" "]}))
            .contains("an empty filter pattern means nothing"));
        assert!(said(json!({"name": "x", "by": "ent-owner", "connector": "git"}))
            .contains("a Git collection follows a ref"));
        assert!(said(json!({"name": "x", "by": "ent-owner", "connector": "git",
                            "options": {"ref": "a b"}}))
            .contains("'a b' is not a ref Git could name"));
        assert!(said(json!({"name": "x", "by": "ent-owner", "connector": "git",
                            "options": {"ref": "main", "commits": "x"}}))
            .contains("`commits` must be a whole number, not 'x'"));
        assert!(said(json!({"name": "x", "by": "ent-owner", "connector": "git",
                            "options": {"ref": "main", "commits": 1001}}))
            .contains("`commits` must be from 0 to 1000"));
    }

    #[test]
    fn a_declaration_is_checked_as_lifecycle_declares_it() {
        let Checked::Declare(got) = check(
            &json!({"name": " Repo ", "by": " ent-owner ", "connector": "git",
                    "include": ["src\\*"], "options": {"ref": " main ", "commits": "5"}}),
            &|who| Some(who == "ent-owner"),
        ) else {
            panic!()
        };
        assert_eq!(got.actor, "ent-owner");
        assert_eq!(got.name, "Repo");
        assert_eq!(got.include, ["src/*"]);
        assert_eq!(got.exclude, Vec::<String>::new());
        assert_eq!(got.options.unwrap().dumps(), r#"{"ref": "main", "commits": 5}"#);
    }
}
