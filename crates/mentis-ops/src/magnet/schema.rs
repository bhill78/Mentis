//! `mentis.magnet.schema.magnet_config` and `mentis.magnet.checked`: what a Magnet definition may
//! say, checked as Python checks it, in Python's words. THE ONE NATIVE DEFINITION CHECK: activation
//! (`front::activate`) and the managed-request check (`message_context`) both read a definition
//! through [`definition`], and nothing else decides whether a definition is one.
//!
//! Three answers, never a guess: the config as Python returns it (`wire(checked(...))`, key order
//! and all), the words Python refuses it with, or [`Schema::Unsure`] where this can't be certain
//! of either -- a `repr` of text outside printable ASCII, a set Python iterates in hash order, a
//! date only `datetime.fromisoformat`'s full grammar decides, an integer `json.loads` can't hold.
//! A caller forwards on `Unsure`; accepting less is safe, accepting what Python refuses is not.

use crate::pyjson::{self, Py};

/// `SCHEMA_VERSION`.
const SCHEMA_VERSION: i64 = 1;
const MAX_SOURCES: usize = 20;
const MAX_PHRASES: usize = 20;
const MAX_PHRASE: usize = 500;
const MAX_TOPICS: usize = 50;
const MAX_FILTERS: usize = 20;
const MAX_CRITERIA: usize = 2000;
const MAX_OPERATIONS: usize = 20;
const MAX_OUTPUTS: usize = 20;
const MAX_DESTINATIONS: usize = 20;
const MAX_NOTE: usize = 2000;
const MAX_NAME: usize = 80;
/// `_checks.MAX_LABEL` and `MAX_KEY`.
const MAX_LABEL: usize = 200;
const MAX_KEY: usize = 300;
/// `sys.get_int_max_str_digits()`'s default: `json.loads` raises past it.
const INT_DIGITS_MOST: usize = 4300;

const FACETS: [&str; 6] = [
    "sources",
    "selection",
    "collection",
    "synthesis",
    "notifications",
    "presentation",
];
const MORE_FACETS: [&str; 6] = [
    "activation",
    "processing",
    "ai",
    "outputs",
    "destinations",
    "identity",
];
const OWN_FIELDS: [&str; 2] = ["conversation", "schema_version"];
/// `SOURCE_KINDS`, in its order: what each kind needs and may say.
const SOURCE_KINDS: [(&str, &[&str], &[&str]); 8] = [
    ("brain", &["brain"], &[]),
    ("conversation", &["conversation"], &[]),
    ("connector", &["connector"], &["location"]),
    ("web", &[], &["url", "domain"]),
    ("other", &["type", "ref"], &[]),
    ("agent-results", &[], &["conversation", "runtime"]),
    ("file", &["collection"], &["path"]),
    ("database", &["collection"], &["table"]),
];
/// `SOURCE_KEYS`.
fn source_keys(kind: &str) -> &'static [&'static str] {
    match kind {
        "brain" => &["brain"],
        "conversation" => &["conversation"],
        "connector" => &["connector", "location"],
        "web" => &["url", "domain"],
        "other" => &["type", "ref"],
        "agent-results" => &["conversation", "runtime"],
        "file" => &["collection", "path"],
        _ => &["collection", "table"],
    }
}
const INFORMATION_TYPES: [&str; 7] = [
    "post",
    "file",
    "image",
    "attachment",
    "link",
    "form",
    "other",
];
const COLLECTION_MODES: [&str; 4] = ["one-time", "scheduled", "continuous", "paused"];
const SYNTHESIS_MODES: [&str; 3] = ["manual", "scheduled", "on-new-information"];
const RENDERERS: [&str; 5] = ["disc", "ring", "cards", "list", "gallery"];
const THEMES: [&str; 4] = ["minimal", "anchored", "glass", "floating"];
const NOTIFICATIONS: [&str; 3] = ["newItems", "changes", "failures"];
const ACTIVATIONS: [&str; 5] = ["manual", "scheduled", "event", "source-change", "condition"];
const OPERATIONS: [&str; 7] = [
    "extract",
    "compare",
    "correlate",
    "classify",
    "transform",
    "change-detect",
    "other",
];
const AI_MODES: [&str; 5] = ["none", "selective", "local", "runtime", "agent"];
const OUTPUTS: [&str; 7] = [
    "findings",
    "structured",
    "records",
    "relationships",
    "proposals",
    "notifications",
    "work",
];
const DESTINATIONS: [&str; 4] = ["magnet-conversation", "brain", "workspace", "workflow"];

/// Why there is no config.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Schema {
    /// What Python raises, in its words: `Refused` from [`magnet_config`], `Unreadable` from
    /// [`checked`] and [`definition`].
    Refused(String),
    /// Python decides it, not this; why, for the forward's log.
    Unsure(&'static str),
}

type Got<T> = Result<T, Schema>;

fn refused<T>(words: String) -> Got<T> {
    Err(Schema::Refused(words))
}

fn unsure<T>(why: &'static str) -> Got<T> {
    Err(Schema::Unsure(why))
}

/// `repr(value)`, where this is sure of it.
fn repr(value: &Py) -> Got<String> {
    Ok(match value {
        Py::None => "None".to_owned(),
        Py::Bool(true) => "True".to_owned(),
        Py::Bool(false) => "False".to_owned(),
        Py::Int(digits) => digits.clone(),
        Py::Float(f) if f.is_nan() => "nan".to_owned(),
        Py::Float(f) if f.is_infinite() => if *f > 0.0 { "inf" } else { "-inf" }.to_owned(),
        Py::Float(f) => pyjson::float_repr(*f),
        Py::Str(text) => text_repr(text)?,
        Py::List(items) => {
            let shown: Got<Vec<String>> = items.iter().map(repr).collect();
            format!("[{}]", shown?.join(", "))
        }
        Py::Dict(items) => {
            let mut shown = Vec::with_capacity(items.len());
            for (name, value) in items {
                shown.push(format!("{}: {}", text_repr(name)?, repr(value)?));
            }
            format!("{{{}}}", shown.join(", "))
        }
    })
}

fn text_repr(text: &str) -> Got<String> {
    match pyjson::repr(text) {
        Some(shown) => Ok(shown),
        None => unsure("the repr of text outside printable ASCII"),
    }
}

/// `repr(list)` of words.
fn words_repr<'a>(words: impl IntoIterator<Item = &'a str>) -> Got<String> {
    let shown: Got<Vec<String>> = words.into_iter().map(text_repr).collect();
    Ok(format!("[{}]", shown?.join(", ")))
}

fn as_dict(value: &Py) -> Option<&[(String, Py)]> {
    match value {
        Py::Dict(items) => Some(items),
        _ => None,
    }
}

/// `v.get(name)`, Python's `None` for a key that isn't there.
fn get<'a>(fields: &'a [(String, Py)], name: &str) -> &'a Py {
    fields
        .iter()
        .find(|(key, _)| key == name)
        .map_or(&Py::None, |(_, value)| value)
}

fn has(fields: &[(String, Py)], name: &str) -> bool {
    fields.iter().any(|(key, _)| key == name)
}

/// `exactly(v, keys, where, optional)`. `keys` is in the order Python iterates it.
fn exactly<'a>(
    value: &'a Py,
    keys: &[&str],
    optional: &[&str],
    at: &str,
) -> Got<&'a [(String, Py)]> {
    let Some(fields) = as_dict(value) else {
        return refused(format!("{at}: a mapping"));
    };
    let mut extra: Vec<&str> = fields
        .iter()
        .map(|(key, _)| key.as_str())
        .filter(|key| !keys.contains(key) && !optional.contains(key))
        .collect();
    extra.sort_unstable();
    if let Some(first) = extra.first() {
        let mut allowed: Vec<&str> = keys.iter().chain(optional).copied().collect();
        allowed.sort_unstable();
        allowed.dedup();
        return refused(format!(
            "{at}: {} is not one of {}",
            text_repr(first)?,
            words_repr(allowed)?
        ));
    }
    if let Some(missing) = keys.iter().find(|key| !has(fields, key)) {
        return refused(format!("{at}: {} is missing", text_repr(missing)?));
    }
    Ok(fields)
}

fn one_of<'a>(value: &'a Py, allowed: &[&str], at: &str) -> Got<&'a str> {
    match value {
        Py::Str(word) if allowed.contains(&word.as_str()) => Ok(word),
        _ => refused(format!(
            "{at}: {} is not one of {}",
            repr(value)?,
            words_repr(allowed.iter().copied())?
        )),
    }
}

/// `_checks._text`.
fn text<'a>(value: &'a Py, at: &str, most: usize, blank: bool) -> Got<&'a str> {
    let ok = match value {
        Py::Str(text) => {
            let length = text.chars().count();
            length <= most && (blank || length > 0)
        }
        _ => false,
    };
    if !ok {
        return refused(format!(
            "{at}: must be text of {}..{most} characters",
            if blank { '0' } else { '1' }
        ));
    }
    let Py::Str(text) = value else { unreachable!() };
    if text.chars().any(|c| (c as u32) < 32 || c as u32 == 127) {
        return refused(format!("{at}: must not carry control characters"));
    }
    Ok(text)
}

/// The four patterns a definition is matched with, each `fullmatch`ed.
#[derive(Clone, Copy)]
enum Pattern {
    /// `_checks._TURN`: `[A-Za-z0-9_.:-]{1,80}`.
    Turn,
    /// `_SHOW`: `[a-z][a-z0-9-]{0,39}`.
    Show,
    /// `_OPTION`: `[A-Za-z_][A-Za-z0-9_]{0,39}`.
    Option,
    /// `MAGNET_ID`: `mag-[A-Za-z0-9_-]{1,60}`.
    MagnetId,
}

fn fullmatch(pattern: Pattern, text: &str) -> bool {
    let b = text.as_bytes();
    match pattern {
        Pattern::Turn => {
            (1..=80).contains(&b.len())
                && b.iter()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'.' | b':' | b'-'))
        }
        Pattern::Show => {
            (1..=40).contains(&b.len())
                && b[0].is_ascii_lowercase()
                && b[1..]
                    .iter()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'-')
        }
        Pattern::Option => {
            (1..=40).contains(&b.len())
                && (b[0].is_ascii_alphabetic() || b[0] == b'_')
                && b[1..]
                    .iter()
                    .all(|c| c.is_ascii_alphanumeric() || *c == b'_')
        }
        Pattern::MagnetId => {
            (5..=64).contains(&b.len())
                && b.starts_with(b"mag-")
                && b[4..]
                    .iter()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
        }
    }
}

/// `_checks._match`.
fn matched<'a>(pattern: Pattern, value: &'a Py, at: &str) -> Got<&'a str> {
    match value {
        Py::Str(text) if fullmatch(pattern, text) => Ok(text),
        _ => refused(format!("{at}: {} is not well formed", repr(value)?)),
    }
}

/// `_checks._num(v, where, -1e15, 1e15)`, for a value already known to be an `int` or a `float`.
fn number(value: &Py, at: &str) -> Got<()> {
    const BOUNDS: &str = "-1000000000000000.0..1000000000000000.0";
    match value {
        Py::Float(f) if !f.is_finite() => {
            refused(format!("{at}: {} is not a number", repr(value)?))
        }
        Py::Float(f) if f.abs() > 1e15 => refused(format!(
            "{at}: {} is outside {BOUNDS}",
            pyjson::float_repr(*f)
        )),
        Py::Float(_) => Ok(()),
        Py::Int(digits) => {
            let magnitude = digits.trim_start_matches('-');
            let inside =
                magnitude.len() < 16 || (magnitude.len() == 16 && magnitude == "1000000000000000");
            if inside {
                Ok(())
            } else {
                refused(format!("{at}: {digits} is outside {BOUNDS}"))
            }
        }
        _ => unreachable!("only a number is checked as one"),
    }
}

/// A scalar of `filters` or of an operation's options: text up to `most`, a number, true or false.
fn scalar(value: &Py, at: &str, most: usize) -> Got<()> {
    match value {
        Py::Bool(_) => Ok(()),
        Py::Int(_) | Py::Float(_) => number(value, at),
        Py::Str(_) => text(value, at, most, true).map(drop),
        _ => refused(format!("{at}: text, a number, true or false")),
    }
}

/// `_source(s, where)`.
fn source(value: &Py, at: &str) -> Got<Py> {
    let Some(fields) = as_dict(value) else {
        return refused(format!("{at}: a source is a mapping"));
    };
    let kinds: Vec<&str> = SOURCE_KINDS.iter().map(|(kind, ..)| *kind).collect();
    let kind = one_of(get(fields, "kind"), &kinds, &format!("{at}.kind"))?;
    let (_, need, may) = SOURCE_KINDS
        .iter()
        .find(|(k, ..)| *k == kind)
        .expect("one of the kinds");
    // `("kind", *need)`: a set of two is iterated in hash order, so which is missing first is
    // only certain when at most one is.
    if need.len() > 1 && need.iter().filter(|k| !has(fields, k)).count() > 1 {
        let mut keys: Vec<&str> = vec!["kind"];
        keys.extend(need.iter());
        // Anything extra is still refused first, in sorted order, as Python does.
        let mut extra: Vec<&str> = fields
            .iter()
            .map(|(key, _)| key.as_str())
            .filter(|key| !keys.contains(key) && !may.contains(key))
            .collect();
        extra.sort_unstable();
        if extra.is_empty() {
            return unsure("a source missing two of the names a set holds");
        }
    }
    let mut keys: Vec<&str> = vec!["kind"];
    keys.extend(need.iter());
    exactly(value, &keys, may, at)?;
    let mut out = vec![("kind".to_owned(), Py::str(kind))];
    let mut named: Vec<&str> = need.iter().chain(may.iter()).copied().collect();
    named.sort_unstable();
    for name in named {
        if !has(fields, name) {
            continue;
        }
        let said = get(fields, name);
        let at_name = format!("{at}.{name}");
        let got = match name {
            "brain" | "conversation" | "connector" | "collection" => {
                matched(Pattern::Turn, said, &at_name)?
            }
            "type" => matched(Pattern::Show, said, &format!("{at}.type"))?,
            "url" => {
                let url = text(said, &format!("{at}.url"), 2000, false)?;
                if !(url.starts_with("http://") || url.starts_with("https://")) {
                    return refused(format!("{at}.url: an http or https address"));
                }
                url
            }
            "domain" => text(said, &format!("{at}.domain"), 253, false)?,
            _ => text(said, &at_name, MAX_KEY, false)?,
        };
        out.push((name.to_owned(), Py::str(got)));
    }
    Ok(Py::Dict(out))
}

/// `source_key(s)` of a checked source.
fn source_key(source: &Py) -> String {
    let kind = source.get("kind").and_then(Py::as_str).unwrap_or("");
    let mut parts = vec![kind.to_owned()];
    for name in source_keys(kind) {
        parts.push(
            source
                .get(name)
                .and_then(Py::as_str)
                .unwrap_or("")
                .to_owned(),
        );
    }
    parts.join(":")
}

fn sources(value: &Py, at: &str) -> Got<Py> {
    let Some(listed) = value.as_list().filter(|l| l.len() <= MAX_SOURCES) else {
        return refused(format!("{at}: a list of 0..{MAX_SOURCES} sources"));
    };
    let mut out = Vec::with_capacity(listed.len());
    for (i, s) in listed.iter().enumerate() {
        out.push(source(s, &format!("{at}[{i}]"))?);
    }
    let mut keys: Vec<String> = out.iter().map(source_key).collect();
    let all = keys.len();
    keys.sort_unstable();
    keys.dedup();
    if keys.len() != all {
        return refused(format!("{at}: each source once"));
    }
    Ok(Py::List(out))
}

/// `_date(v, where)`: `_text(v, most=40)`, then `datetime.fromisoformat(v.replace("Z", "+00:00"))`.
fn date(value: &Py, at: &str) -> Got<Py> {
    let said = text(value, at, 40, false)?;
    match iso_date(&said.replace('Z', "+00:00")) {
        Some(true) => Ok(Py::str(said)),
        Some(false) => refused(format!(
            "{at}: {} is not an ISO 8601 date",
            text_repr(said)?
        )),
        None => unsure("a date only fromisoformat's whole grammar decides"),
    }
}

fn digits(bytes: &[u8]) -> Option<u32> {
    (!bytes.is_empty() && bytes.iter().all(u8::is_ascii_digit))
        .then(|| std::str::from_utf8(bytes).ok()?.parse().ok())
        .flatten()
}

fn days_in(year: u32, month: u32) -> u32 {
    match month {
        2 if year % 4 == 0 && (year % 100 != 0 || year % 400 == 0) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// Whether `datetime.fromisoformat(said)` (3.12) reads `said`, where this is certain: `Some(true)`
/// for `YYYY-MM-DD` with a real day, then perhaps `T` or a space and `HH[:MM[:SS[.ffffff]]]` and
/// perhaps `±HH:MM`; `Some(false)` for what can't be a date at all (fewer than seven characters, no
/// four-digit year first, or a `YYYY-MM-DD` that names no day); `None` for the rest of its grammar.
pub fn iso_date(said: &str) -> Option<bool> {
    let b = said.as_bytes();
    if said.chars().count() < 7 || !b[..4].iter().all(u8::is_ascii_digit) {
        return Some(false);
    }
    let is_full_date = b.len() >= 10
        && b[4] == b'-'
        && b[7] == b'-'
        && digits(&b[5..7]).is_some()
        && digits(&b[8..10]).is_some();
    if !is_full_date {
        return None;
    }
    let (year, month, day) = (digits(&b[..4])?, digits(&b[5..7])?, digits(&b[8..10])?);
    let real = year >= 1 && (1..=12).contains(&month) && day >= 1 && day <= days_in(year, month);
    if b.len() == 10 {
        return Some(real);
    }
    if !real || !matches!(b[10], b'T' | b' ') {
        return None;
    }
    let rest = &b[11..];
    let (clock, offset) = match rest.iter().position(|c| matches!(c, b'+' | b'-')) {
        Some(at) => (&rest[..at], Some(&rest[at + 1..])),
        None => (rest, None),
    };
    if let Some(offset) = offset {
        let ok = offset.len() == 5
            && offset[2] == b':'
            && digits(&offset[..2]).is_some_and(|h| h <= 23)
            && digits(&offset[3..]).is_some_and(|m| m <= 59);
        if !ok {
            return None;
        }
    }
    let (whole, fraction) = match clock.iter().position(|c| *c == b'.') {
        Some(at) => (&clock[..at], Some(&clock[at + 1..])),
        None => (clock, None),
    };
    let fields: Vec<&[u8]> = whole.split(|c| *c == b':').collect();
    let ok = (1..=3).contains(&fields.len())
        && fields.iter().all(|f| f.len() == 2 && digits(f).is_some())
        && digits(fields[0]).is_some_and(|h| h <= 23)
        && fields
            .get(1)
            .is_none_or(|m| digits(m).is_some_and(|m| m <= 59))
        && fields
            .get(2)
            .is_none_or(|s| digits(s).is_some_and(|s| s <= 59))
        && fraction
            .is_none_or(|f| fields.len() == 3 && (1..=6).contains(&f.len()) && digits(f).is_some());
    ok.then_some(true)
}

fn selection(value: &Py, at: &str) -> Got<Py> {
    let fields = exactly(
        value,
        &[],
        &[
            "criteria",
            "phrases",
            "topics",
            "informationTypes",
            "dates",
            "filters",
        ],
        at,
    )?;
    let mut out = Vec::new();
    let criteria = get(fields, "criteria");
    if !matches!(criteria, Py::None) {
        text(criteria, &format!("{at}.criteria"), MAX_CRITERIA, true)?;
        out.push(("criteria".to_owned(), criteria.clone()));
    }
    let phrases = get(fields, "phrases");
    if !matches!(phrases, Py::None) {
        let Some(list) = phrases.as_list().filter(|l| l.len() <= MAX_PHRASES) else {
            return refused(format!("{at}.phrases: a list of at most {MAX_PHRASES}"));
        };
        for phrase in list {
            text(phrase, &format!("{at}.phrases"), MAX_PHRASE, false)?;
        }
        out.push(("phrases".to_owned(), phrases.clone()));
    }
    let topics = get(fields, "topics");
    if !matches!(topics, Py::None) {
        let Some(list) = topics.as_list().filter(|l| l.len() <= MAX_TOPICS) else {
            return refused(format!("{at}.topics: a list of at most {MAX_TOPICS} ids"));
        };
        for topic in list {
            matched(Pattern::Turn, topic, &format!("{at}.topics"))?;
        }
        out.push(("topics".to_owned(), topics.clone()));
    }
    let types = get(fields, "informationTypes");
    if !matches!(types, Py::None) {
        let Some(list) = types
            .as_list()
            .filter(|l| l.len() <= INFORMATION_TYPES.len())
        else {
            return refused(format!(
                "{at}.informationTypes: a list of {}",
                words_repr(INFORMATION_TYPES)?
            ));
        };
        let mut got = Vec::with_capacity(list.len());
        for t in list {
            got.push(one_of(
                t,
                &INFORMATION_TYPES,
                &format!("{at}.informationTypes"),
            )?);
        }
        let all = got.len();
        got.sort_unstable();
        got.dedup();
        if got.len() != all {
            return refused(format!("{at}.informationTypes: each type once"));
        }
        out.push(("informationTypes".to_owned(), types.clone()));
    }
    let dates = get(fields, "dates");
    if !matches!(dates, Py::None) {
        let at_dates = format!("{at}.dates");
        let said = exactly(dates, &[], &["after", "before"], &at_dates)?;
        let mut kept = Vec::new();
        for name in ["after", "before"] {
            let one = get(said, name);
            if !matches!(one, Py::None) {
                kept.push((name.to_owned(), date(one, &format!("{at_dates}.{name}"))?));
            }
        }
        out.push(("dates".to_owned(), Py::Dict(kept)));
    }
    let filters = get(fields, "filters");
    if !matches!(filters, Py::None) {
        let Some(map) = as_dict(filters).filter(|m| m.len() <= MAX_FILTERS) else {
            return refused(format!(
                "{at}.filters: a mapping of at most {MAX_FILTERS} entries"
            ));
        };
        for (name, one) in map {
            matched(
                Pattern::Option,
                &Py::str(name),
                &format!("{at}.filters key"),
            )?;
            scalar(one, &format!("{at}.filters.{name}"), MAX_PHRASE)?;
        }
        out.push(("filters".to_owned(), filters.clone()));
    }
    Ok(Py::Dict(out))
}

/// `_when`: five cron fields or an ISO 8601 duration.
fn when(value: &Py, at: &str) -> Got<Py> {
    let said = text(value, at, 120, false)?;
    if !said.is_ascii() {
        // `\d` is any Unicode decimal digit to Python.
        return unsure("a schedule outside ASCII");
    }
    if !(is_cron(said) || is_duration(said)) {
        return refused(format!(
            "{at}: {} is neither five cron fields nor an ISO 8601 duration",
            text_repr(said)?
        ));
    }
    Ok(Py::str(said))
}

/// `[0-9*/,-]+( [0-9*/,-]+){4}`, whole.
fn is_cron(said: &str) -> bool {
    let fields: Vec<&str> = said.split(' ').collect();
    fields.len() == 5
        && fields.iter().all(|f| {
            !f.is_empty()
                && f.bytes()
                    .all(|c| c.is_ascii_digit() || matches!(c, b'*' | b'/' | b',' | b'-'))
        })
}

/// `P(?=\d|T\d)(\d+W)?(\d+D)?(T(?=\d)(\d+H)?(\d+M)?(\d+S)?)?`, whole, of ASCII text.
fn is_duration(said: &str) -> bool {
    let b = said.as_bytes();
    let digit = |at: usize| b.get(at).is_some_and(u8::is_ascii_digit);
    if b.first() != Some(&b'P') || !(digit(1) || (b.get(1) == Some(&b'T') && digit(2))) {
        return false;
    }
    let mut at = 1;
    let unit = |at: &mut usize, letter: u8| {
        let mut end = *at;
        while digit(end) {
            end += 1;
        }
        if end > *at && b.get(end) == Some(&letter) {
            *at = end + 1;
        }
    };
    unit(&mut at, b'W');
    unit(&mut at, b'D');
    if b.get(at) == Some(&b'T') && digit(at + 1) {
        at += 1;
        unit(&mut at, b'H');
        unit(&mut at, b'M');
        unit(&mut at, b'S');
    }
    at == b.len()
}

fn schedule(value: &Py, modes: &[&str], at: &str) -> Got<Py> {
    let fields = exactly(value, &["mode"], &["schedule"], at)?;
    let mode = one_of(get(fields, "mode"), modes, &format!("{at}.mode"))?;
    let mut out = vec![("mode".to_owned(), Py::str(mode))];
    if mode == "scheduled" {
        out.push((
            "schedule".to_owned(),
            when(get(fields, "schedule"), &format!("{at}.schedule"))?,
        ));
    } else if !matches!(get(fields, "schedule"), Py::None) {
        return refused(format!("{at}.schedule: only a scheduled mode has one"));
    }
    Ok(Py::Dict(out))
}

fn activation(value: &Py, at: &str) -> Got<Py> {
    let fields = exactly(value, &["mode"], &["schedule", "event", "condition"], at)?;
    let mode = one_of(get(fields, "mode"), &ACTIVATIONS, &format!("{at}.mode"))?;
    let mut out = vec![("mode".to_owned(), Py::str(mode))];
    for (field, wants) in [
        ("schedule", "scheduled"),
        ("event", "event"),
        ("condition", "condition"),
    ] {
        let said = get(fields, field);
        let at_field = format!("{at}.{field}");
        if mode == wants {
            let got = if field == "schedule" {
                when(said, &at_field)?
            } else {
                Py::str(text(said, &at_field, MAX_NOTE, false)?)
            };
            out.push((field.to_owned(), got));
        } else if !matches!(said, Py::None) {
            return refused(format!(
                "{at_field}: only {} activation has one",
                text_repr(wants)?
            ));
        }
    }
    Ok(Py::Dict(out))
}

/// `_scalars`.
fn scalars(value: &Py, at: &str) -> Got<Py> {
    let Some(map) = as_dict(value).filter(|m| m.len() <= MAX_FILTERS) else {
        return refused(format!("{at}: a mapping of at most {MAX_FILTERS} entries"));
    };
    for (name, one) in map {
        matched(Pattern::Option, &Py::str(name), &format!("{at} key"))?;
        scalar(one, &format!("{at}.{name}"), MAX_NOTE)?;
    }
    Ok(value.clone())
}

fn processing(value: &Py, at: &str) -> Got<Py> {
    let fields = exactly(value, &["operations"], &[], at)?;
    let Some(ops) = get(fields, "operations")
        .as_list()
        .filter(|l| l.len() <= MAX_OPERATIONS)
    else {
        return refused(format!(
            "{at}.operations: a list of at most {MAX_OPERATIONS}, in the order they apply"
        ));
    };
    let mut out = Vec::with_capacity(ops.len());
    for (i, o) in ops.iter().enumerate() {
        let at_op = format!("{at}.operations[{i}]");
        let said = exactly(o, &["op"], &["name", "options"], &at_op)?;
        let op = one_of(get(said, "op"), &OPERATIONS, &format!("{at_op}.op"))?;
        let mut one = vec![("op".to_owned(), Py::str(op))];
        let name = get(said, "name");
        if !matches!(name, Py::None) {
            one.push((
                "name".to_owned(),
                Py::str(text(name, &format!("{at_op}.name"), MAX_LABEL, false)?),
            ));
        }
        let options = get(said, "options");
        if !matches!(options, Py::None) {
            one.push((
                "options".to_owned(),
                scalars(options, &format!("{at_op}.options"))?,
            ));
        }
        out.push(Py::Dict(one));
    }
    Ok(Py::Dict(vec![("operations".to_owned(), Py::List(out))]))
}

fn ai(value: &Py, at: &str) -> Got<Py> {
    let fields = exactly(value, &["mode"], &["runtime", "model", "agent"], at)?;
    let mode = one_of(get(fields, "mode"), &AI_MODES, &format!("{at}.mode"))?;
    const NAMED: [&str; 3] = ["runtime", "model", "agent"];
    if mode == "none" && NAMED.iter().any(|k| !matches!(get(fields, k), Py::None)) {
        return refused(format!("{at}: no AI names no runtime, model or agent"));
    }
    let mut out = vec![("mode".to_owned(), Py::str(mode))];
    for name in NAMED {
        let said = get(fields, name);
        if !matches!(said, Py::None) {
            out.push((
                name.to_owned(),
                Py::str(text(said, &format!("{at}.{name}"), MAX_LABEL, false)?),
            ));
        }
    }
    Ok(Py::Dict(out))
}

fn outputs(value: &Py, at: &str) -> Got<Py> {
    let Some(list) = value.as_list().filter(|l| l.len() <= MAX_OUTPUTS) else {
        return refused(format!("{at}: a list of at most {MAX_OUTPUTS}"));
    };
    let mut got = Vec::with_capacity(list.len());
    for x in list {
        got.push(one_of(x, &OUTPUTS, at)?);
    }
    let all = got.len();
    got.sort_unstable();
    got.dedup();
    if got.len() != all {
        return refused(format!("{at}: each output once"));
    }
    Ok(value.clone())
}

fn destinations(value: &Py, at: &str) -> Got<Py> {
    let Some(list) = value.as_list().filter(|l| l.len() <= MAX_DESTINATIONS) else {
        return refused(format!("{at}: a list of at most {MAX_DESTINATIONS}"));
    };
    let mut out = Vec::with_capacity(list.len());
    for (i, d) in list.iter().enumerate() {
        let at_d = format!("{at}[{i}]");
        let said = exactly(d, &["kind"], &["ref"], &at_d)?;
        let kind = one_of(get(said, "kind"), &DESTINATIONS, &format!("{at_d}.kind"))?;
        let mut one = vec![("kind".to_owned(), Py::str(kind))];
        let reference = get(said, "ref");
        if !matches!(reference, Py::None) {
            one.push((
                "ref".to_owned(),
                Py::str(text(reference, &format!("{at_d}.ref"), MAX_KEY, false)?),
            ));
        }
        out.push(Py::Dict(one));
    }
    Ok(Py::List(out))
}

fn identity(value: &Py, at: &str) -> Got<Py> {
    let fields = exactly(value, &[], &["name"], at)?;
    let mut out = Vec::new();
    let name = get(fields, "name");
    if !matches!(name, Py::None) {
        out.push((
            "name".to_owned(),
            Py::str(text(name, &format!("{at}.name"), MAX_NAME, false)?),
        ));
    }
    Ok(Py::Dict(out))
}

fn presentation(value: &Py, at: &str) -> Got<Py> {
    let fields = exactly(value, &["renderer"], &["theme"], at)?;
    let renderer = one_of(
        get(fields, "renderer"),
        &RENDERERS,
        &format!("{at}.renderer"),
    )?;
    let mut out = vec![("renderer".to_owned(), Py::str(renderer))];
    let theme = get(fields, "theme");
    if !matches!(theme, Py::None) {
        out.push((
            "theme".to_owned(),
            Py::str(one_of(theme, &THEMES, &format!("{at}.theme"))?),
        ));
    }
    Ok(Py::Dict(out))
}

/// `facet(name, v, where)`.
fn facet(name: &str, value: &Py, at: &str) -> Got<Py> {
    match name {
        "sources" => sources(value, at),
        "selection" => selection(value, at),
        "collection" => schedule(value, &COLLECTION_MODES, at),
        "synthesis" => schedule(value, &SYNTHESIS_MODES, at),
        "notifications" => {
            let fields = exactly(value, &NOTIFICATIONS, &[], at)?;
            let mut out = Vec::with_capacity(3);
            for k in NOTIFICATIONS {
                let said = get(fields, k);
                if !matches!(said, Py::Bool(_)) {
                    return refused(format!("{at}.{k}: true or false"));
                }
                out.push((k.to_owned(), said.clone()));
            }
            Ok(Py::Dict(out))
        }
        "activation" => activation(value, at),
        "processing" => processing(value, at),
        "ai" => ai(value, at),
        "outputs" => outputs(value, at),
        "destinations" => destinations(value, at),
        "identity" => identity(value, at),
        _ => presentation(value, at),
    }
}

/// An integer `json.loads` would have refused to read: Python never got this far.
fn holds_an_unreadable_int(value: &Py) -> bool {
    match value {
        Py::Int(digits) => digits.trim_start_matches('-').len() > INT_DIGITS_MOST,
        Py::List(items) => items.iter().any(holds_an_unreadable_int),
        Py::Dict(items) => items.iter().any(|(_, v)| holds_an_unreadable_int(v)),
        _ => false,
    }
}

/// `schema.magnet_config(c, where)`: the config, every facet checked and normalised, or the
/// `Refused` words.
pub fn magnet_config(value: &Py, at: &str) -> Result<Py, Schema> {
    if holds_an_unreadable_int(value) {
        return unsure("an integer json.loads refuses");
    }
    let keys = [
        "id",
        "sources",
        "selection",
        "collection",
        "synthesis",
        "notifications",
        "presentation",
    ];
    let mut optional: Vec<&str> = MORE_FACETS.to_vec();
    optional.extend(OWN_FIELDS);
    let fields = exactly(value, &keys, &optional, at)?;
    let id = matched(Pattern::MagnetId, get(fields, "id"), &format!("{at}.id"))?;
    let mut out = vec![("id".to_owned(), Py::str(id))];
    for name in FACETS {
        out.push((
            name.to_owned(),
            facet(name, get(fields, name), &format!("{at}.{name}"))?,
        ));
    }
    for name in MORE_FACETS {
        let said = get(fields, name);
        if !matches!(said, Py::None) {
            out.push((name.to_owned(), facet(name, said, &format!("{at}.{name}"))?));
        }
    }
    if has(fields, "conversation") {
        let said = get(fields, "conversation");
        let got = match said {
            Py::None => Py::None,
            _ => Py::str(matched(Pattern::Turn, said, &format!("{at}.conversation"))?),
        };
        out.push(("conversation".to_owned(), got));
    }
    if has(fields, "schema_version") {
        let said = get(fields, "schema_version");
        let readable = match said {
            Py::Int(digits) => digits
                .parse::<i64>()
                .is_ok_and(|v| (1..=SCHEMA_VERSION).contains(&v)),
            _ => false,
        };
        if !readable {
            return refused(format!(
                "{at}.schema_version: {} is not one this build reads (1..{SCHEMA_VERSION})",
                repr(said)?
            ));
        }
        out.push(("schema_version".to_owned(), said.clone()));
    }
    Ok(Py::Dict(out))
}

/// `mentis.magnet.checked(mid, data)`: the definition as a config, without its `schema_version`
/// (`wire`), or the `Unreadable` words.
pub fn checked(mid: &str, data: &Py) -> Result<Py, Schema> {
    let got = match magnet_config(data, &format!("definition {mid}")) {
        Ok(got) => got,
        Err(Schema::Refused(words)) => {
            return refused(format!("the Magnet definition {mid} is not one: {words}"));
        }
        Err(unsure) => return Err(unsure),
    };
    let id = got.get("id").cloned().unwrap_or(Py::None);
    if id.as_str() != Some(mid) {
        return refused(format!("the Magnet definition {mid} names {}", repr(&id)?));
    }
    let Py::Dict(mut fields) = got else {
        unreachable!("a config is a mapping")
    };
    fields.retain(|(name, _)| name != "schema_version");
    Ok(Py::Dict(fields))
}

/// `mentis.magnet.read(root, mid)` from the file's bytes, for a `mid` already known to be a
/// Magnet id: the wire config, or the `Unreadable` words.
pub fn definition(mid: &str, raw: &[u8]) -> Result<Py, Schema> {
    let unreadable = |kind: &str| format!("the Magnet definition {mid} could not be read: {kind}");
    let Ok(text) = std::str::from_utf8(raw) else {
        return refused(unreadable("UnicodeDecodeError"));
    };
    if text.starts_with('\u{feff}') {
        return refused(unreadable("JSONDecodeError"));
    }
    let Some(data) = pyjson::loads(text) else {
        // Python's error, or a value this parser can't hold: only Python can say which.
        return unsure("a file json.loads reads, or raises on, as only Python can say");
    };
    checked(mid, &data)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations_and_cron_are_matched_whole() {
        for yes in ["PT1H", "P1D", "P2W", "P1DT2H3M4S", "PT10M", "P1W2D", "PT5S"] {
            assert!(is_duration(yes), "{yes}");
        }
        for no in [
            "P", "PT", "P1", "PT1", "P1H", "PT1D", "P1DT", "1D", "P1D2W", "PT1H2H",
        ] {
            assert!(!is_duration(no), "{no}");
        }
        assert!(is_cron("0 * * * 1-5"));
        assert!(is_cron("*/5 0,12 1 1 *"));
        assert!(!is_cron("0 * * *"));
        assert!(!is_cron("0  * * * *"));
        assert!(!is_cron("0 * * * * *"));
        assert!(!is_cron("a * * * *"));
    }

    #[test]
    fn iso_dates_this_is_sure_of() {
        assert_eq!(iso_date("2026-11-01"), Some(true));
        assert_eq!(iso_date("2024-02-29"), Some(true));
        assert_eq!(iso_date("2026-02-29"), Some(false));
        assert_eq!(iso_date("0000-01-01"), Some(false));
        assert_eq!(iso_date("2026-11-01T10:00:00.123+00:00"), Some(true));
        assert_eq!(iso_date("yesterday"), Some(false));
        assert_eq!(iso_date("2026-1"), Some(false));
        assert_eq!(iso_date("20261101"), None);
        assert_eq!(iso_date("2026-11-01T24:00"), None);
    }
}
