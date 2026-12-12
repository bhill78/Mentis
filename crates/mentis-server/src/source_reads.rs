//! The Source worker reads as the agent door answers them: what `_result` (`worker.py:5189`)
//! returns for the five Source reads, as the bytes of `json.dumps(value, default=str)`. **Equal
//! bytes or forward:** a forward is always correct and only slower. The oracle is
//! `mentis.sources.reading` (`collections`, `objects`, `history`, `links`, `read`),
//! `mentis.sources.search`, and `worker.py`'s `_text`/`_count` argument checks.
//!
//! The same rule as `worker_reads`: a read under pressure is never forwarded
//! ([`crate::pressure`]); `NotOwned` forwards (compatibility) and so does a record Rust can't read
//! (`Record`, availability). Refusals are answers, said in-band exactly as Python's `except
//! Refused` says them: `{"refused": True, "why_not": ..., "asked": name}`.
//!
//! Answers are built from the record's OWN JSON, carried as [`Stored`] text and re-dumped by
//! [`python_text`]: nothing floats through serde's number formatting on the way.
//!
//! Where Python's arithmetic on a stored value would raise (a truthy `native` that is no object,
//! a non-string `collection`), the door forwards: Python's answer to that request is an exception,
//! and an exception is Python's to make.
//!
//! `sources` never takes a `prefix`: `_result` does not read one, so `objects`' prefix branch is
//! unreachable from the agent door and stays Python's only through the facade's other callers.

use std::cell::Cell;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use mentis_ops::find::{self as finding, FindAsk, Rows};
use mentis_ops::pyjson::Py;
use mentis_ops::python;
use mentis_ops::stored::{Object, Stored};
use mentis_ops::window::Window;
use mentis_record::pyunicode;
use mentis_record::{Flow, Param, ReadClass, ReadScope, RecordError, RecordReader};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use unicode_normalization::UnicodeNormalization;

use crate::worker_reads::{Read, python_text};

mod cite;
mod compare;
mod folded;
mod folders;
mod links;
mod overview;
mod owner;
mod provenance;
mod read;
mod rendered;
mod search;
mod structured;

pub use overview::{DESCRIPTORS, Live, collection_list, collection_row, connector_names, run_said};
pub use owner::{OwnerRead, owner};

pub(crate) use provenance::{Provenance, provenance};

/// What this door may answer. Anything else forwards.
pub const MOVED: [&str; 5] = [
    "sources",
    "source_history",
    "source_links",
    "read_source",
    "search_sources",
];

/// `reading.LIST`: a bounded listing, like every other worker read.
const LIST: i128 = 200;

/// `worker.py:120`. The `allow` refusal lists them `sorted`, so they are kept sorted here.
const SOURCE_STATES: [&str; 2] = ["absent", "present"];

// The record reads. Every one is restricted by an index (`tests/door_query_plans.rs` plans them):
// the two act families through `idx_operational_act`, one source's Admissions through
// `idx_entry_admission_source`.
const DECLARATIONS: &str = "SELECT id, detail, at FROM operational INDEXED BY idx_operational_act \
    WHERE act = 'source-collection-declared' ORDER BY seq";
const REVISIONS: &str = "SELECT id, detail FROM operational INDEXED BY idx_operational_act \
    WHERE act = 'source-scope-revised' AND json_extract(detail, '$.collection') = ?1 ORDER BY seq";
const ADMISSIONS: &str = "SELECT id, body FROM entry INDEXED BY idx_entry_admission_source \
    WHERE family = 'admission' AND def_name = 'admission' \
    AND json_extract(body, '$.source') = ?1 ORDER BY seq";

/// Every statement this door runs, for `tests/door_query_plans.rs`.
pub const STATEMENTS: [&str; 11] = [
    DECLARATIONS,
    REVISIONS,
    ADMISSIONS,
    links::SWEEPS,
    read::STATEMENTS[0],
    read::STATEMENTS[1],
    search::STATEMENTS[0],
    provenance::STATEMENTS[0],
    provenance::STATEMENTS[1],
    overview::STATEMENTS[0],
    overview::STATEMENTS[1],
];

/// Why this door doesn't answer: Python answers one, and nothing has been said.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Forward {
    /// A case or a value this door can't say exactly as Python would.
    Case,
    /// The record could not be read for it.
    Unreadable,
    /// Too busy or too slow, after the lane's patience.
    Pressure,
    /// Python's `Refused`, with its words: an answer, said in the voice of whoever asked
    /// ([`spoken`] for the agent door, [`owner`] for the owner's routes).
    Refused(String),
}

impl From<RecordError> for Forward {
    fn from(error: RecordError) -> Forward {
        match error {
            RecordError::Busy { .. } | RecordError::ScopeExpired => Forward::Pressure,
            RecordError::Sqlite { ref detail }
                if detail.contains("database is locked")
                    || detail.contains("database table is locked") =>
            {
                Forward::Pressure
            }
            _ => Forward::Unreadable,
        }
    }
}

type Answered = Result<Vec<u8>, Forward>;

thread_local! {
    /// Whose read this is: an agent's through the door, or the owner's page ([`owner`]).
    static CLASS: Cell<ReadClass> = const { Cell::new(ReadClass::Agent) };
}

/// The read class every scope this module opens is asked under.
fn class() -> ReadClass {
    CLASS.with(Cell::get)
}

/// Runs `work` with its scopes opened under `asked`, and puts the class back after.
fn reading_as<T>(asked: ReadClass, work: impl FnOnce() -> T) -> T {
    struct Back(ReadClass);
    impl Drop for Back {
        fn drop(&mut self) {
            CLASS.with(|class| class.set(self.0));
        }
    }
    let _back = Back(CLASS.with(|class| class.replace(asked)));
    work()
}

/// One Source read as the agent door asks it. `args` is `payload["args"]`, or empty. Runs under
/// [`ReadClass::Agent`], patiently (`crate::pressure`). Blocking.
pub fn read(
    op: &str,
    args: &Map<String, Value>,
    record: &dyn RecordReader,
    window: &Window,
) -> Read {
    let answered = crate::pressure::patiently_while(
        crate::pressure::patience(),
        || match op {
            "sources" => sources(args, record),
            "source_history" => source_history(args, record),
            "source_links" => links::source_links(args, record),
            "read_source" => read::read_source(args, record, window.root()),
            "search_sources" => search::search_sources(args, record, window.root(), search::BUDGET),
            _ => Err(Forward::Case),
        },
        |answered| matches!(answered, Err(Forward::Pressure)),
    );
    spoken(op, answered)
}

/// `search_sources` over slices of at most `budget` bytes, for the parity test: the agent door
/// always asks for [`read`]'s own bound.
pub fn search_within(
    args: &Map<String, Value>,
    record: &dyn RecordReader,
    window: &Window,
    budget: u64,
) -> Read {
    spoken("search_sources", search::search_sources(args, record, window.root(), budget))
}

/// Signs continuations with a given key, before this process has signed one: for the parity test.
pub fn sign_searches_with(key: [u8; 32]) -> bool {
    search::set_key(key)
}

/// This build's folding over the given ranges of characters: one digest of each folded form,
/// alone and after a letter, and the characters that join the one before them. For the parity
/// test.
pub fn folds_as(ranges: &[(u32, u32)]) -> (String, Vec<u32>) {
    folded::table(ranges)
}

/// The `pdf-text` identity a search looks for before any host has answered.
pub fn pinned_pdf_identity() -> String {
    search::current_pdf()
}

fn spoken(asked: &str, answered: Answered) -> Read {
    match answered {
        Ok(body) => Read::Body(body),
        Err(Forward::Refused(why)) => match worker_refusal(asked, &why) {
            Ok(body) => Read::Body(body),
            Err(_) => Read::NotOwned,
        },
        Err(Forward::Case) => Read::NotOwned,
        Err(Forward::Unreadable) => Read::Unavailable,
        Err(Forward::Pressure) => Read::Busy,
    }
}

// -- what a request may hold ----------------------------------------------------------------------

/// Why an argument check stopped: its refusal words (an answer), or a forward.
enum Stop {
    Say(String),
    Forward,
}

impl From<Stop> for Forward {
    fn from(stop: Stop) -> Forward {
        match stop {
            Stop::Say(_) | Stop::Forward => Forward::Case,
        }
    }
}

/// Python's type name for a JSON value, as `type(got).__name__` says it in a refusal. An integer
/// past serde's exact range is ambiguous -- Python reads it as an unbounded `int` -- and forwards.
fn type_name(value: &Value) -> Result<&'static str, Stop> {
    match value {
        Value::Null => Ok("NoneType"),
        Value::Bool(_) => Ok("bool"),
        Value::Number(number) => {
            if number.is_i64() || number.is_u64() {
                Ok("int")
            } else if let Some(float) = number.as_f64() {
                // A float literal is Python's `float`. Past the exact range an integral f64 may
                // have been digits Python read as an `int`: Python's to say.
                if float.fract() == 0.0 && float.abs() > 9_007_199_254_740_992.0 {
                    Err(Stop::Forward)
                } else {
                    Ok("float")
                }
            } else {
                Err(Stop::Forward)
            }
        }
        Value::String(_) => Ok("str"),
        Value::Array(_) => Ok("list"),
        Value::Object(_) => Ok("dict"),
    }
}

/// `repr(text)`, on Python's Unicode (15.0): printable characters as they are, the rest escaped.
fn repr(text: &str) -> String {
    let quote = if text.contains('\'') && !text.contains('"') {
        '"'
    } else {
        '\''
    };
    let mut out = String::with_capacity(text.len() + 2);
    out.push(quote);
    for c in text.chars() {
        match c {
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            c if c == '\\' || c == quote => {
                out.push('\\');
                out.push(c);
            }
            c if pyunicode::isprintable(c) => out.push(c),
            c => {
                let point = u32::from(c);
                out.push_str(&match point {
                    0..=0xff => format!("\\x{point:02x}"),
                    0x100..=0xffff => format!("\\u{point:04x}"),
                    _ => format!("\\U{point:08x}"),
                });
            }
        }
    }
    out.push(quote);
    out
}

/// `worker.py`'s `_text`: stripped text, or nothing for absent, null and blank. `allow` is given
/// already `sorted`, as the refusal lists it.
fn text_arg(
    op: &str,
    args: &Map<String, Value>,
    key: &str,
    required: bool,
    allow: Option<&[&str]>,
) -> Result<Option<String>, Stop> {
    let got = args.get(key);
    let blank = match got {
        None | Some(Value::Null) => true,
        Some(Value::String(text)) => python::strip(text).is_empty(),
        Some(other) => {
            return Err(Stop::Say(format!(
                "{op}'s {} is text, not {}",
                repr(key),
                type_name(other)?
            )));
        }
    };
    if blank {
        return if required {
            Err(Stop::Say(format!(
                "{op} needs {}: name the collection and the path inside it, as `sources` \
                 reports them",
                repr(key)
            )))
        } else {
            Ok(None)
        };
    }
    let Some(Value::String(text)) = got else {
        return Err(Stop::Forward);
    };
    let text = python::strip(text).to_owned();
    if let Some(allow) = allow
        && !allow.contains(&text.as_str())
    {
        let shown = allow
            .iter()
            .map(|one| repr(one))
            .collect::<Vec<_>>()
            .join(", ");
        return Err(Stop::Say(format!(
            "{op}'s {} is one of [{shown}], not {}",
            repr(key),
            repr(&text)
        )));
    }
    Ok(Some(text))
}

/// `worker.py`'s `_count`: a whole, non-negative number; 0 for absent, null and "". Past 38
/// digits Python's `int` is exact where `i128` saturates, and only a negative would show the
/// digits in an answer -- Python's to say.
fn count_arg(op: &str, args: &Map<String, Value>, key: &str) -> Result<i128, Stop> {
    let named = || repr(key);
    let got = match args.get(key) {
        None | Some(Value::Null) => return Ok(0),
        Some(Value::String(text)) if text.is_empty() => return Ok(0),
        Some(got) => got,
    };
    let value: i128 = match got {
        Value::Bool(_) => {
            return Err(Stop::Say(format!(
                "{op}'s {} is a whole number, not bool",
                named()
            )));
        }
        Value::Number(number) => match number.as_i64().map(i128::from) {
            Some(value) => value,
            None => match number.as_u64() {
                Some(value) => i128::from(value),
                // A float, or an integer past serde's exact range (Python's unbounded int).
                None if type_name(got)? == "float" => {
                    return Err(Stop::Say(format!(
                        "{op}'s {} is a whole number, not float",
                        named()
                    )));
                }
                None => return Err(Stop::Forward),
            },
        },
        Value::String(text) => match python::int(text) {
            python::PythonInt::Value(value) => {
                if text.bytes().filter(|b| b.is_ascii_digit()).count() > 38 {
                    return Err(Stop::Forward);
                }
                value
            }
            python::PythonInt::NotInt => {
                return Err(Stop::Say(format!(
                    "{op}'s {} is a whole number, not {}",
                    named(),
                    repr(text)
                )));
            }
            python::PythonInt::Unsure => return Err(Stop::Forward),
        },
        other => {
            return Err(Stop::Say(format!(
                "{op}'s {} is a whole number, not {}",
                named(),
                type_name(other)?
            )));
        }
    };
    if value < 0 {
        return Err(Stop::Say(format!(
            "{op}'s {} cannot be negative ({value})",
            named()
        )));
    }
    Ok(value)
}

/// A refusal: `raise Refused(why)`, said by whoever asked ([`spoken`], [`owner`]).
fn refused(why: &str) -> Answered {
    Err(Forward::Refused(why.to_owned()))
}

/// A refusal, as `worker.py:5226` answers one.
fn worker_refusal(asked: &str, why: &str) -> Answered {
    let mut out = Dict::new();
    out.put("refused", Stored::of(&true));
    out.say("why_not", why);
    out.say("asked", asked);
    out.finish()
}

// -- the record, as raw JSON ----------------------------------------------------------------------

/// `bool(value)` where Python's truthiness decides; `None` where the value can't be read here and
/// Python's answer would turn on it.
fn truthy(value: Option<&Stored>) -> Result<bool, Forward> {
    match value {
        None => Ok(false),
        Some(value) => value.truthy().ok_or(Forward::Case),
    }
}

/// A declaration act's id and detail, kept raw.
struct Declaration {
    /// The act's id: the facade's `declaration` field.
    id: String,
    detail: Object,
    /// The act's `at`, as `declarations` puts it on the dict.
    at: Option<f64>,
}

impl Declaration {
    /// `d[key]`: present, whatever it is. Absent is Python's `KeyError`, which propagates.
    fn held(&self, key: &str) -> Result<&Stored, Forward> {
        self.detail.get(key).ok_or(Forward::Case)
    }

    /// `d[key]` where this door needs the text: anything else is Python's to say.
    fn text(&self, key: &str) -> Result<String, Forward> {
        match self.held(key)?.string() {
            Ok(Some(text)) => Ok(text),
            // A non-string: Python's `f"{connector}:{collection}"` would `str()` it, which this
            // door doesn't imitate. An unreadable string: Python compares fine.
            _ => Err(Forward::Case),
        }
    }
}

fn text_column(row: &dyn mentis_record::Row, column: usize) -> Result<Option<String>, RecordError> {
    Ok(row.value(column)?.text().map(str::to_owned))
}

/// `mentis.sources.declarations`: the acts whose detail names a collection and a connector.
/// An unreadable collection or connector is truthy to Python: the row is in, and its answer turns
/// on a value this door can't read, so the read forwards.
fn declarations(scope: &mut dyn ReadScope) -> Result<Vec<Declaration>, Forward> {
    let mut out = Vec::new();
    let mut case = false;
    scope.query(DECLARATIONS, &[], &mut |row| {
        let Some(id) = text_column(row, 0)? else {
            return Ok(Flow::Continue);
        };
        let Some(detail) = text_column(row, 1)?.and_then(|text| Object::parse(&text)) else {
            return Ok(Flow::Continue);
        };
        let at = match row.value(2)? {
            mentis_record::Value::Real(at) => Some(at),
            _ => None,
        };
        match truthy(detail.get("collection"))
            .and_then(|c| truthy(detail.get("connector")).map(|k| c && k))
        {
            Ok(true) => out.push(Declaration { id, detail, at }),
            Ok(false) => {}
            Err(_) => case = true,
        }
        Ok(Flow::Continue)
    })?;
    if case {
        return Err(Forward::Case);
    }
    Ok(out)
}

/// One Admission: its id, its body and the observation it carries, all raw.
struct Observed {
    id: String,
    body: Object,
    obs: Object,
}

impl Observed {
    /// `observation(e)`, or empty where Python's `or {}` says there is none. A truthy non-object
    /// on the way is Python's `AttributeError` waiting: a forward.
    fn of(id: String, body: Object) -> Result<Observed, Forward> {
        let obs = match body.get("envelope") {
            Some(envelope) if envelope.text().starts_with('{') => {
                let envelope = Object::parse(envelope.text()).ok_or(Forward::Case)?;
                match envelope.get("bulk_source") {
                    None => Object::default(),
                    Some(obs) => match obs.truthy() {
                        Some(false) => Object::default(),
                        Some(true) if obs.text().starts_with('{') => {
                            Object::parse(obs.text()).ok_or(Forward::Case)?
                        }
                        _ => return Err(Forward::Case),
                    },
                }
            }
            Some(envelope) => match envelope.truthy() {
                Some(false) => Object::default(),
                _ => return Err(Forward::Case),
            },
            None => Object::default(),
        };
        Ok(Observed { id, body, obs })
    }

    /// `observation(e).get(key)`, `null` for absent.
    fn get(&self, key: &str) -> Stored {
        self.obs.get_or_null(key)
    }

    /// `observation(e).get("object")` as the object key it always is, or Python's own trouble.
    fn object(&self) -> Result<Option<String>, Forward> {
        match self.obs.get("object") {
            None => Ok(None),
            Some(value) if value.is_null() => Ok(None),
            Some(value) => match value.string() {
                Ok(Some(key)) => Ok(Some(key)),
                // A non-string key Python's sort or `.lower()` meets, or one this door can't
                // read and Python can: its to say.
                _ => Err(Forward::Case),
            },
        }
    }

    /// `observation(e).get("state") == "present"`, where anything unreadable simply isn't.
    fn is_present(&self) -> bool {
        self.obs.says("state", "present").unwrap_or(false)
    }

    /// `obs.get("state") != word`: a state that isn't this word, however it is stored.
    fn state_isnt(&self, word: &str) -> bool {
        !matches!(self.obs.get("state"), Some(value) if value.string().ok().flatten().as_deref() == Some(word))
    }
}

/// `corpus.admissions_from(source)`: the whole history, in append order. A body that isn't an
/// object Python can read is Python's to fail on, so this door forwards the read.
fn admissions(scope: &mut dyn ReadScope, source: &str) -> Result<Vec<Observed>, Forward> {
    let mut out = Vec::new();
    let mut case = false;
    scope.query(ADMISSIONS, &[Param::Text(source)], &mut |row| {
        let id = text_column(row, 0)?;
        let body = text_column(row, 1)?;
        let (Some(id), Some(body)) = (id, body) else {
            // `json.loads` of what isn't there raises in Python: its to say.
            case = true;
            return Ok(Flow::Stop);
        };
        let body = match Object::or_empty(&body) {
            Ok(body) => body,
            Err(_) => {
                case = true;
                return Ok(Flow::Stop);
            }
        };
        match Observed::of(id, body) {
            Ok(observed) => out.push(observed),
            Err(_) => {
                case = true;
                return Ok(Flow::Stop);
            }
        }
        Ok(Flow::Continue)
    })?;
    if case {
        return Err(Forward::Case);
    }
    Ok(out)
}

/// `latest(corpus, source)`: the latest Admission of each object, by append order.
fn latest(scope: &mut dyn ReadScope, source: &str) -> Result<BTreeMap<String, Observed>, Forward> {
    let mut out = BTreeMap::new();
    for observed in admissions(scope, source)? {
        let Some(object) = observed.object()? else {
            continue;
        };
        out.insert(object, observed);
    }
    Ok(out)
}

// -- what a connector says of a key ---------------------------------------------------------------

/// Every connector id `registry.REGISTRY` declares whose objects read as `native.label` or the
/// key. `filesystem` reads as the key itself; anything else reads as the key (`Refused` caught).
const NATIVE_LABELLED: [&str; 10] = [
    "git",
    "sqlite",
    "slack",
    "jira",
    "confluence",
    "gmail",
    "http-api",
    "web",
    "rss-atom",
    "web-search",
];

/// `connector or o.get("connector") or ""`, and which connector id that is. A truthy non-string
/// candidate meets `decl_or_conn["connector"]` in Python's `_label` and raises: a forward. An
/// unreadable string is simply no connector the registry knows.
fn label_connector<'a>(
    connector: Option<&'a Stored>,
    observed: &'a Object,
) -> Result<Option<String>, Forward> {
    for candidate in [connector, observed.get("connector")] {
        match candidate {
            Some(value) => match value.truthy() {
                Some(true) => {
                    return match value.string() {
                        Ok(Some(text)) => Ok(Some(text)),
                        Ok(None) => Err(Forward::Case),
                        Err(_) => Ok(Some(String::new())),
                    };
                }
                Some(false) => continue,
                None => return Err(Forward::Case),
            },
            None => continue,
        }
    }
    Ok(None)
}

/// `(native or {}).get("label") or key`: the label, or the key. A truthy non-object `native` is
/// Python's `AttributeError`.
fn native_label(key: &str, observed: &Object) -> Result<Stored, Forward> {
    match observed.get("native") {
        None => Ok(Stored::of(&key)),
        Some(native) => match native.truthy() {
            Some(false) => Ok(Stored::of(&key)),
            Some(true) if native.text().starts_with('{') => {
                let native = Object::parse(native.text()).ok_or(Forward::Case)?;
                match native.get("label") {
                    Some(label) => match label.truthy() {
                        Some(true) => Ok(label.clone()),
                        Some(false) => Ok(Stored::of(&key)),
                        None => Err(Forward::Case),
                    },
                    None => Ok(Stored::of(&key)),
                }
            }
            _ => Err(Forward::Case),
        },
    }
}

/// `reading._label`: the filesystem reads as its key; the others as `native.label` or the key;
/// a connector the registry doesn't know reads as the key (`Refused` caught).
fn label(connector: Option<&Stored>, key: &str, observed: &Object) -> Result<Stored, Forward> {
    Ok(match label_connector(connector, observed)? {
        Some(known) if NATIVE_LABELLED.contains(&known.as_str()) => native_label(key, observed)?,
        _ => Stored::of(&key),
    })
}

// -- shaping --------------------------------------------------------------------------------------

/// One answer's fields, as a `dict` builds them (see `worker_reads`).
struct Dict(Object);

impl Dict {
    fn new() -> Dict {
        Dict(Object::default())
    }

    fn put(&mut self, key: &str, value: Stored) -> &mut Dict {
        self.0.set(key, value);
        self
    }

    fn say(&mut self, key: &str, words: &str) -> &mut Dict {
        self.put(key, Stored::of(&words))
    }

    fn finish(&self) -> Answered {
        let text = serde_json::to_string(&self.0).map_err(|_| Forward::Case)?;
        python_text(&text)
            .map(String::into_bytes)
            .ok_or(Forward::Case)
    }
}

/// `reading._summary`: one observation's row, in its key order, each field as stored.
fn summary(connector: Option<&Stored>, observed: &Observed) -> Result<Object, Forward> {
    let key = observed.object()?.ok_or(Forward::Case)?;
    let mut out = Dict::new();
    out.put("ref", Stored::of(&observed.id));
    out.put("path", Stored::of(&key));
    out.put("key", Stored::of(&key));
    out.put("label", label(connector, &key, &observed.obs)?);
    for field in ["state", "action", "digest", "size", "payload_type"] {
        out.put(field, observed.get(field));
    }
    // `(o.get("encoding") or {}).get("text")`.
    let text = match observed.obs.get("encoding") {
        None => Stored::null(),
        Some(encoding) => match encoding.truthy() {
            Some(false) => Stored::null(),
            Some(true) if encoding.text().starts_with('{') => {
                let encoding = Object::parse(encoding.text()).ok_or(Forward::Case)?;
                encoding.get_or_null("text")
            }
            _ => return Err(Forward::Case),
        },
    };
    out.put("text", text);
    out.put("batch", observed.get("batch"));
    out.put("admitted_at", observed.body.get_or_null("admitted_at"));
    Ok(out.0)
}

// -- sources --------------------------------------------------------------------------------------

/// `list(value or [])`: the raw array, `[]` for a falsy one, a forward for `list()`'s Python
/// on anything else (a string's characters, a dict's keys).
fn list_of(value: Option<&Stored>) -> Result<Stored, Forward> {
    match value {
        None => Ok(Stored::of(&Vec::<Stored>::new())),
        Some(value) => match value.truthy() {
            Some(false) => Ok(Stored::of(&Vec::<Stored>::new())),
            Some(true) if value.text().starts_with('[') => Ok(value.clone()),
            _ => Err(Forward::Case),
        },
    }
}

/// `dict(value or {})`: the raw object, none for a falsy one, a forward for `dict()`'s Python.
fn dict_of(value: Option<&Stored>) -> Result<Option<Stored>, Forward> {
    match value {
        None => Ok(None),
        Some(value) => match value.truthy() {
            Some(false) => Ok(None),
            Some(true) if value.text().starts_with('{') => Ok(Some(value.clone())),
            _ => Err(Forward::Case),
        },
    }
}

/// `reading.effective_scope`, only as far as `collections` shows it: the include, exclude and
/// options in force, and whether a revision put them there.
fn scope_shown(
    scope: &mut dyn ReadScope,
    declaration: &Declaration,
) -> Result<(Stored, Stored, Option<Stored>, bool), Forward> {
    let collection = declaration.text("collection")?;
    let mut latest: Option<Object> = None;
    scope.query(REVISIONS, &[Param::Text(collection.as_str())], &mut |row| {
        if let Some(detail) = text_column(row, 1)?.and_then(|text| Object::parse(&text)) {
            latest = Some(detail);
        }
        Ok(Flow::Continue)
    })?;
    match latest {
        Some(revision) => {
            // `r["scope"]["include"]` raises in Python when scope is no object, or absent.
            let scope_field = revision.get("scope").ok_or(Forward::Case)?;
            let revised = Object::parse(scope_field.text()).ok_or(Forward::Case)?;
            let include = list_of(Some(revised.get("include").ok_or(Forward::Case)?))?;
            let exclude = list_of(Some(revised.get("exclude").ok_or(Forward::Case)?))?;
            let options = dict_of(revised.get("options"))?;
            Ok((include, exclude, options, true))
        }
        None => {
            let include = list_of(declaration.detail.get("include"))?;
            let exclude = list_of(declaration.detail.get("exclude"))?;
            let options = dict_of(declaration.detail.get("options"))?;
            Ok((include, exclude, options, false))
        }
    }
}

/// `reading.collections`: every declared collection, with the scope in force and object counts.
fn collections(scope: &mut dyn ReadScope) -> Answered {
    let mut rows = Vec::new();
    for declaration in declarations(scope)? {
        let source = source_of(&declaration)?;
        let lat = latest(scope, &source)?;
        let present = lat
            .values()
            .filter(|observed| observed.is_present())
            .count();
        let (include, exclude, options, revised) = scope_shown(scope, &declaration)?;
        let mut row = Dict::new();
        row.put("collection", declaration.held("collection")?.clone());
        row.put("name", declaration.held("name")?.clone());
        row.put("connector", declaration.held("connector")?.clone());
        row.put("declared_by", declaration.held("declared_by")?.clone());
        row.put("declared_at", declaration.held("declared_at")?.clone());
        row.put("include", include);
        row.put("exclude", exclude);
        if let Some(options) = options {
            row.put("options", options);
        }
        row.put("scope_revised", Stored::of(&revised));
        row.put("objects_present", Stored::of(&(present as u64)));
        row.put(
            "objects_absent",
            Stored::of(&(lat.len() as u64 - present as u64)),
        );
        rows.push(row.0);
    }
    let mut out = Dict::new();
    out.put("collections", Stored::of(&rows));
    out.say(
        "note",
        "acquired material as recorded. Whether a collection is bound on any machine is not \
         part of the record.",
    );
    out.finish()
}

/// `reading._collection`: by id, or by a name exactly one declaration carries. `Ok(Err)` is its
/// refusal; `Err` a case Python raises on and this door forwards.
fn the_collection(
    scope: &mut dyn ReadScope,
    given: &str,
) -> Result<Result<Declaration, String>, Forward> {
    let matches = |declaration: &Declaration, key: &str| -> Result<bool, Forward> {
        match declaration.detail.get(key) {
            // `d["name"]` of a declaration without one is Python's `KeyError`.
            None => match key {
                "name" => Err(Forward::Case),
                _ => Ok(false),
            },
            Some(value) => match value.string() {
                Ok(Some(text)) => Ok(text == given),
                // A non-string never equals the text given; an unreadable string doesn't either,
                // but Python compares it fine and this door can't read it to be sure -- except
                // that equality with `given` needs only the bytes, which are unreadable, so no.
                Ok(None) => Ok(false),
                Err(_) => Ok(false),
            },
        }
    };
    let decls = declarations(scope)?;
    let mut hits: Vec<Declaration> = Vec::new();
    for declaration in decls {
        if matches(&declaration, "collection")? {
            hits.push(declaration);
        }
    }
    if hits.is_empty() {
        let decls = declarations(scope)?;
        for declaration in decls {
            if matches(&declaration, "name")? {
                hits.push(declaration);
            }
        }
    }
    if hits.len() != 1 {
        let named = hits.len();
        let shown = repr(given);
        return Ok(Err(format!(
            "{shown} names {named} collections; give its id (col-...)"
        )));
    }
    Ok(Ok(hits.into_iter().next().expect("one hit")))
}

/// `reading.objects`. The worker op has no `prefix`; the owner's `/<c>/objects` does.
fn objects(
    scope: &mut dyn ReadScope,
    declaration: &Declaration,
    q: Option<&str>,
    state: Option<&str>,
    offset: i128,
    limit: i128,
    prefix: Option<&str>,
) -> Answered {
    let limit = limit.clamp(1, LIST);
    let offset = offset.clamp(0, i128::MAX);
    let source = source_of(declaration)?;
    let lat = latest(scope, &source)?;

    let needle = match q {
        Some(q) => Some(python::lower(q).ok_or(Forward::Case)?),
        None => None,
    };
    let mut matched: Vec<(&String, &Observed)> = Vec::new();
    for (key, observed) in &lat {
        if let Some(state) = state
            && observed.state_isnt(state)
        {
            continue;
        }
        if let Some(needle) = &needle {
            let in_key = python::lower(key)
                .ok_or(Forward::Case)?
                .contains(needle.as_str());
            if !in_key {
                let shown = label(declaration.detail.get("connector"), key, &observed.obs)?;
                let in_label = match shown.string() {
                    Ok(Some(label)) => python::lower(&label)
                        .ok_or(Forward::Case)?
                        .contains(needle.as_str()),
                    // A truthy non-string label meets `.lower()` in Python: its `AttributeError`.
                    _ => return Err(Forward::Case),
                };
                if !in_label {
                    continue;
                }
            }
        }
        matched.push((key, observed));
    }
    if let Some(prefix) = prefix {
        return folder(declaration, &matched, prefix, offset, limit);
    }
    let total = matched.len();
    let skipped = usize::try_from(offset).unwrap_or(usize::MAX);
    let page: Vec<&Observed> = matched
        .iter()
        .skip(skipped)
        .take(usize::try_from(limit).unwrap_or(usize::MAX))
        .map(|(_, observed)| *observed)
        .collect();
    let next = if offset + limit < total as i128 {
        Stored::of(&((offset + limit) as u64))
    } else {
        Stored::null()
    };
    let mut page_objects = Vec::with_capacity(page.len());
    for observed in page {
        page_objects.push(summary(declaration.detail.get("connector"), observed)?);
    }
    let mut out = Dict::new();
    out.put("collection", declaration.held("collection")?.clone());
    out.put("name", declaration.held("name")?.clone());
    out.put("connector", declaration.held("connector")?.clone());
    out.put("objects", Stored::of(&page_objects));
    out.put("matched", Stored::of(&(total as u64)));
    out.put("next_offset", next);
    out.finish()
}

/// `reading.objects`' `prefix` branch: one folder level of the matched keys -- the folders
/// directly under `prefix`, with how many matched keys each holds, and a page of the keys that
/// sit directly in it. `matched` is already in key order, as `sorted` puts it.
fn folder(
    declaration: &Declaration,
    matched: &[(&String, &Observed)],
    prefix: &str,
    offset: i128,
    limit: i128,
) -> Answered {
    // `str(prefix or "").replace("\\", "/").strip("/")`.
    let norm = prefix.replace('\\', "/");
    let norm = norm.trim_matches('/');
    let slash = if norm.is_empty() {
        String::new()
    } else {
        format!("{norm}/")
    };
    let mut counts: BTreeMap<&str, u64> = BTreeMap::new();
    let mut children: Vec<&Observed> = Vec::new();
    for (key, observed) in matched {
        let rel = match key.strip_prefix(slash.as_str()) {
            Some(rel) => rel,
            None => continue,
        };
        match rel.find('/') {
            Some(at) => *counts.entry(&rel[..at]).or_default() += 1,
            None => children.push(*observed),
        }
    }
    let total = children.len();
    let skipped = usize::try_from(offset).unwrap_or(usize::MAX);
    let mut page_objects = Vec::new();
    for observed in children
        .iter()
        .skip(skipped)
        .take(usize::try_from(limit).unwrap_or(usize::MAX))
    {
        page_objects.push(summary(declaration.detail.get("connector"), observed)?);
    }
    let next = if offset + limit < total as i128 {
        Stored::of(&((offset + limit) as u64))
    } else {
        Stored::null()
    };
    let mut folders = Vec::with_capacity(counts.len());
    for (name, count) in counts {
        let mut row = Dict::new();
        row.say("name", name);
        if norm.is_empty() {
            row.say("path", name);
        } else {
            row.say("path", &format!("{norm}/{name}"));
        }
        row.put("count", Stored::of(&count));
        folders.push(row.0);
    }
    let mut out = Dict::new();
    out.put("collection", declaration.held("collection")?.clone());
    out.put("name", declaration.held("name")?.clone());
    out.put("connector", declaration.held("connector")?.clone());
    out.say("prefix", norm);
    out.put("folders", Stored::of(&folders));
    out.put("objects", Stored::of(&page_objects));
    out.put("matched", Stored::of(&(total as u64)));
    out.put("next_offset", next);
    out.finish()
}

/// `_result`'s `sources` branch: a listing of collections, or one collection's objects.
fn sources(args: &Map<String, Value>, record: &dyn RecordReader) -> Answered {
    let parsed = (|| {
        let collection = text_arg("sources", args, "collection", false, None)?;
        let q = text_arg("sources", args, "q", false, None)?;
        let state = if args.contains_key("state") {
            text_arg("sources", args, "state", false, Some(&SOURCE_STATES))?
        } else {
            Some("present".to_owned())
        };
        let offset = count_arg("sources", args, "offset")?;
        let limit = count_arg("sources", args, "limit")?;
        Ok((collection, q, state, offset, limit))
    })();
    let (collection, q, state, offset, limit) = match parsed {
        Ok(parsed) => parsed,
        Err(Stop::Say(why)) => return refused(&why),
        Err(Stop::Forward) => return Err(Forward::Case),
    };
    // `_count("limit") or None`, then `limit or reading.LIST`.
    let limit = if limit == 0 { LIST } else { limit };
    let mut scope = record.read_scope(class())?;
    match collection {
        None => collections(&mut *scope),
        Some(given) => match the_collection(&mut *scope, &given)? {
            Err(why) => refused(&why),
            Ok(declaration) => objects(
                &mut *scope,
                &declaration,
                q.as_deref(),
                state.as_deref(),
                offset,
                limit,
                None,
            ),
        },
    }
}

/// What `find` adds after its record hits once a Source is declared (`worker.find`): the acquired
/// objects whose key or label holds the needle, then where the phrase occurs inside acquired text,
/// each a row as Python's JSON, and the content scan's `not_searched` (`None` where no scan ran).
#[derive(Debug)]
enum Acquired {
    Rows {
        named: Vec<Vec<u8>>,
        content: Vec<Vec<u8>>,
        not_searched: Option<Vec<u8>>,
    },
    NotOwned,
    Unavailable,
    Busy,
}

/// The complete `find` answer shared by the agent door and `/api/references`: record hits first,
/// then acquired-name and acquired-content hits, with the content scan's honest coverage and
/// pending-extraction provenance. A case Rust cannot spell exactly still forwards whole.
pub fn find(record: &dyn RecordReader, window: &Window, class: ReadClass, ask: &FindAsk) -> Read {
    let failed = |error: mentis_ops::OpError| {
        if crate::pressure::under_pressure(&error) {
            Read::Busy
        } else if matches!(error, mentis_ops::OpError::Record(_)) {
            Read::Unavailable
        } else {
            Read::NotOwned
        }
    };
    let declared = match crate::pressure::patiently(crate::pressure::patience(), || {
        finding::any_declared(record, class)
    }) {
        Ok(declared) => declared,
        Err(error) => return failed(error),
    };
    if !declared {
        return match crate::pressure::patiently(crate::pressure::patience(), || {
            finding::find_in(record, class, ask, Some(window))
        }) {
            Ok(value) => Read::Body(value.dumps().into_bytes()),
            Err(error) => failed(error),
        };
    }
    let rows = match crate::pressure::patiently(crate::pressure::patience(), || {
        finding::record_rows_in(record, class, ask, Some(window))
    }) {
        Ok(rows) => rows,
        Err(error) => return failed(error),
    };
    let (mut rows, exact) = match rows {
        Rows::Nothing(answer) => return Read::Body(answer.dumps().into_bytes()),
        Rows::Found { rows, exact } => (rows, exact),
    };
    let Some(needle) = finding::needle_of(&ask.q) else {
        return Read::NotOwned;
    };
    let raw = python::strip(&ask.q);
    let (named, content, not_searched) = match find_acquired(record, window, class, &needle, raw) {
        Acquired::Rows {
            named,
            content,
            not_searched,
        } => (named, content, not_searched),
        Acquired::NotOwned => return Read::NotOwned,
        Acquired::Unavailable => return Read::Unavailable,
        Acquired::Busy => return Read::Busy,
    };
    for row in named.iter().chain(&content) {
        let Some(row) = std::str::from_utf8(row)
            .ok()
            .and_then(mentis_ops::pyjson::loads)
        else {
            return Read::NotOwned;
        };
        rows.push(row);
    }
    let not_searched = match not_searched {
        None => Py::None,
        Some(text) => match std::str::from_utf8(&text)
            .ok()
            .and_then(mentis_ops::pyjson::loads)
        {
            Some(value) => value,
            None => return Read::NotOwned,
        },
    };
    let pending = find_pending(&not_searched);
    Read::Body(
        finding::answered(rows, exact, ask.limit, not_searched, pending)
            .dumps()
            .into_bytes(),
    )
}

/// `worker._pending`: extraction work excluded from this answer, by payload type.
fn find_pending(not_searched: &Py) -> Py {
    let by_type = not_searched
        .get("extraction")
        .and_then(|extraction| extraction.get("extraction_pending"))
        .cloned()
        .unwrap_or(Py::Dict(Vec::new()));
    let n: u64 = match &by_type {
        Py::Dict(items) => items
            .iter()
            .map(|(_, count)| match count {
                Py::Int(digits) => digits.parse().unwrap_or(0),
                _ => 0,
            })
            .sum(),
        _ => 0,
    };
    let mut out = mentis_ops::pyjson::dict([("extractions", Py::int(n)), ("by_type", by_type)]);
    if n > 0 {
        out.set(
            "note",
            Py::str(
                "the text of these files is being extracted now and was not searched; ask \
                 again shortly, or use search_sources, which waits for it a bounded time",
            ),
        );
    }
    out
}

/// `find`'s acquired hits for `needle` (lowered, without its `@`/`#`) and content hits for `raw`
/// (the question stripped). Blocking.
fn find_acquired(
    record: &dyn RecordReader,
    window: &Window,
    class: ReadClass,
    needle: &str,
    raw: &str,
) -> Acquired {
    let answered = crate::pressure::patiently_while(
        crate::pressure::patience(),
        || {
            reading_as(class, || {
                acquired_and_content(record, window.root(), needle, raw)
            })
        },
        |answered| matches!(answered, Err(Forward::Pressure)),
    );
    match answered {
        Ok((named, content, not_searched)) => Acquired::Rows {
            named,
            content,
            not_searched,
        },
        Err(Forward::Pressure) => Acquired::Busy,
        Err(Forward::Unreadable) => Acquired::Unavailable,
        Err(Forward::Case | Forward::Refused(_)) => Acquired::NotOwned,
    }
}

type Found = (Vec<Vec<u8>>, Vec<Vec<u8>>, Option<Vec<u8>>);

fn acquired_and_content(record: &dyn RecordReader, root: &Path, needle: &str, raw: &str) -> Result<Found, Forward> {
    let named = {
        let mut scope = record.read_scope(class())?;
        acquired_hits(&mut *scope, needle)?
    };
    let refs: std::collections::BTreeSet<String> = named.iter().map(|(id, _)| id.clone()).collect();
    let named: Vec<Vec<u8>> = named.into_iter().map(|(_, row)| row).collect();
    // `_content_hits`: a `Refused` scan is no hits and no `not_searched`.
    let (hits, not_searched) = match search::first_in_each(record, root, raw.trim_start_matches(['@', '#']))? {
        Ok((hits, not_searched)) => (hits, Some(Dict(not_searched).finish()?)),
        Err(_) => (Vec::new(), None),
    };
    let mut content = Vec::new();
    for h in hits {
        let reference = h.get("ref").and_then(|r| r.string().ok().flatten()).ok_or(Forward::Case)?;
        if refs.contains(&reference) {
            continue;
        }
        let field = |key: &str| h.get(key).cloned().ok_or(Forward::Case);
        let of = Object::parse(field("match")?.text())
            .and_then(|m| m.get("of").cloned())
            .ok_or(Forward::Case)?;
        let mut row = Dict::new();
        row.say("what", "acquired");
        row.put("ref", field("ref")?);
        row.put("name", field("label")?);
        row.put("key", field("key")?);
        row.put("collection", field("collection")?);
        row.put("collection_name", field("collection_name")?);
        row.say("matched", "content");
        row.put("snippet", field("snippet")?);
        row.put("line", field("line")?);
        row.put("offset", field("offset")?);
        row.put("end", field("end")?);
        row.put("unit", field("unit")?);
        row.put("extraction", field("extraction")?);
        row.put("display", h.get_or_null("display"));
        row.put("excerpt", field("excerpt")?);
        row.put("cite", field("cite")?);
        row.put("matches_in_file", of);
        content.push(row.finish()?);
    }
    Ok((named, content, not_searched))
}

/// `Surface._acquired_hits`: the latest present observation of each object whose key or label
/// holds `needle`, collection by collection in declaration order, keys sorted. A connector
/// `registry` doesn't know is passed over. Each with its Admission id.
fn acquired_hits(scope: &mut dyn ReadScope, needle: &str) -> Result<Vec<(String, Vec<u8>)>, Forward> {
    let mut out = Vec::new();
    for declaration in declarations(scope)? {
        let connector = declaration.text("connector")?;
        let Some((_, connector_label, _)) = provenance::CONNECTORS.iter().find(|(id, _, _)| *id == connector) else {
            continue;
        };
        let source = source_of(&declaration)?;
        for (key, observed) in latest(scope, &source)? {
            if !observed.obs.says("state", "present").map_err(|_| Forward::Case)? {
                continue;
            }
            let shown = label(declaration.detail.get("connector"), &key, &observed.obs)?;
            let Ok(Some(shown_text)) = shown.string() else {
                return Err(Forward::Case);
            };
            let lower = |text: &str| python::lower(text).ok_or(Forward::Case);
            if !(lower(&key)?.contains(needle) || lower(&shown_text)?.contains(needle)) {
                continue;
            }
            let mut row = Dict::new();
            row.say("what", "acquired");
            row.say("ref", &observed.id);
            row.put("name", shown);
            row.say("key", &key);
            row.put("collection", declaration.held("collection")?.clone());
            row.put("collection_name", declaration.held("name")?.clone());
            row.put("connector", declaration.held("connector")?.clone());
            row.say("connector_label", connector_label);
            row.put("admitted_at", observed.body.get_or_null("admitted_at"));
            row.say("matched", "name");
            out.push((observed.id.clone(), row.finish()?));
        }
    }
    Ok(out)
}

/// `source_id(d["connector"], d["collection"])`: where a collection's Admissions are recorded.
fn source_of(declaration: &Declaration) -> Result<String, Forward> {
    Ok(format!(
        "{}:{}",
        declaration.text("connector")?,
        declaration.text("collection")?
    ))
}

// -- key normalisation ----------------------------------------------------------------------------

/// `fetch.canonical_url` where it succeeds: the normalised address and its netloc. `None` where it
/// refuses, which `object_key` reads as "the key stands". Only the success path is ported; every
/// refusal lands in the same place, so the refusal words are never needed.
fn canonical_url(url: &str) -> Option<(String, String)> {
    let url = python::strip(url);
    if url.is_empty() || url.chars().count() > 2048 {
        return None;
    }
    if url
        .chars()
        .any(|c| python::is_space(c) || (c as u32) < 0x20 || c as u32 == 0x7f)
    {
        return None;
    }
    // `urlsplit`: fragment off, then the scheme, then the netloc between "//" and the next of
    // "/", "?".
    let (url, _) = url.split_once('#').unwrap_or((url, ""));
    let rest = match url.split_once(':') {
        Some((scheme, rest))
            if scheme.bytes().enumerate().all(|(i, b)| {
                b.is_ascii_alphanumeric() || (i > 0 && matches!(b, b'+' | b'-' | b'.'))
            }) && scheme.eq_ignore_ascii_case("https") =>
        {
            rest
        }
        _ => return None,
    };
    let rest = rest.strip_prefix("//")?;
    let end = rest.find(['/', '?']).unwrap_or(rest.len());
    let netloc = &rest[..end];
    if netloc.contains('@') {
        return None;
    }
    let mut rest = &rest[end..];
    let query = match rest.split_once('?') {
        Some((path, query)) => {
            rest = path;
            Some(query)
        }
        None => None,
    };
    // `hostname`: bracketed to "]", else to the first ":"; lowercased.
    let (host, port) = if let Some(bracketed) = netloc.strip_prefix('[') {
        let close = bracketed.find(']')?;
        let host = bracketed[..close].to_lowercase();
        let after = &bracketed[close + 1..];
        let port = match after.strip_prefix(':') {
            Some(port) => Some(port.parse::<u32>().ok().filter(|p| *p < 65536)?),
            None if after.is_empty() => None,
            None => return None,
        };
        (host, port)
    } else {
        match netloc.split_once(':') {
            Some((host, port)) => (
                host.to_lowercase(),
                Some(port.parse::<u32>().ok().filter(|p| *p < 65536)?),
            ),
            None => (netloc.to_lowercase(), None),
        }
    };
    // `_HOST`: a bracketed IPv6-ish host, or a dotted name.
    let host_ok = if host.contains(':') {
        !host.is_empty()
            && host
                .bytes()
                .all(|b| b.is_ascii_hexdigit() || matches!(b, b':' | b'.'))
    } else {
        let bytes = host.as_bytes();
        !bytes.is_empty()
            && bytes[0].is_ascii_alphanumeric()
            && (bytes.len() == 1
                || (bytes[1..]
                    .iter()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
                    && bytes[bytes.len() - 1].is_ascii_alphanumeric()))
    };
    if !host_ok || matches!(port, Some(0)) {
        return None;
    }
    let netloc = match port {
        Some(port) if port != 443 => {
            if host.contains(':') {
                format!("[{host}]:{port}")
            } else {
                format!("{host}:{port}")
            }
        }
        _ => {
            if host.contains(':') {
                format!("[{host}]")
            } else {
                host.clone()
            }
        }
    };
    // `_no_dots`: "." and resolved ".." out of the path, leading "/" kept.
    let mut out: Vec<&str> = Vec::new();
    for seg in (if rest.is_empty() { "/" } else { rest }).split('/') {
        match seg {
            "." => {}
            ".." if !out.is_empty() && !matches!(out[out.len() - 1], "" | "..") => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    let path = out.join("/");
    let path = if path.starts_with('/') {
        path
    } else {
        format!("/{path}")
    };
    let mut url = format!("https://{netloc}{path}");
    if let Some(query) = query
        && !query.is_empty()
    {
        url.push('?');
        url.push_str(query);
    }
    Some((netloc, url))
}

/// `webpages.object_key`: a page's key from its URL, or the key itself, stripped.
fn web_key(given: &str) -> String {
    let text = python::strip(given);
    match canonical_url(text) {
        Some((host, url)) => {
            let digest = Sha256::digest(url.as_bytes());
            let short: String = digest[..8].iter().map(|b| format!("{b:02x}")).collect();
            format!("{host}/{short}")
        }
        None => text.to_owned(),
    }
}

/// `reading._key`: the declaration's connector's `normalise`, or `str(path).strip()` where the
/// registry refuses (a connector it doesn't know, or one that isn't text).
fn key_of(declaration: &Declaration, path: &str) -> String {
    let connector = declaration
        .detail
        .get("connector")
        .and_then(|value| value.string().ok().flatten());
    match connector.as_deref() {
        Some("filesystem") | Some("git") => {
            path.replace('\\', "/").trim_matches('/').nfc().collect()
        }
        Some("web") => web_key(path),
        // The opaque key of every other known connector, and the `Refused` fallback.
        _ => python::strip(path).to_owned(),
    }
}

// -- source_history -------------------------------------------------------------------------------

/// `reading.history`: every recorded observation of one object, in append order. Its `label` is
/// `_label(decl, path)` with no observation, which is always the key itself.
fn history(scope: &mut dyn ReadScope, declaration: &Declaration, path: &str) -> Answered {
    let path = key_of(declaration, path);
    let source = source_of(declaration)?;
    let mut rows = Vec::new();
    for observed in admissions(scope, &source)? {
        // `observation(e).get("object") == path`, which never raises in Python.
        let this = match observed.obs.get("object") {
            Some(value) => value.string().ok().flatten().as_deref() == Some(path.as_str()),
            None => false,
        };
        if this {
            rows.push(summary(declaration.detail.get("connector"), &observed)?);
        }
    }
    let mut out = Dict::new();
    out.put("collection", declaration.held("collection")?.clone());
    out.put("path", Stored::of(&path));
    if rows.is_empty() {
        out.put("known", Stored::of(&false));
        out.say("why_not", "no observation of that path is recorded");
    } else {
        out.put("label", Stored::of(&path));
        out.put("known", Stored::of(&true));
        out.put("observations", Stored::of(&rows));
        out.say("note", "each is a past observation, not the live file");
    }
    out.finish()
}

/// `_result`'s `source_history` branch.
fn source_history(args: &Map<String, Value>, record: &dyn RecordReader) -> Answered {
    let parsed = (|| {
        let collection = text_arg("source_history", args, "collection", true, None)?;
        let path = text_arg("source_history", args, "path", true, None)?;
        Ok((collection, path))
    })();
    let (Some(collection), Some(path)) = (match parsed {
        Ok(parsed) => parsed,
        Err(Stop::Say(why)) => return refused(&why),
        Err(Stop::Forward) => return Err(Forward::Case),
    }) else {
        return Err(Forward::Case);
    };
    history_of(record, &collection, &path)
}

/// `reading.history(corpus, collection, path)`, its arguments as given.
fn history_of(record: &dyn RecordReader, collection: &str, path: &str) -> Answered {
    let mut scope = record.read_scope(class())?;
    match the_collection(&mut *scope, collection)? {
        Err(why) => refused(&why),
        Ok(declaration) => history(&mut *scope, &declaration, path),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mentis_record::RecordReader;

    /// Every read out of time, at once: a record under pressure.
    struct NoRecord;

    impl RecordReader for NoRecord {
        fn read_scope(&self, _class: ReadClass) -> Result<Box<dyn ReadScope>, RecordError> {
            Err(RecordError::ScopeExpired)
        }

        fn corpus_id(&self) -> &str {
            ""
        }
    }

    /// A record Rust can't read at all.
    struct Unreadable;

    impl RecordReader for Unreadable {
        fn read_scope(&self, _class: ReadClass) -> Result<Box<dyn ReadScope>, RecordError> {
            Err(RecordError::Sqlite {
                detail: "disk I/O error".into(),
            })
        }

        fn corpus_id(&self) -> &str {
            ""
        }
    }

    fn window() -> Window {
        let scratch = std::env::temp_dir().join(format!("m3src-no-brain-{}", std::process::id()));
        Window::new(&scratch.join("brain"), &scratch.join("dist"))
    }

    #[test]
    fn argument_refusals_need_no_record() {
        let window = window();
        let body =
            |args: Value| match read("sources", args.as_object().unwrap(), &NoRecord, &window) {
                Read::Body(body) => String::from_utf8(body).unwrap(),
                other => panic!("{args}: {other:?}"),
            };
        assert_eq!(
            body(serde_json::json!({"state": "x"})),
            "{\"refused\": true, \"why_not\": \"sources's 'state' is one of ['absent', 'present'], \
             not 'x'\", \"asked\": \"sources\"}"
        );
        assert_eq!(
            body(serde_json::json!({"q": 5})),
            "{\"refused\": true, \"why_not\": \"sources's 'q' is text, not int\", \
             \"asked\": \"sources\"}"
        );
        assert_eq!(
            body(serde_json::json!({"limit": 1.5})),
            "{\"refused\": true, \"why_not\": \"sources's 'limit' is a whole number, not float\", \
             \"asked\": \"sources\"}"
        );
        assert_eq!(
            body(serde_json::json!({"offset": -1})),
            "{\"refused\": true, \"why_not\": \"sources's 'offset' cannot be negative (-1)\", \
             \"asked\": \"sources\"}"
        );
        assert_eq!(
            body(serde_json::json!({"offset": "x"})),
            "{\"refused\": true, \"why_not\": \"sources's 'offset' is a whole number, not 'x'\", \
             \"asked\": \"sources\"}"
        );
    }

    /// A read under pressure is busy; an unreadable record forwards; an op not owned forwards.
    #[test]
    fn pressure_is_busy_unreadable_and_unknown_ops_forward() {
        let window = window();
        for args in [
            serde_json::json!({}),
            serde_json::json!({"collection": "x"}),
        ] {
            let args = args.as_object().unwrap().clone();
            assert_eq!(read("sources", &args, &NoRecord, &window), Read::Busy);
            assert_eq!(
                read("sources", &args, &Unreadable, &window),
                Read::Unavailable
            );
        }
        assert_eq!(
            read("find", &Map::new(), &NoRecord, &window),
            Read::NotOwned
        );
    }
}
