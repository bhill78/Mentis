//! `mentis.magnet.schema.magnet_config` and `mentis.magnet.checked`: what a Magnet definition may
//! say, checked as Python checks it, in Python's words. THE ONE NATIVE DEFINITION CHECK: activation
//! (`front::activate`) and the managed-request check (`message_context`) both read a definition
//! through [`definition`], and nothing else decides whether a definition is one.
//!
//! Three answers, never a guess: the config as Python returns it (`wire(checked(...))`, key order
//! and all), the words Python refuses it with, or [`Schema::Unsure`] where this can't be certain
//! of either -- a `repr` of a character only Python's Unicode tables place, a date outside ASCII,
//! a file holding a lone surrogate or nesting deeper than `pyjson` holds. Where Python's own
//! words vary from process to process (a set iterated in hash order) this gives one of them.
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
    if let Some(shown) = pyjson::repr(text) {
        return Ok(shown);
    }
    // `str.__repr__` beyond printable ASCII: a character is shown as itself where
    // `str.isprintable()` holds, else escaped. This is certain of letters and digits (printable)
    // and of controls and separators (not); any other character only Python's Unicode tables
    // decide.
    let quote = if text.contains('\'') && !text.contains('"') {
        '"'
    } else {
        '\''
    };
    let mut out = String::with_capacity(text.len() + 2);
    out.push(quote);
    for c in text.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            c if c == quote => {
                out.push('\\');
                out.push(c);
            }
            ' '..='~' => out.push(c),
            c if c.is_ascii() || (c.is_control() || (c.is_whitespace() && c != ' ')) => {
                let n = u32::from(c);
                out.push_str(&if n <= 0xff {
                    format!("\\x{n:02x}")
                } else if n <= 0xffff {
                    format!("\\u{n:04x}")
                } else {
                    format!("\\U{n:08x}")
                });
            }
            c if c.is_alphanumeric() && settled(c) => out.push(c),
            _ => return unsure("the repr of a character only Python's Unicode tables place"),
        }
    }
    out.push(quote);
    Ok(out)
}

/// Blocks whose letters and digits were all assigned long before Python 3.12's Unicode 15.0, so
/// Rust's newer tables and Python's agree on them (Latin, Greek, Cyrillic, kana, CJK, Hangul).
fn settled(c: char) -> bool {
    matches!(
        u32::from(c),
        0x00A0..=0x052F | 0x1E00..=0x1FFF | 0x3040..=0x30FF | 0x4E00..=0x9FFF | 0xAC00..=0xD7A3
    )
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

/// `MAGNET_ID.fullmatch(text)`.
pub fn is_magnet_id(text: &str) -> bool {
    fullmatch(Pattern::MagnetId, text)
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
    // `("kind", *need)`: `need` is a set, iterated in hash order, which `PYTHONHASHSEED` changes
    // from one process to the next. Where two of its names are missing, which Python names first
    // is not one answer but either; this names them in `SOURCE_KINDS` order.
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

fn days_in(year: i64, month: i64) -> i64 {
    match month {
        2 if is_leap(year) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

fn is_leap(year: i64) -> bool {
    year % 4 == 0 && (year % 100 != 0 || year % 400 == 0)
}

/// `ymd_to_ord`, for a year of at least 1.
fn ymd_to_ord(year: i64, month: i64, day: i64) -> i64 {
    let y = year - 1;
    let before_month: i64 = (1..month).map(|m| days_in(year, m)).sum();
    y * 365 + y / 4 - y / 100 + y / 400 + before_month + day
}

/// The year `ord_to_ymd(ordinal)` names.
fn ord_year(ordinal: i64) -> i64 {
    let n = ordinal - 1;
    let (n400, n) = (n.div_euclid(146_097), n.rem_euclid(146_097));
    let (n100, n) = (n / 36_524, n % 36_524);
    let (n4, n) = (n / 1_461, n % 1_461);
    let n1 = n / 365;
    let year = n400 * 400 + 1 + n100 * 100 + n4 * 4 + n1;
    if n1 == 4 || n100 == 4 { year - 1 } else { year }
}

/// `iso_to_ymd`: the year an ISO year, week and weekday land in, if the week and weekday are
/// ones (a date reached by ordinal is a real one: only its year can be out of range).
fn iso_year_reached(year: i64, week: i64, day: i64) -> Option<i64> {
    if year == 0 {
        // Python's C reckons year 0 with truncating division; whatever it reaches is before
        // year 1, which `datetime` refuses.
        return Some(0);
    }
    let first_day = ymd_to_ord(year, 1, 1);
    let first_weekday = (first_day + 6) % 7;
    if !(1..53).contains(&week) {
        let long = week == 53 && (first_weekday == 3 || (first_weekday == 2 && is_leap(year)));
        if !long {
            return None;
        }
    }
    if !(1..8).contains(&day) {
        return None;
    }
    let mut monday = first_day - first_weekday;
    if first_weekday > 3 {
        monday += 7;
    }
    Some(ord_year(monday + (week - 1) * 7 + day - 1))
}

/// The C reader's view of the text: its bytes, then the terminating NUL.
struct Cstr<'a>(&'a [u8]);

impl Cstr<'_> {
    fn at(&self, i: usize) -> u8 {
        self.0.get(i).copied().unwrap_or(0)
    }

    /// `parse_digits(p, &var, n)`: the next `n` bytes as a number, where all are digits.
    fn digits(&self, p: usize, n: usize) -> Option<(usize, i64)> {
        let mut value = 0;
        for i in p..p + n {
            let c = self.at(i);
            if !c.is_ascii_digit() {
                return None;
            }
            value = value * 10 + i64::from(c - b'0');
        }
        Some((p + n, value))
    }

    /// `_find_isoformat_datetime_separator`, for a text of at least seven bytes.
    fn separator(&self) -> Option<usize> {
        let len = self.0.len();
        if len == 7 {
            return Some(7);
        }
        if self.at(4) == b'-' {
            if self.at(5) != b'W' {
                return Some(10);
            }
            if len > 8 && self.at(8) == b'-' {
                if len == 9 {
                    return None;
                }
                if len > 10 && self.at(10).is_ascii_digit() {
                    return Some(8);
                }
                return Some(10);
            }
            return Some(8);
        }
        if self.at(4) != b'W' {
            return Some(8);
        }
        let mut idx = 7;
        while idx < len && self.at(idx).is_ascii_digit() {
            idx += 1;
        }
        Some(if idx < 9 {
            idx
        } else if idx % 2 == 0 {
            7
        } else {
            8
        })
    }

    /// `parse_isoformat_date(dtstr, len, ...)`: `(year, month, day)` if it parses; a week date
    /// answers the year it lands in and a day that is always real.
    fn date(&self, len: usize) -> Option<(i64, i64, i64)> {
        let (mut p, year) = self.digits(0, 4)?;
        let uses_separator = self.at(p) == b'-';
        if uses_separator {
            p += 1;
        }
        if self.at(p) == b'W' {
            let (mut p, week) = self.digits(p + 1, 2)?;
            let day = if p < len {
                if uses_separator {
                    if self.at(p) != b'-' {
                        return None;
                    }
                    p += 1;
                }
                self.digits(p, 1)?.1
            } else {
                1
            };
            return Some((iso_year_reached(year, week, day)?, 1, 1));
        }
        let (mut p, month) = self.digits(p, 2)?;
        if uses_separator {
            if self.at(p) != b'-' {
                return None;
            }
            p += 1;
        }
        let (_, day) = self.digits(p, 2)?;
        Some((year, month, day))
    }

    /// `parse_hh_mm_ss_ff(p, end, ...)`: whether it returned 1 (not at the text's end), the
    /// hours, minutes and seconds, and the microseconds; `None` where it returns an error.
    fn clock(&self, mut p: usize, end: usize) -> Option<(bool, [i64; 3], i64)> {
        let mut vals = [0; 3];
        let mut has_separator = true;
        for i in 0..3 {
            let (q, v) = self.digits(p, 2)?;
            vals[i] = v;
            let c = self.at(q);
            p = q + 1;
            if i == 0 {
                has_separator = c == b':';
            }
            if p >= end {
                return Some((c != 0, vals, 0));
            } else if has_separator && c == b':' {
                continue;
            } else if c == b'.' || c == b',' {
                break;
            } else if !has_separator {
                p -= 1;
            } else {
                return None;
            }
        }
        let to_parse = (end - p).min(6);
        let (mut q, mut micro) = self.digits(p, to_parse)?;
        for _ in to_parse..6 {
            micro *= 10;
        }
        while self.at(q).is_ascii_digit() {
            q += 1;
        }
        Some((self.at(q) != 0, vals, micro))
    }
}

/// Whether `datetime.fromisoformat(said)` (CPython 3.12's C reader, ported step for step) reads
/// `said`: `Some(true)` or `Some(false)` for any ASCII text without a NUL; `None` for text
/// outside ASCII (3.12 rewrites some separators before reading it) or holding a NUL (which its
/// C reader takes for the end).
pub fn iso_date(said: &str) -> Option<bool> {
    let b = said.as_bytes();
    if said.chars().count() < 7 || !b[..4].iter().all(u8::is_ascii_digit) {
        return Some(false);
    }
    if !said.is_ascii() || b.contains(&0) {
        return None;
    }
    let s = Cstr(b);
    let len = b.len();
    let Some(separator) = s.separator() else {
        return Some(false);
    };
    let Some((year, month, day)) = s.date(separator) else {
        return Some(false);
    };
    let real_day = (1..=9999).contains(&year)
        && (1..=12).contains(&month)
        && day >= 1
        && day <= days_in(year, month);
    if len <= separator {
        return Some(real_day);
    }
    // `parse_isoformat_time(p + separator + 1, len - separator - 1, ...)`.
    let start = separator + 1;
    let mut zone = start;
    loop {
        if matches!(s.at(zone), b'Z' | b'+' | b'-') {
            break;
        }
        zone += 1;
        if zone >= len {
            break;
        }
    }
    let Some((rest, [hour, minute, second], _)) = s.clock(start, zone) else {
        return Some(false);
    };
    let mut offset_ok = true;
    if zone >= len {
        if rest {
            return Some(false);
        }
    } else if s.at(zone) == b'Z' {
        if s.at(zone + 1) != 0 {
            return Some(false);
        }
    } else {
        let Some((rest, [h, m, sec], micro)) = s.clock(zone + 1, len) else {
            return Some(false);
        };
        if rest {
            return Some(false);
        }
        // `timezone(timedelta(...))`: strictly within a day either way.
        offset_ok = (h * 3600 + m * 60 + sec) * 1_000_000 + micro < 86_400 * 1_000_000;
    }
    Some(real_day && hour <= 23 && minute <= 59 && second <= 59 && offset_ok)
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
pub fn holds_an_unreadable_int(value: &Py) -> bool {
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
        // Python's error, or a value `pyjson` can't hold: what `json.loads` meets first decides.
        let mut scan = Scan {
            b: text.as_bytes(),
            at: 0,
        };
        return match scan.document() {
            Err(Fault::Raises(kind)) => refused(unreadable(kind)),
            Err(Fault::CantHold) | Ok(()) => {
                unsure("a file json.loads reads, or raises on, as only Python can say")
            }
        };
    };
    checked(mid, &data)
}

/// The first thing `json.loads` meets in a file `pyjson::loads` gave nothing for.
enum Fault {
    /// What Python raises there (`JSONDecodeError`, or `ValueError` for an int past
    /// `sys.get_int_max_str_digits()`).
    Raises(&'static str),
    /// Something Python reads and `pyjson` doesn't hold: a lone surrogate, or nesting past its
    /// depth. Python reads on, so what it says of the file is its own.
    CantHold,
}

/// `pyjson::loads`'s grammar (which is `json.loads`'s), scanned for its first fault in the order
/// Python's scanner meets them.
struct Scan<'a> {
    b: &'a [u8],
    at: usize,
}

const SYNTAX: Fault = Fault::Raises("JSONDecodeError");
/// `pyjson`'s `MOST_DEPTH`.
const PYJSON_DEPTH: usize = 200;

impl Scan<'_> {
    fn peek(&self) -> Option<u8> {
        self.b.get(self.at).copied()
    }

    fn space(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.at += 1;
        }
    }

    fn word(&mut self, word: &[u8]) -> Result<(), Fault> {
        if self.b[self.at..].starts_with(word) {
            self.at += word.len();
            Ok(())
        } else {
            Err(SYNTAX)
        }
    }

    fn document(&mut self) -> Result<(), Fault> {
        self.space();
        self.value(0)?;
        self.space();
        if self.at == self.b.len() {
            Ok(())
        } else {
            Err(SYNTAX)
        }
    }

    fn value(&mut self, depth: usize) -> Result<(), Fault> {
        if depth > PYJSON_DEPTH {
            return Err(Fault::CantHold);
        }
        match self.peek().ok_or(SYNTAX)? {
            b'"' => self.string(),
            b'{' => self.object(depth),
            b'[' => self.array(depth),
            b'n' => self.word(b"null"),
            b't' => self.word(b"true"),
            b'f' => self.word(b"false"),
            b'N' => self.word(b"NaN"),
            b'I' => self.word(b"Infinity"),
            b'-' if self.b[self.at..].starts_with(b"-Infinity") => self.word(b"-Infinity"),
            b'-' | b'0'..=b'9' => self.number(),
            _ => Err(SYNTAX),
        }
    }

    fn digits(&mut self) -> usize {
        let start = self.at;
        while self.peek().is_some_and(|c| c.is_ascii_digit()) {
            self.at += 1;
        }
        self.at - start
    }

    fn number(&mut self) -> Result<(), Fault> {
        if self.peek() == Some(b'-') {
            self.at += 1;
        }
        let whole = match self.peek() {
            Some(b'0') => {
                self.at += 1;
                1
            }
            Some(b'1'..=b'9') => self.digits(),
            _ => return Err(SYNTAX),
        };
        let mut is_float = false;
        if self.peek() == Some(b'.') && self.b.get(self.at + 1).is_some_and(u8::is_ascii_digit) {
            is_float = true;
            self.at += 1;
            self.digits();
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            let mut past = self.at + 1;
            if matches!(self.b.get(past), Some(b'+' | b'-')) {
                past += 1;
            }
            if self.b.get(past).is_some_and(u8::is_ascii_digit) {
                is_float = true;
                self.at = past;
                self.digits();
            }
        }
        if !is_float && whole > INT_DIGITS_MOST {
            return Err(Fault::Raises("ValueError"));
        }
        Ok(())
    }

    fn hex4(&mut self) -> Result<u32, Fault> {
        let four = self.b.get(self.at..self.at + 4).ok_or(SYNTAX)?;
        if !four.iter().all(u8::is_ascii_hexdigit) {
            return Err(SYNTAX);
        }
        self.at += 4;
        Ok(four.iter().fold(0, |n, c| {
            n * 16 + char::from(*c).to_digit(16).expect("a hex digit")
        }))
    }

    fn string(&mut self) -> Result<(), Fault> {
        self.at += 1;
        loop {
            match self.peek().ok_or(SYNTAX)? {
                b'"' => {
                    self.at += 1;
                    return Ok(());
                }
                b'\\' => {
                    self.at += 1;
                    let escape = self.peek().ok_or(SYNTAX)?;
                    self.at += 1;
                    match escape {
                        b'"' | b'\\' | b'/' | b'b' | b'f' | b'n' | b'r' | b't' => {}
                        b'u' => {
                            let first = self.hex4()?;
                            if (0xd800..0xe000).contains(&first) {
                                // A pair is one character to both; a lone half Python reads and
                                // `pyjson` can't hold.
                                let pair = (0xd800..0xdc00).contains(&first)
                                    && self.b[self.at..].starts_with(b"\\u")
                                    && {
                                        self.at += 2;
                                        self.hex4()
                                            .is_ok_and(|second| (0xdc00..0xe000).contains(&second))
                                    };
                                if !pair {
                                    return Err(Fault::CantHold);
                                }
                            }
                        }
                        _ => return Err(SYNTAX),
                    }
                }
                // `strict=True`: a control character in a string raises.
                0..=0x1f => return Err(SYNTAX),
                _ => self.at += 1,
            }
        }
    }

    fn array(&mut self, depth: usize) -> Result<(), Fault> {
        self.at += 1;
        self.space();
        if self.peek() == Some(b']') {
            self.at += 1;
            return Ok(());
        }
        loop {
            self.space();
            self.value(depth + 1)?;
            self.space();
            match self.peek().ok_or(SYNTAX)? {
                b',' => self.at += 1,
                b']' => {
                    self.at += 1;
                    return Ok(());
                }
                _ => return Err(SYNTAX),
            }
        }
    }

    fn object(&mut self, depth: usize) -> Result<(), Fault> {
        self.at += 1;
        self.space();
        if self.peek() == Some(b'}') {
            self.at += 1;
            return Ok(());
        }
        loop {
            self.space();
            if self.peek() != Some(b'"') {
                return Err(SYNTAX);
            }
            self.string()?;
            self.space();
            if self.peek() != Some(b':') {
                return Err(SYNTAX);
            }
            self.at += 1;
            self.space();
            self.value(depth + 1)?;
            self.space();
            match self.peek().ok_or(SYNTAX)? {
                b',' => self.at += 1,
                b'}' => {
                    self.at += 1;
                    return Ok(());
                }
                _ => return Err(SYNTAX),
            }
        }
    }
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
        assert_eq!(iso_date("20261101"), Some(true));
        assert_eq!(iso_date("2026W011"), Some(true));
        assert_eq!(iso_date("2026-W53"), Some(true));
        assert_eq!(iso_date("9999-W52-7"), Some(false));
        assert_eq!(iso_date("2026-01-01T10:00:00.+05:00"), Some(true));
        assert_eq!(iso_date("2026-01-01T10:00:00+24:00"), Some(false));
        assert_eq!(iso_date("2026-01-01\u{e9}10:00"), None);
        assert_eq!(iso_date("2026-11-01T24:00"), Some(false));
    }
}
