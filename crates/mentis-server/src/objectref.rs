//! `conversation/objectref.py`'s `refusal`: whether a new post may carry its object reference parts.
//! Asked where every post is written, before anything is, and refused in Python's words.
//!
//! Two halves, because reading an object runs the render engine and a write transaction must not:
//! [`wanted`] says which exact addresses the post's parts will ask the engine about (read before the
//! writer job, `front::post`, with `mentis_ops::object_reads::read_exact`), and [`refusal`] is the whole
//! rule, in the order Python asks it, over those readings and the record under the transaction. A
//! post whose parts were not read ahead forwards, nothing written.

use std::collections::HashMap;

use mentis_ops::object_reads::Reached;
use mentis_record::pyjson::Py;
use mentis_ops::rules;
use mentis_record::Id;

use crate::artifacts::{R, Rec, Stop, fwd, py_repr};
use crate::turns::CONTRIBUTION;

/// `objectref.PART`.
pub(crate) const PART: &str = "object";
/// `objectref.FIELDS`.
const FIELDS: [&str; 6] = ["type", "ref", "key", "exact", "text", "about"];
/// `objectref.ABOUT`: each field of the description and whether it is a number.
const ABOUT: [(&str, bool); 6] = [
    ("kind", false),
    ("title", false),
    ("home", false),
    ("home_name", false),
    ("number", true),
    ("by", false),
];
const TEXT_MAX: usize = 300;
const ABOUT_WORD_MAX: usize = 200;
const ABOUT_MAX: usize = 1200;
const KEY_MAX: usize = 300;

/// Whether a part is an object reference.
pub(crate) fn is_object(part: &Py) -> bool {
    part.is_dict() && part.get("type").and_then(Py::as_str) == Some(PART)
}

/// `str.strip()` leaves nothing.
fn blank(text: &str) -> bool {
    mentis_ops::python::strip(text).is_empty()
}

fn named<'a>(part: &'a Py, field: &str) -> Option<&'a str> {
    part.get(field).and_then(Py::as_str).filter(|v| !blank(v))
}

/// `json.dumps(text, ensure_ascii=False)`.
fn json_text(text: &str, out: &mut String) {
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
}

/// `len(json.dumps(about, ensure_ascii=False))`, of an `about` already known to hold only the fields,
/// each text or a whole number or null.
fn about_length(about: &[(String, Py)]) -> usize {
    let mut said = String::from("{");
    for (at, (key, value)) in about.iter().enumerate() {
        if at > 0 {
            said.push_str(", ");
        }
        json_text(key, &mut said);
        said.push_str(": ");
        match value {
            Py::None => said.push_str("null"),
            Py::Int(digits) => said.push_str(digits),
            Py::Str(text) => json_text(text, &mut said),
            _ => {}
        }
    }
    said.push('}');
    said.chars().count()
}

/// `_shape`: what is wrong with the part's shape, in words, or `None`.
fn shape(part: &Py) -> R<Option<String>> {
    let Py::Dict(fields) = part else {
        return fwd("an object part that isn't an object");
    };
    let mut extra: Vec<&str> = fields
        .iter()
        .map(|(name, _)| name.as_str())
        .filter(|name| !FIELDS.contains(name))
        .collect();
    extra.sort_unstable();
    if !extra.is_empty() {
        return Ok(Some(format!(
            "an object reference carries only {}; it also had {}",
            FIELDS.join(", "),
            extra.join(", ")
        )));
    }
    for field in ["ref", "key", "exact"] {
        if named(part, field).is_none() {
            return Ok(Some(format!("an object reference names its {field}")));
        }
    }
    if named(part, "key").is_some_and(|key| key.chars().count() > KEY_MAX) {
        return Ok(Some(format!("an object key is at most {KEY_MAX} characters")));
    }
    let Some(text) = named(part, "text") else {
        return Ok(Some(
            "an object reference says what the author sees (its text)".into(),
        ));
    };
    if text.chars().count() > TEXT_MAX {
        return Ok(Some(format!(
            "an object reference's text is at most {TEXT_MAX} characters"
        )));
    }
    let Some(Py::Dict(about)) = part.get("about") else {
        return Ok(Some(
            "an object reference describes what it names (about: kind, title, home, home_name, \
             number, by)"
                .into(),
        ));
    };
    for (key, value) in about {
        let Some((_, number)) = ABOUT.iter().find(|(name, _)| name == key) else {
            let names: Vec<&str> = ABOUT.iter().map(|(name, _)| *name).collect();
            return Ok(Some(format!(
                "an object reference's about holds only {}; not {}",
                names.join(", "),
                py_repr(&Py::str(key))?
            )));
        };
        match value {
            Py::None => continue,
            Py::Int(_) if *number => {}
            _ if *number => return Ok(Some(format!("about.{key} is a number"))),
            Py::Str(words) if words.chars().count() > ABOUT_WORD_MAX => {
                return Ok(Some(format!(
                    "about.{key} is at most {ABOUT_WORD_MAX} characters"
                )));
            }
            Py::Str(_) => {}
            _ => return Ok(Some(format!("about.{key} is words"))),
        }
    }
    if about_length(about) > ABOUT_MAX {
        return Ok(Some(format!(
            "an object reference's about is a caption, at most {ABOUT_MAX} characters, never a copy \
             of the object"
        )));
    }
    Ok(None)
}

/// `parse_address`, as far as a post needs it: the form and key of an address, or the words Python's
/// refusal of it says. A part in other digits is Python's own `int`, which this does not spell.
enum Parsed {
    Exact { version: String, key: String },
    Live,
    Bad(String),
    Odd,
}

fn parse(address: &str) -> R<Parsed> {
    if address.starts_with("exact:") {
        let bits: Vec<&str> = address.splitn(4, ':').collect();
        if let [_, version, part, key] = bits.as_slice()
            && !version.is_empty()
            && !key.is_empty()
        {
            if *part == "-" || (!part.is_empty() && part.bytes().all(|b| b.is_ascii_digit())) {
                return Ok(Parsed::Exact {
                    version: (*version).to_owned(),
                    key: (*key).to_owned(),
                });
            }
            if !part.is_ascii() {
                return Ok(Parsed::Odd);
            }
        }
    } else if address.starts_with("live:") {
        let bits: Vec<&str> = address.splitn(3, ':').collect();
        if let [_, root, key] = bits.as_slice()
            && !root.is_empty()
            && !key.is_empty()
        {
            let _ = key;
            return Ok(Parsed::Live);
        }
    }
    let shown = py_repr(&Py::str(address))?;
    Ok(Parsed::Bad(format!(
        "not an object address: {shown} -- an address is exact:<version>:<part>:<key> or \
         live:<root>:<key>"
    )))
}

/// The exact addresses the post's object parts will ask the engine about: those of a part whose shape
/// stands, whose address is an `exact:` one naming the part's own key.
pub fn wanted(parts: &[Py]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for part in parts.iter().filter(|p| is_object(p)) {
        if !matches!(shape(part), Ok(None)) {
            continue;
        }
        let (Some(exact), Some(key)) = (named(part, "exact"), named(part, "key")) else {
            continue;
        };
        if let Ok(Parsed::Exact { key: said, .. }) = parse(exact)
            && said == key
            && !out.iter().any(|seen| seen == exact)
        {
            out.push(exact.to_owned());
        }
    }
    out
}

/// What the engine said of each address in [`wanted`].
pub type Readings = HashMap<String, Reached>;

fn refused(at: usize, why: impl Into<String>, more: Vec<(&str, Py)>) -> Py {
    let mut body = vec![
        ("error".to_owned(), Py::Str(why.into())),
        ("field".to_owned(), Py::str("parts")),
        ("part".to_owned(), Py::int(at)),
    ];
    body.extend(more.into_iter().map(|(name, value)| (name.to_owned(), value)));
    Py::Dict(body)
}

/// `objectref.refusal(corpus, parts)`: why these parts may not be carried by a new post, or `None`.
pub(crate) fn refusal(
    rec: &mut Rec<'_, '_>,
    parts: &[Py],
    readings: Option<&Readings>,
) -> R<Option<Py>> {
    for (at, part) in parts.iter().enumerate() {
        if !is_object(part) {
            continue;
        }
        if let Some(why) = shape(part)? {
            return Ok(Some(refused(at, why, Vec::new())));
        }
        let (Some(reference), Some(key), Some(exact)) = (
            named(part, "ref"),
            named(part, "key"),
            named(part, "exact"),
        ) else {
            return fwd("an object part Python reads differently");
        };
        let Some(entry) = rec.entry(reference)? else {
            return Ok(Some(refused(
                at,
                format!("the record holds no post {reference}"),
                vec![("ref", Py::str(reference))],
            )));
        };
        if entry.def_name.as_deref() != Some(CONTRIBUTION) {
            return Ok(Some(refused(
                at,
                format!(
                    "{reference} is not a post; an object reference names the post the object is in"
                ),
                vec![("ref", Py::str(reference))],
            )));
        }
        if let Some(inert) = crate::versions::inert_refusal(rec, &[Some(reference)])? {
            let because = inert.get("error").and_then(Py::as_str).unwrap_or_default();
            return Ok(Some(refused(
                at,
                format!(
                    "an object reference names a post that was deleted, so it is not new \
                     provenance: {because}"
                ),
                vec![
                    ("ref", Py::str(reference)),
                    ("deletion", inert.get("deletion").cloned().unwrap_or(Py::None)),
                ],
            )));
        }
        let chain = {
            let mut scope = rec.scope();
            rules::history_of(&mut scope, &Id(reference.to_owned())).map_err(|error| {
                Stop::Write(mentis_record::write::WriteError::Refused {
                    detail: error.to_string(),
                })
            })?
        };
        if let Some(first) = chain.first()
            && first != reference
        {
            return Ok(Some(refused(
                at,
                format!(
                    "{reference} is a later version of the post {first}; an object reference \
                     names the post itself"
                ),
                vec![("ref", Py::str(reference)), ("post", Py::str(first.as_str()))],
            )));
        }
        let version = match parse(exact)? {
            Parsed::Odd => return fwd("an object address with a part in other digits"),
            Parsed::Bad(why) => {
                return Ok(Some(refused(at, why, vec![("exact", Py::str(exact))])));
            }
            Parsed::Live => {
                return Ok(Some(refused(
                    at,
                    "an object reference pins the version the author saw: its exact is an exact: \
                     address",
                    vec![("exact", Py::str(exact))],
                )));
            }
            Parsed::Exact { version, key: said } => {
                if said != key {
                    return Ok(Some(refused(
                        at,
                        format!(
                            "the exact address names the object {}, not {}",
                            py_repr(&Py::str(said))?,
                            py_repr(&Py::str(key))?
                        ),
                        vec![("exact", Py::str(exact))],
                    )));
                }
                version
            }
        };
        let Some(read) = readings.and_then(|all| all.get(exact)) else {
            return fwd("an object reference whose address was not read ahead");
        };
        match read {
            Reached::Unresolved(payload) => {
                let why = match payload.get("why") {
                    Some(Py::Str(why)) => why.clone(),
                    _ => return fwd("an unresolved object with no words"),
                };
                return Ok(Some(refused(
                    at,
                    format!("that object does not resolve: {why}"),
                    vec![("exact", Py::str(exact))],
                )));
            }
            Reached::Bad(why) => {
                return Ok(Some(refused(at, why.clone(), vec![("exact", Py::str(exact))])));
            }
            Reached::Read(seen) => {
                let Some(Py::Str(post)) = seen.get("post") else {
                    return fwd("an object reading with no post");
                };
                if post != reference {
                    return Ok(Some(refused(
                        at,
                        format!("{version} is a version of the post {post}, not of {reference}"),
                        vec![("exact", Py::str(exact))],
                    )));
                }
            }
        }
    }
    Ok(None)
}
