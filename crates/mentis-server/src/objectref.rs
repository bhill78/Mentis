//! `conversation/objectref.py`'s `refusal`: whether a new post may carry its object reference parts.
//! Asked where every post is written, before anything is, and refused in Python's words.
//!
//! Two halves, because reading an object runs the render engine and a write transaction must not:
//! [`wanted`] says which exact addresses the post's parts will ask the engine about (read before the
//! writer job, `front::post`, with `mentis_ops::object_reads::read_exact`), and [`refusal`] is the whole
//! rule, in the order Python asks it, over those readings and the record under the transaction. A
//! post whose parts were not read ahead forwards, nothing written.
//!
//! And `for_request` and `context_lines`: what a run of work whose asking Turn references an object
//! is given (the owner's decision, 2026-10-28) -- that one object, read at `exact`, one hop. The same
//! two halves: [`prepare`] reads the record in a read scope and then the engine with no scope held,
//! before dispatch's admission job and the door's artifact job, which decide reach over its readings
//! (`artifacts::object_referenced_by_request`).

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

// -- what an addressed agent is given (`for_request`) -------------------------------------------
//
// Three steps, because reading an object runs the render engine and no job may: what the record
// says of the asking Turns ([`asking`], in a read scope or a job), what the engine says of the
// addresses they name ([`read_ahead`], [`for_request`], outside any), and what the run is told and
// offered ([`context_lines`]; `artifacts::object_referenced_by_request` over the same readings,
// inside the job that decides reach).

/// `objectref.SOURCE_MAX`: the most of one object's Markdown a run is given, in characters.
const SOURCE_MAX: usize = 20_000;
/// `objectref._HELD_KINDS`.
const HELD_KINDS: [&str; 2] = ["media", "figure"];

/// One object part of a Turn that asked for the work, as the record says it.
#[derive(Clone, Debug)]
pub struct Asking {
    pub turn: String,
    pub at: usize,
    pub part: Py,
    /// `_by(corpus, cv, ref)`: who the referenced post is attributed to, by alias.
    pub by: Py,
}

/// What the engine is asked through: the server's Window and record.
pub struct Engine<'a> {
    pub window: &'a mentis_ops::window::Window,
    pub record: &'a dyn mentis_record::RecordReader,
    pub class: mentis_record::ReadClass,
}

/// What a run is given of its request's object references: each read for it (`for_request`), and
/// what the engine said of every exact address on its asking Turns and their lineage, for reach.
#[derive(Clone, Debug, Default)]
pub struct Prepared {
    pub refs: Vec<Py>,
    pub readings: Readings,
}

/// The exact address an object part asks the engine about, where its shape stands.
pub(crate) fn readable(part: &Py) -> R<Option<String>> {
    if !is_object(part) || shape(part)?.is_some() {
        return Ok(None);
    }
    Ok(named(part, "exact").map(str::to_owned))
}

/// `f"{value}"`.
fn said(value: Option<&Py>) -> R<String> {
    match value {
        None => Ok("None".to_owned()),
        Some(Py::Str(text)) => Ok(text.clone()),
        Some(other) => py_repr(other),
    }
}

fn got(value: &Py, name: &str) -> Py {
    value.get(name).cloned().unwrap_or(Py::None)
}

/// `objectref.live_of(part)`.
fn live_of(part: &Py) -> R<String> {
    Ok(format!(
        "live:{}:{}",
        said(part.get("ref"))?,
        said(part.get("key"))?
    ))
}

/// The asking Turns' object parts (`for_request`'s loop), with who each names post is by.
pub(crate) fn asking(rec: &mut Rec<'_, '_>, expectation: &str) -> R<Vec<Asking>> {
    let mut out = Vec::new();
    for turn in crate::artifacts::asking_turns(rec, expectation)? {
        for (at, part) in rec.parts_of(&turn)?.into_iter().enumerate() {
            if !is_object(&part) {
                continue;
            }
            // `_by` is read only once the object resolves; reading it for every well-formed part
            // reads nothing that could change what is said.
            let mut by = Py::None;
            if shape(&part)?.is_none()
                && let Some(reference) = named(&part, "ref")
                && let Some(entry) = rec.entry(reference)?
                && let Some(who) = entry.attributed_to.filter(|who| !who.is_empty())
            {
                by = Py::Str(crate::contribute::alias(rec, &who)?);
            }
            out.push(Asking {
                turn: turn.clone(),
                at,
                part,
                by,
            });
        }
    }
    Ok(out)
}

/// What the engine says of each address, each read on its own (`one_object(corpus, address)`).
pub fn read_ahead(engine: &Engine<'_>, addresses: &[String]) -> Result<Readings, mentis_ops::OpError> {
    let mut out = Readings::new();
    for address in addresses {
        if !out.contains_key(address) {
            let reached = mentis_ops::object_reads::read_address(
                engine.window,
                engine.record,
                engine.class,
                address,
                "json",
            )?;
            out.insert(address.clone(), reached);
        }
    }
    Ok(out)
}

/// The words an address that does not resolve is said with.
fn why_not(reached: &Reached) -> Py {
    match reached {
        Reached::Unresolved(payload) => got(payload, "why"),
        Reached::Bad(why) => Py::str(why.as_str()),
        Reached::Read(_) => Py::None,
    }
}

/// `objectref._one(..., content=True)`: one object part of an asking Turn, read for its run.
fn one(
    engine: &Engine<'_>,
    asking: &Asking,
    readings: &mut Readings,
) -> Result<Py, mentis_ops::OpError> {
    let says = |e: Stop| mentis_ops::OpError::NotOwned {
        why: match e {
            Stop::Forward(why) => why.to_owned(),
            Stop::Write(error) => error.to_string(),
        },
    };
    let part = &asking.part;
    let about = match part.get("about") {
        Some(about @ Py::Dict(_)) => about.clone(),
        _ => Py::Dict(Vec::new()),
    };
    let mut out = mentis_record::pyjson::dict([
        ("turn", Py::str(&asking.turn)),
        ("part", Py::int(asking.at)),
        ("ref", got(part, "ref")),
        ("key", got(part, "key")),
        ("exact", got(part, "exact")),
        ("live", Py::Str(live_of(part).map_err(says)?)),
        ("text", got(part, "text")),
        ("about", about),
    ]);
    if let Some(why) = shape(part).map_err(says)? {
        out.set("resolves", Py::Bool(false));
        out.set("why", Py::Str(format!("the reference is malformed: {why}")));
        return Ok(out);
    }
    let exact = named(part, "exact").unwrap_or_default().to_owned();
    let reference = named(part, "ref").unwrap_or_default().to_owned();
    if !readings.contains_key(&exact) {
        let read = read_ahead(engine, std::slice::from_ref(&exact))?;
        readings.extend(read);
    }
    let seen = match readings.get(&exact) {
        Some(Reached::Read(seen)) => seen.clone(),
        Some(other) => {
            out.set("resolves", Py::Bool(false));
            out.set("why", why_not(other));
            return Ok(out);
        }
        None => {
            return Err(mentis_ops::OpError::NotOwned {
                why: "an address read ahead and lost".into(),
            });
        }
    };
    let post = said(seen.get("post")).map_err(says)?;
    if post != reference {
        out.set("resolves", Py::Bool(false));
        out.set(
            "why",
            Py::Str(format!(
                "its exact address is a version of {post}, not of {reference}"
            )),
        );
        return Ok(out);
    }
    for name in ["version", "current", "home", "home_name", "number"] {
        out.set(name, got(&seen, name));
    }
    out.set("by", asking.by.clone());
    if !seen.get("extracted").is_some_and(Py::truthy) {
        out.set("resolves", Py::None);
        out.set("why", got(&seen, "why_not"));
        return Ok(out);
    }
    let object = got(&seen, "object");
    out.set("resolves", Py::Bool(true));
    for name in ["kind", "type", "title"] {
        out.set(name, got(&object, name));
    }
    // THE LIVE ADDRESS IS FOR NAVIGATION: whether it still names an object now.
    if !seen.get("current").is_some_and(Py::truthy) {
        let live = live_of(part).map_err(says)?;
        match mentis_ops::object_reads::read_address(
            engine.window,
            engine.record,
            engine.class,
            &live,
            "json",
        )? {
            Reached::Read(now) => out.set(
                "live_resolves",
                if now.get("extracted").is_some_and(Py::truthy) {
                    Py::Bool(true)
                } else {
                    Py::None
                },
            ),
            other => {
                out.set("live_resolves", Py::Bool(false));
                out.set("live_why", why_not(&other));
            }
        }
    }
    let kind = object.get("kind").and_then(Py::as_str);
    let held = object.get("ref").filter(|r| r.truthy());
    if let (Some(r), Some(kind)) = (held, kind)
        && HELD_KINDS.contains(&kind)
    {
        out.set("artifact", r.clone());
    } else if object
        .get("formats")
        .and_then(|forms| match forms {
            Py::List(forms) => Some(forms.iter().any(|f| f.as_str() == Some("md"))),
            _ => None,
        })
        .unwrap_or(false)
    {
        // Python's read of the source raises where this one is refused; the run is then told the
        // object without its source rather than not started.
        match mentis_ops::object_reads::read_address(
            engine.window,
            engine.record,
            engine.class,
            &exact,
            "md",
        )? {
            Reached::Read(md) => {
                let md = match md.get("content") {
                    Some(Py::Str(text)) => text.clone(),
                    _ => String::new(),
                };
                let count = md.chars().count();
                let cut: String = md.chars().take(SOURCE_MAX).collect();
                out.set("source", Py::Str(cut));
                out.set("cut", Py::Bool(count > SOURCE_MAX));
            }
            other => eprintln!(
                "the source of the object {exact} was not read for its run: {}",
                said(Some(&why_not(&other))).unwrap_or_default()
            ),
        }
    }
    Ok(out)
}

/// `objectref.for_request(corpus, cv, expectation)`: each asking Turn's object reference, read at
/// its `exact` version for the run. One hop, and only the object named.
pub fn for_request(
    engine: &Engine<'_>,
    asking: &[Asking],
    readings: &mut Readings,
) -> Result<Vec<Py>, mentis_ops::OpError> {
    asking.iter().map(|a| one(engine, a, readings)).collect()
}

/// What a run of `expectation` is given of the object references its request carries, read here:
/// the record in one read scope, then the engine with no scope held. `Err` says why it was not read.
pub fn prepare(
    engine: &Engine<'_>,
    root: &std::path::Path,
    expectation: &str,
) -> Result<Prepared, String> {
    let (asked, addresses) = {
        let mut scope = engine
            .record
            .read_scope(engine.class)
            .map_err(|error| format!("the record could not be read: {error}"))?;
        let mut rec = Rec::reading(scope.as_mut(), root);
        let read = asking(&mut rec, expectation).and_then(|asked| {
            Ok((asked, crate::artifacts::object_addresses(&mut rec, expectation)?))
        });
        match read {
            Ok(read) => read,
            Err(Stop::Forward(why)) => return Err(why.to_owned()),
            Err(Stop::Write(error)) => return Err(error.to_string()),
        }
    };
    if addresses.is_empty() && asked.is_empty() {
        return Ok(Prepared::default());
    }
    let mut readings = read_ahead(engine, &addresses).map_err(|error| error.to_string())?;
    let refs = for_request(engine, &asked, &mut readings).map_err(|error| error.to_string())?;
    Ok(Prepared { refs, readings })
}

/// The held artifact a part names, as the engine read it ahead (`_one`'s `artifact` where it
/// resolves). A part whose address was not read ahead forwards.
pub(crate) fn held_artifact(readings: Option<&Readings>, part: &Py) -> R<Option<String>> {
    let Some(exact) = readable(part)? else {
        return Ok(None);
    };
    let Some(reached) = readings.and_then(|all| all.get(&exact)) else {
        return fwd("an object reference on an asking Turn whose address was not read ahead");
    };
    let Reached::Read(seen) = reached else {
        return Ok(None);
    };
    if seen.get("post").and_then(Py::as_str) != named(part, "ref") {
        return Ok(None);
    }
    if !seen.get("extracted").is_some_and(Py::truthy) {
        return Ok(None);
    }
    let object = got(seen, "object");
    let kind = object.get("kind").and_then(Py::as_str);
    match object.get("ref").filter(|r| r.truthy()) {
        Some(Py::Str(r)) if kind.is_some_and(|k| HELD_KINDS.contains(&k)) => Ok(Some(r.clone())),
        Some(Py::Str(_)) | None => Ok(None),
        Some(_) => fwd("an object's artifact that isn't text"),
    }
}

/// `x or y`.
fn or<'a>(first: Option<&'a Py>, then: Option<&'a Py>) -> Option<&'a Py> {
    match first {
        Some(value) if value.truthy() => Some(value),
        _ => then,
    }
}

/// `objectref._where_words(c)`.
fn where_words(c: &Py) -> R<String> {
    let empty = Py::Dict(Vec::new());
    let about = or(c.get("about"), None).unwrap_or(&empty);
    let home = match or(c.get("home_name"), about.get("home_name")) {
        Some(value) if value.truthy() => said(Some(value))?,
        _ => "its conversation".to_owned(),
    };
    let number = match c.get("number") {
        Some(found) => Some(found),
        None => about.get("number"),
    };
    let by = or(c.get("by"), about.get("by")).filter(|by| by.truthy());
    let mut out = format!("from {home}");
    if let Some(number) = number.filter(|n| !matches!(n, Py::None)) {
        out.push_str(&format!(" #{}", said(Some(number))?));
    }
    if let Some(by) = by {
        out.push_str(&format!(" by {}", said(Some(by))?));
    }
    Ok(out)
}

/// `objectref.context_lines(refs, offered)`: what a run is told about the objects its request
/// references, or nothing.
pub(crate) fn context_lines(refs: &[Py], offered: &[String]) -> R<String> {
    if refs.is_empty() {
        return Ok(String::new());
    }
    let mut lines: Vec<String> = vec![
        String::new(),
        String::new(),
        "---".to_owned(),
        "OBJECTS THIS REQUEST REFERENCES. Each is one object inside another post, given as the \
         author selected it (its exact address); nothing else from that post is given. Its live \
         address names the object in the post's current version, for navigation."
            .to_owned(),
    ];
    let empty = Py::Dict(Vec::new());
    for c in refs {
        let about = or(c.get("about"), None).unwrap_or(&empty);
        let title = or(
            c.get("title"),
            or(about.get("title"), or(c.get("text"), c.get("key"))),
        );
        let kind = match or(c.get("type"), about.get("kind")) {
            Some(kind) if kind.truthy() => said(Some(kind))?,
            _ => "object".to_owned(),
        };
        let head = format!("- {} ({kind}) {}", said(title)?, where_words(c)?);
        let mut ids = format!(
            "  exact: {}  live: {}",
            said(c.get("exact"))?,
            said(c.get("live"))?
        );
        match c.get("resolves") {
            Some(Py::Bool(false)) => {
                lines.extend([
                    head,
                    ids,
                    format!(
                        "  NOT AVAILABLE: {}. Nothing was substituted for it.",
                        said(c.get("why"))?
                    ),
                ]);
                continue;
            }
            None | Some(Py::None) => {
                lines.extend([
                    head,
                    ids,
                    format!(
                        "  Its content could not be read here: {}.",
                        said(c.get("why"))?
                    ),
                ]);
                continue;
            }
            _ => {}
        }
        if matches!(c.get("live_resolves"), Some(Py::Bool(false))) {
            ids.push_str(&format!(
                "  (live no longer resolves: {})",
                said(c.get("live_why"))?
            ));
        } else if !c.get("current").map_or(true, Py::truthy) {
            ids.push_str("  (the post has been edited since; live is its current one)");
        }
        lines.extend([head, ids]);
        let artifact = c.get("artifact").filter(|a| a.truthy());
        let source = c.get("source").filter(|s| !matches!(s, Py::None));
        if let Some(artifact) = artifact {
            let r = said(Some(artifact))?;
            if offered.contains(&r) {
                lines.push(format!(
                    "  It is the held artifact {r}, offered below with the artifacts you may read."
                ));
            } else {
                lines.push(format!(
                    "  It is the artifact {r}, which is not offered to this run: Mentis does not \
                     hold its bytes now, or this run may not read it."
                ));
            }
        } else if let Some(source) = source {
            let cut = if c.get("cut").is_some_and(Py::truthy) {
                format!(" (the first {SOURCE_MAX} characters)")
            } else {
                String::new()
            };
            lines.push(format!("  Its source, as written in that version{cut}:"));
            lines.push("  ~~~~".to_owned());
            for line in said(Some(source))?.split('\n') {
                lines.push(format!("  {line}"));
            }
            lines.push("  ~~~~".to_owned());
        }
    }
    Ok(lines.join("\n"))
}

/// What the engine says of every object address on the asking Turns of `expectation` and its
/// lineage, for reach alone (`available`): the record in one read scope, then the engine with no
/// scope held. Nothing named: empty readings, and nothing read.
pub fn read_reach(
    engine: &Engine<'_>,
    root: &std::path::Path,
    expectation: &str,
) -> Result<Readings, String> {
    let addresses = {
        let mut scope = engine
            .record
            .read_scope(engine.class)
            .map_err(|error| format!("the record could not be read: {error}"))?;
        let mut rec = Rec::reading(scope.as_mut(), root);
        match crate::artifacts::object_addresses(&mut rec, expectation) {
            Ok(addresses) => addresses,
            Err(Stop::Forward(why)) => return Err(why.to_owned()),
            Err(Stop::Write(error)) => return Err(error.to_string()),
        }
    };
    read_ahead(engine, &addresses).map_err(|error| error.to_string())
}

/// The request a run's `execution-started` act was recorded under (its `caused_by`), read outside
/// any job, so what [`read_reach`] reads ahead for it is the request that run carries. `None`:
/// no such act, or one under no request.
pub fn request_of_run(
    engine: &Engine<'_>,
    root: &std::path::Path,
    run: &str,
) -> Result<Option<String>, String> {
    let mut scope = engine
        .record
        .read_scope(engine.class)
        .map_err(|error| format!("the record could not be read: {error}"))?;
    let mut rec = Rec::reading(scope.as_mut(), root);
    match rec.act(Some(run)) {
        Ok(act) => Ok(act
            .filter(|act| act.is("execution-started"))
            .and_then(|act| act.caused_by)
            .filter(|request| !request.is_empty())),
        Err(Stop::Forward(why)) => Err(why.to_owned()),
        Err(Stop::Write(error)) => Err(error.to_string()),
    }
}

/// What a run of `expectation` is given of the objects its request references, every part of it,
/// as dispatch reads it (the oracle's door): each reference read for the run, why each artifact is
/// offered (`available`), and the note the run is told.
#[derive(Clone, Debug)]
pub struct Told {
    pub refs: Vec<serde_json::Value>,
    pub why: Vec<serde_json::Value>,
    pub lines: String,
}

/// [`Told`], read as dispatch reads it: [`prepare`] with no job, then one job over its readings.
pub fn told(
    writer: &mentis_record::write::Writer,
    engine: &Engine<'_>,
    root: &std::path::Path,
    expectation: &str,
) -> Result<Told, String> {
    let prepared = prepare(engine, root, expectation)?;
    let json = |value: &Py| {
        serde_json::from_str::<serde_json::Value>(&value.dumps())
            .map_err(|error| format!("a reference this can't spell as JSON: {error}"))
    };
    let refs = prepared.refs.iter().map(json).collect::<Result<Vec<_>, _>>()?;
    let (root, expectation) = (root.to_path_buf(), expectation.to_owned());
    writer
        .run(move |tx| {
            let mut rec = Rec::new(tx, &root);
            rec.objects = Some(prepared.readings.clone());
            let read = crate::artifacts::available_why(&mut rec, &expectation).and_then(|why| {
                let offered: Vec<String> = why
                    .iter()
                    .filter_map(|w| w.get("ref").and_then(Py::as_str).map(str::to_owned))
                    .collect();
                Ok((why, context_lines(&prepared.refs, &offered)?))
            });
            match read {
                Ok(read) => Ok(Ok(read)),
                Err(Stop::Forward(why)) => Ok(Err(why.to_owned())),
                Err(Stop::Write(error)) => Err(error),
            }
        })
        .map_err(|error| format!("what the run is given could not be read: {error}"))?
        .and_then(|(why, lines)| {
            Ok(Told {
                refs,
                why: why.iter().map(json).collect::<Result<Vec<_>, _>>()?,
                lines,
            })
        })
}
