//! JSON exactly as the Python bridge reads and writes it: `json.loads`, and `json.dumps` with its
//! defaults (`ensure_ascii`, `", "`/`": "`), with `indent=1`, and `outbox.canonical`'s sorted,
//! compact, non-ASCII form.
//!
//! **Strings are UTF-16 code units,** as Python's `json` sees them: `\ud83d\ude00` and a lone
//! `\udc80` both load and dump back unchanged, and `ensure_ascii` escapes exactly the units Python
//! escapes. A Rust `String` could hold neither a lone surrogate nor tell the two spellings apart.
//! Key order is insertion order, a repeated key keeps its first place and its last value, as a
//! `dict` does. Integers are kept as their digits (`int` has no limit), floats as `f64` with
//! `float.__repr__`'s spelling.

use std::fmt::Write as _;

#[derive(Clone, Debug, PartialEq)]
pub enum V {
    Null,
    Bool(bool),
    /// The digits of an `int`, normalised as `str(int(text))` writes them.
    Int(String),
    Float(f64),
    Str(Vec<u16>),
    List(Vec<V>),
    Dict(Vec<(Vec<u16>, V)>),
}

pub fn s(text: &str) -> V {
    V::Str(text.encode_utf16().collect())
}

impl V {
    pub fn get(&self, key: &str) -> Option<&V> {
        let want: Vec<u16> = key.encode_utf16().collect();
        match self {
            V::Dict(items) => items.iter().find(|(k, _)| *k == want).map(|(_, v)| v),
            _ => None,
        }
    }

    /// `d[key] = value`.
    pub fn set(&mut self, key: &str, value: V) {
        let want: Vec<u16> = key.encode_utf16().collect();
        if let V::Dict(items) = self {
            match items.iter_mut().find(|(k, _)| *k == want) {
                Some(found) => found.1 = value,
                None => items.push((want, value)),
            }
        }
    }

    pub fn remove(&mut self, key: &str) -> Option<V> {
        let want: Vec<u16> = key.encode_utf16().collect();
        if let V::Dict(items) = self {
            let at = items.iter().position(|(k, _)| *k == want)?;
            return Some(items.remove(at).1);
        }
        None
    }

    pub fn is_dict(&self) -> bool {
        matches!(self, V::Dict(_))
    }

    /// The text of a `str`, lossily where it holds a lone surrogate.
    pub fn as_text(&self) -> Option<String> {
        match self {
            V::Str(units) => Some(String::from_utf16_lossy(units)),
            _ => None,
        }
    }

    /// `bool(value)`.
    pub fn truthy(&self) -> bool {
        match self {
            V::Null => false,
            V::Bool(b) => *b,
            V::Int(d) => d != "0",
            V::Float(f) => *f != 0.0,
            V::Str(u) => !u.is_empty(),
            V::List(i) => !i.is_empty(),
            V::Dict(i) => !i.is_empty(),
        }
    }
}

// -- loads ------------------------------------------------------------------------------------------

/// `json.loads(text)`, or `None` where it raises.
pub fn loads(text: &str) -> Option<V> {
    let mut p = Parser {
        b: text.as_bytes(),
        t: text,
        at: 0,
        depth: 0,
    };
    p.space();
    let v = p.value()?;
    p.space();
    (p.at == p.b.len()).then_some(v)
}

struct Parser<'a> {
    b: &'a [u8],
    t: &'a str,
    at: usize,
    depth: usize,
}

/// Python's recursion limit makes `json.loads` raise long before this; nothing a door says nests so.
const MOST_DEPTH: usize = 900;

impl Parser<'_> {
    fn space(&mut self) {
        while self.at < self.b.len() && matches!(self.b[self.at], b' ' | b'\t' | b'\n' | b'\r') {
            self.at += 1;
        }
    }

    fn eat(&mut self, word: &str) -> bool {
        if self.t[self.at..].starts_with(word) {
            self.at += word.len();
            true
        } else {
            false
        }
    }

    fn value(&mut self) -> Option<V> {
        let c = *self.b.get(self.at)?;
        match c {
            b'"' => self.string().map(V::Str),
            b'{' => self.dict(),
            b'[' => self.list(),
            b'n' if self.eat("null") => Some(V::Null),
            b't' if self.eat("true") => Some(V::Bool(true)),
            b'f' if self.eat("false") => Some(V::Bool(false)),
            b'N' if self.eat("NaN") => Some(V::Float(f64::NAN)),
            b'I' if self.eat("Infinity") => Some(V::Float(f64::INFINITY)),
            b'-' if self.eat("-Infinity") => Some(V::Float(f64::NEG_INFINITY)),
            b'-' | b'0'..=b'9' => self.number(),
            _ => None,
        }
    }

    fn number(&mut self) -> Option<V> {
        let start = self.at;
        if self.b.get(self.at) == Some(&b'-') {
            self.at += 1;
        }
        match self.b.get(self.at) {
            Some(b'0') => self.at += 1,
            Some(b'1'..=b'9') => {
                while matches!(self.b.get(self.at), Some(b'0'..=b'9')) {
                    self.at += 1;
                }
            }
            _ => return None,
        }
        let int_end = self.at;
        let mut float = false;
        if self.b.get(self.at) == Some(&b'.')
            && matches!(self.b.get(self.at + 1), Some(b'0'..=b'9'))
        {
            float = true;
            self.at += 1;
            while matches!(self.b.get(self.at), Some(b'0'..=b'9')) {
                self.at += 1;
            }
        }
        if matches!(self.b.get(self.at), Some(b'e' | b'E')) {
            let mut look = self.at + 1;
            if matches!(self.b.get(look), Some(b'+' | b'-')) {
                look += 1;
            }
            if matches!(self.b.get(look), Some(b'0'..=b'9')) {
                float = true;
                self.at = look;
                while matches!(self.b.get(self.at), Some(b'0'..=b'9')) {
                    self.at += 1;
                }
            }
        }
        let text = &self.t[start..self.at];
        if float {
            text.parse::<f64>().ok().map(V::Float)
        } else {
            let digits = &self.t[start..int_end];
            Some(V::Int(if digits == "-0" {
                "0".to_owned()
            } else {
                digits.to_owned()
            }))
        }
    }

    fn string(&mut self) -> Option<Vec<u16>> {
        self.at += 1;
        let mut out = Vec::new();
        loop {
            let c = *self.b.get(self.at)?;
            match c {
                b'"' => {
                    self.at += 1;
                    return Some(out);
                }
                b'\\' => {
                    let e = *self.b.get(self.at + 1)?;
                    self.at += 2;
                    match e {
                        b'"' => out.push(0x22),
                        b'\\' => out.push(0x5c),
                        b'/' => out.push(0x2f),
                        b'b' => out.push(0x08),
                        b'f' => out.push(0x0c),
                        b'n' => out.push(0x0a),
                        b'r' => out.push(0x0d),
                        b't' => out.push(0x09),
                        b'u' => {
                            let hex = self.t.get(self.at..self.at + 4)?;
                            if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                                return None;
                            }
                            out.push(u16::from_str_radix(hex, 16).ok()?);
                            self.at += 4;
                        }
                        _ => return None,
                    }
                }
                0..=0x1f => return None,
                _ => {
                    let ch = self.t[self.at..].chars().next()?;
                    let mut buf = [0u16; 2];
                    out.extend_from_slice(ch.encode_utf16(&mut buf));
                    self.at += ch.len_utf8();
                }
            }
        }
    }

    fn list(&mut self) -> Option<V> {
        self.depth += 1;
        if self.depth > MOST_DEPTH {
            return None;
        }
        self.at += 1;
        let mut items = Vec::new();
        self.space();
        if self.b.get(self.at) == Some(&b']') {
            self.at += 1;
            self.depth -= 1;
            return Some(V::List(items));
        }
        loop {
            self.space();
            items.push(self.value()?);
            self.space();
            match self.b.get(self.at)? {
                b',' => self.at += 1,
                b']' => {
                    self.at += 1;
                    self.depth -= 1;
                    return Some(V::List(items));
                }
                _ => return None,
            }
        }
    }

    fn dict(&mut self) -> Option<V> {
        self.depth += 1;
        if self.depth > MOST_DEPTH {
            return None;
        }
        self.at += 1;
        let mut items: Vec<(Vec<u16>, V)> = Vec::new();
        self.space();
        if self.b.get(self.at) == Some(&b'}') {
            self.at += 1;
            self.depth -= 1;
            return Some(V::Dict(items));
        }
        loop {
            self.space();
            if self.b.get(self.at) != Some(&b'"') {
                return None;
            }
            let key = self.string()?;
            self.space();
            if self.b.get(self.at) != Some(&b':') {
                return None;
            }
            self.at += 1;
            self.space();
            let value = self.value()?;
            match items.iter_mut().find(|(k, _)| *k == key) {
                Some(found) => found.1 = value,
                None => items.push((key, value)),
            }
            self.space();
            match self.b.get(self.at)? {
                b',' => self.at += 1,
                b'}' => {
                    self.at += 1;
                    self.depth -= 1;
                    return Some(V::Dict(items));
                }
                _ => return None,
            }
        }
    }
}

// -- dumps ------------------------------------------------------------------------------------------

/// `json.dumps(value)`.
pub fn dumps(v: &V) -> String {
    let mut out = String::new();
    write(v, &mut out, &Style::DEFAULT, 0);
    out
}

/// `json.dumps(value, indent=1)`.
pub fn dumps_indent1(v: &V) -> String {
    let mut out = String::new();
    write(v, &mut out, &Style::INDENT1, 0);
    out
}

/// `json.dumps(value, ensure_ascii=False)`: an outbox line.
pub fn dumps_unicode(v: &V) -> String {
    let mut out = String::new();
    write(v, &mut out, &Style::UNICODE, 0);
    out
}

/// `outbox.canonical`: `json.dumps(v, sort_keys=True, ensure_ascii=False, separators=(",", ":"))`.
pub fn canonical(v: &V) -> String {
    let mut out = String::new();
    write(v, &mut out, &Style::CANONICAL, 0);
    out
}

struct Style {
    ascii: bool,
    indent: Option<usize>,
    item: &'static str,
    key: &'static str,
    sort: bool,
}

impl Style {
    const DEFAULT: Style = Style {
        ascii: true,
        indent: None,
        item: ", ",
        key: ": ",
        sort: false,
    };
    const INDENT1: Style = Style {
        ascii: true,
        indent: Some(1),
        item: ",",
        key: ": ",
        sort: false,
    };
    const UNICODE: Style = Style {
        ascii: false,
        indent: None,
        item: ", ",
        key: ": ",
        sort: false,
    };
    const CANONICAL: Style = Style {
        ascii: false,
        indent: None,
        item: ",",
        key: ":",
        sort: true,
    };
}

fn newline(out: &mut String, style: &Style, level: usize) {
    if let Some(n) = style.indent {
        out.push('\n');
        for _ in 0..n * level {
            out.push(' ');
        }
    }
}

fn write(v: &V, out: &mut String, style: &Style, level: usize) {
    match v {
        V::Null => out.push_str("null"),
        V::Bool(true) => out.push_str("true"),
        V::Bool(false) => out.push_str("false"),
        V::Int(d) => out.push_str(d),
        V::Float(f) => out.push_str(&float_repr(*f)),
        V::Str(u) => write_str(u, out, style.ascii),
        V::List(items) => {
            if items.is_empty() {
                out.push_str("[]");
                return;
            }
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push_str(style.item);
                }
                newline(out, style, level + 1);
                write(item, out, style, level + 1);
            }
            newline(out, style, level);
            out.push(']');
        }
        V::Dict(items) => {
            if items.is_empty() {
                out.push_str("{}");
                return;
            }
            let mut order: Vec<&(Vec<u16>, V)> = items.iter().collect();
            if style.sort {
                order.sort_by(|a, b| code_points(&a.0).cmp(&code_points(&b.0)));
            }
            out.push('{');
            for (i, (k, item)) in order.into_iter().enumerate() {
                if i > 0 {
                    out.push_str(style.item);
                }
                newline(out, style, level + 1);
                write_str(k, out, style.ascii);
                out.push_str(style.key);
                write(item, out, style, level + 1);
            }
            newline(out, style, level);
            out.push('}');
        }
    }
}

/// How Python orders `str` keys: by code point, a pair of surrogates being one.
fn code_points(units: &[u16]) -> Vec<u32> {
    char::decode_utf16(units.iter().copied())
        .map(|c| c.map_or_else(|e| u32::from(e.unpaired_surrogate()), u32::from))
        .collect()
}

fn write_str(units: &[u16], out: &mut String, ascii: bool) {
    out.push('"');
    if ascii {
        for &u in units {
            match u {
                0x22 => out.push_str("\\\""),
                0x5c => out.push_str("\\\\"),
                0x0a => out.push_str("\\n"),
                0x0d => out.push_str("\\r"),
                0x09 => out.push_str("\\t"),
                0x08 => out.push_str("\\b"),
                0x0c => out.push_str("\\f"),
                0x20..=0x7e => out.push(u as u8 as char),
                _ => {
                    let _ = write!(out, "\\u{u:04x}");
                }
            }
        }
    } else {
        for c in char::decode_utf16(units.iter().copied()) {
            match c {
                Ok('"') => out.push_str("\\\""),
                Ok('\\') => out.push_str("\\\\"),
                Ok('\n') => out.push_str("\\n"),
                Ok('\r') => out.push_str("\\r"),
                Ok('\t') => out.push_str("\\t"),
                Ok('\u{8}') => out.push_str("\\b"),
                Ok('\u{c}') => out.push_str("\\f"),
                Ok(c) if (c as u32) < 0x20 => {
                    let _ = write!(out, "\\u{:04x}", c as u32);
                }
                Ok(c) => out.push(c),
                // Python would fail to encode this to UTF-8 at all; nothing a bridge reads holds one.
                Err(_) => out.push('\u{fffd}'),
            }
        }
    }
    out.push('"');
}

/// `float.__repr__`: the shortest digits that round-trip, fixed between 1e-4 and 1e16.
pub fn float_repr(f: f64) -> String {
    if f.is_nan() {
        return "NaN".into();
    }
    if f.is_infinite() {
        return if f > 0.0 { "Infinity" } else { "-Infinity" }.into();
    }
    if f == 0.0 {
        return if f.is_sign_negative() { "-0.0" } else { "0.0" }.into();
    }
    let sci = format!("{:e}", f);
    let (mantissa, exp) = sci.split_once('e').expect("{:e} always has an exponent");
    let exp: i32 = exp.parse().expect("an exponent is an integer");
    let (sign, mantissa) = match mantissa.strip_prefix('-') {
        Some(m) => ("-", m),
        None => ("", mantissa),
    };
    let digits: String = mantissa.chars().filter(|c| *c != '.').collect();
    let mut out = String::from(sign);
    if (-4..16).contains(&exp) {
        let point = exp + 1;
        if point <= 0 {
            out.push_str("0.");
            for _ in 0..(-point) {
                out.push('0');
            }
            out.push_str(&digits);
        } else if point as usize >= digits.len() {
            out.push_str(&digits);
            for _ in 0..(point as usize - digits.len()) {
                out.push('0');
            }
            out.push_str(".0");
        } else {
            out.push_str(&digits[..point as usize]);
            out.push('.');
            out.push_str(&digits[point as usize..]);
        }
    } else {
        out.push_str(&digits[..1]);
        if digits.len() > 1 {
            out.push('.');
            out.push_str(&digits[1..]);
        }
        let _ = write!(out, "e{}{:02}", if exp < 0 { '-' } else { '+' }, exp.abs());
    }
    out
}

// -- repr / str ---------------------------------------------------------------------------------------

/// `repr(text)` of a `str`. Non-ASCII is kept where Python's `str.isprintable` would keep it, by the
/// categories it escapes (`Cc`, `Cf`, `Cs`, `Co`, `Zl`, `Zp`, `Zs` but space); unassigned code points
/// are kept, the one place this can differ from Python, and only in a refusal's quoting of a path.
pub fn repr_units(units: &[u16]) -> String {
    let text: Vec<Result<char, u16>> = char::decode_utf16(units.iter().copied())
        .map(|c| c.map_err(|e| e.unpaired_surrogate()))
        .collect();
    let has = |q: char| text.iter().any(|c| *c == Ok(q));
    let quote = if has('\'') && !has('"') { '"' } else { '\'' };
    let mut out = String::new();
    out.push(quote);
    for c in text {
        match c {
            Err(u) => {
                let _ = write!(out, "\\u{u:04x}");
            }
            Ok(c) if c == quote || c == '\\' => {
                out.push('\\');
                out.push(c);
            }
            Ok('\n') => out.push_str("\\n"),
            Ok('\r') => out.push_str("\\r"),
            Ok('\t') => out.push_str("\\t"),
            Ok(c) if (' '..='~').contains(&c) => out.push(c),
            Ok(c) if (c as u32) < 0x100 && !printable(c) => {
                let _ = write!(out, "\\x{:02x}", c as u32);
            }
            Ok(c) if !printable(c) && (c as u32) < 0x10000 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            Ok(c) if !printable(c) => {
                let _ = write!(out, "\\U{:08x}", c as u32);
            }
            Ok(c) => out.push(c),
        }
    }
    out.push(quote);
    out
}

pub fn repr(text: &str) -> String {
    repr_units(&text.encode_utf16().collect::<Vec<_>>())
}

fn printable(c: char) -> bool {
    let n = c as u32;
    !matches!(n,
        0x00..=0x1f | 0x7f..=0xa0 | 0xad
        | 0x600..=0x605 | 0x61c | 0x6dd | 0x70f | 0x890..=0x891 | 0x8e2 | 0x1680 | 0x180e
        | 0x2000..=0x200f | 0x2028..=0x202f | 0x205f..=0x2064 | 0x2066..=0x206f | 0x3000
        | 0xd800..=0xf8ff | 0xfeff | 0xfff9..=0xfffb | 0x110bd | 0x110cd
        | 0x13430..=0x1343f | 0x1bca0..=0x1bca3 | 0x1d173..=0x1d17a | 0xe0001 | 0xe0020..=0xe007f
        | 0xf0000..=0x10ffff)
}

/// `str(value)` as an f-string puts it in words: a `str` as itself, anything else as its `repr`.
pub fn py_str(v: &V) -> String {
    match v {
        V::Str(u) => String::from_utf16_lossy(u),
        other => py_repr(other),
    }
}

/// `repr(value)` of what `json.loads` makes.
pub fn py_repr(v: &V) -> String {
    match v {
        V::Null => "None".into(),
        V::Bool(true) => "True".into(),
        V::Bool(false) => "False".into(),
        V::Int(d) => d.clone(),
        V::Float(f) if f.is_nan() => "nan".into(),
        V::Float(f) if f.is_infinite() => if *f > 0.0 { "inf" } else { "-inf" }.into(),
        V::Float(f) => float_repr(*f),
        V::Str(u) => repr_units(u),
        V::List(items) => {
            let inner: Vec<String> = items.iter().map(py_repr).collect();
            format!("[{}]", inner.join(", "))
        }
        V::Dict(items) => {
            let inner: Vec<String> = items
                .iter()
                .map(|(k, v)| format!("{}: {}", repr_units(k), py_repr(v)))
                .collect();
            format!("{{{}}}", inner.join(", "))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn floats_spell_as_python() {
        for (f, want) in [
            (1.0, "1.0"),
            (0.1, "0.1"),
            (1e16, "1e+16"),
            (1e15, "1000000000000000.0"),
            (0.0001, "0.0001"),
            (0.00001, "1e-05"),
            (-2.5e-7, "-2.5e-07"),
            (123456789.125, "123456789.125"),
            (1.7976931348623157e308, "1.7976931348623157e+308"),
            (1764340000.123456, "1764340000.123456"),
        ] {
            assert_eq!(float_repr(f), want, "{f}");
        }
    }

    #[test]
    fn strings_round_trip_by_unit() {
        let v = loads(r#"{"a": "\ud83d\ude00 \udc80 é", "a": 2, "b": [1.0, -0, 1e2]}"#).unwrap();
        assert_eq!(dumps(&v), r#"{"a": 2, "b": [1.0, 0, 100.0]}"#);
        let v = loads(r#"["\ud83d\ude00 \udc80 é\u007f"]"#).unwrap();
        assert_eq!(dumps(&v), r#"["\ud83d\ude00 \udc80 \u00e9\u007f"]"#);
        assert_eq!(
            dumps_indent1(&loads(r#"{"a": [], "b": {"c": [1, 2]}}"#).unwrap()),
            "{\n \"a\": [],\n \"b\": {\n  \"c\": [\n   1,\n   2\n  ]\n }\n}"
        );
        assert_eq!(
            canonical(&loads(r#"{"b": "é", "a": 1}"#).unwrap()),
            "{\"a\":1,\"b\":\"é\"}"
        );
    }

    #[test]
    fn reprs() {
        assert_eq!(repr("a'b"), "\"a'b\"");
        assert_eq!(repr("a'\"b"), "'a\\'\"b'");
        assert_eq!(repr("C:\\x\n\u{a0}é"), "'C:\\\\x\\n\\xa0é'");
    }
}
