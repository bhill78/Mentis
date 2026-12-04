//! `relational.checked_options(options, base=..., label="SQLite")` (`sqlite_rules`): a SQLite
//! collection's table rules -- per table, the columns left out and row rules joined by AND -- as
//! the declaration and a revision record them, or the refusal in Python's words. Pure checks: no
//! database is opened.
//!
//! Read over [`Py`], so tables keep the order they were sent in (the first wrong one is the one
//! said, and a declaration's answer keeps them in that order) and a key sent twice is a `dict`'s.
//! `Err` is a value whose answer turns on Python machinery this doesn't imitate (a non-ASCII
//! number `float()` reads, a column name whose case folding isn't ASCII's); those stay Python's.

use mentis_ops::python;
use mentis_record::pyjson::Py;

const LABEL: &str = "SQLite";
const OPS: [&str; 8] = [
    "equals",
    "not_equals",
    "contains",
    "starts_with",
    "after",
    "before",
    "is_empty",
    "not_empty",
];
const NO_VALUE: [&str; 2] = ["is_empty", "not_empty"];

const NAMES: &str = "table and column names must be text without NUL";
const VALUE: &str = "a rule value must be typed text, integer or real";
const OVERSIZED: &str = "invalid or oversized rule value";

type Checked = Result<Result<Py, String>, &'static str>;

fn said(why: &str) -> Checked {
    Ok(Err(why.to_owned()))
}

fn get<'a>(fields: &'a [(String, Py)], key: &str) -> Option<&'a Py> {
    fields.iter().find(|(name, _)| name == key).map(|(_, value)| value)
}

/// `relational.SECRET.search(value)` (`re.I`): the case folding `sre` does for these letters.
fn secret_looking(value: &str) -> Result<bool, &'static str> {
    let mut folded = String::with_capacity(value.len());
    for c in value.chars() {
        folded.push(match c {
            c if c.is_ascii() => c.to_ascii_lowercase(),
            // Letters `sre` folds onto ASCII ones under IGNORECASE.
            '\u{130}' | '\u{131}' => 'i',
            '\u{17f}' => 's',
            '\u{212a}' => 'k',
            c => {
                let mut lower = c.to_lowercase();
                match (lower.next(), lower.next()) {
                    (Some(one), None) if one.is_ascii() => return Err("a column name's folding"),
                    _ => c,
                }
            }
        });
    }
    const WORDS: [&str; 6] = ["password", "passwd", "secret", "token", "credential", "ssn"];
    let joined = |head: &str, tail: &str| {
        [format!("{head}{tail}"), format!("{head}_{tail}"), format!("{head}-{tail}")]
            .iter()
            .any(|word| folded.contains(word.as_str()))
    };
    Ok(WORDS.iter().any(|word| folded.contains(word))
        || joined("api", "key")
        || joined("private", "key")
        || joined("social", "security"))
}

/// `_name(value)`.
fn name(value: &Py) -> Result<&str, String> {
    match value {
        Py::Str(text) if !text.contains('\0') => Ok(text),
        _ => Err(NAMES.to_owned()),
    }
}

/// `_column(value)`.
fn column(value: Option<&Py>) -> Result<Result<String, String>, &'static str> {
    let value = value.unwrap_or(&Py::None);
    let text = match name(value) {
        Ok(text) => text,
        Err(why) => return Ok(Err(why)),
    };
    if secret_looking(text)? {
        return Ok(Err(
            "secret-looking columns must be decided through column consent".into()
        ));
    }
    Ok(Ok(text.to_owned()))
}

/// Python's `float(text)` over ASCII: `None` where it raises `ValueError`.
fn decimal(text: &str) -> Result<Option<f64>, &'static str> {
    let text = python::strip(text);
    if !text.is_ascii() {
        return Err("a number float() reads beyond ASCII");
    }
    let body = text.strip_prefix(['+', '-']).unwrap_or(text);
    let lower = body.to_ascii_lowercase();
    if matches!(lower.as_str(), "inf" | "infinity" | "nan") {
        return Ok(text.parse::<f64>().ok());
    }
    // `digit ("_"? digit)*`.
    let digits = |part: &str| {
        !part.is_empty()
            && !part.starts_with('_')
            && !part.ends_with('_')
            && !part.contains("__")
            && part.bytes().all(|b| b.is_ascii_digit() || b == b'_')
    };
    let (mantissa, exponent) = match lower.split_once('e') {
        Some((mantissa, exponent)) => (mantissa, Some(exponent)),
        None => (lower.as_str(), None),
    };
    let fine_mantissa = match mantissa.split_once('.') {
        Some((whole, fraction)) => {
            (whole.is_empty() || digits(whole))
                && (fraction.is_empty() || digits(fraction))
                && !(whole.is_empty() && fraction.is_empty())
        }
        None => digits(mantissa),
    };
    let fine_exponent =
        exponent.is_none_or(|e| digits(e.strip_prefix(['+', '-']).unwrap_or(e)));
    if !fine_mantissa || !fine_exponent {
        return Ok(None);
    }
    Ok(text.replace('_', "").parse::<f64>().ok())
}

/// `float.fromhex(text)`: `Ok(None)` where it raises `ValueError`, `Ok(Some(inf))` past the range
/// (`OverflowError`, refused as one).
fn from_hex(text: &str) -> Result<Option<f64>, &'static str> {
    // `float.fromhex` strips ASCII whitespace only.
    if !text.is_ascii() {
        return Err("a number fromhex reads beyond ASCII");
    }
    let text = text.trim_matches([' ', '\t', '\n', '\u{b}', '\u{c}', '\r']);
    let (negative, body) = match text.as_bytes().first() {
        Some(b'-') => (true, &text[1..]),
        Some(b'+') => (false, &text[1..]),
        _ => (false, text),
    };
    let lower = body.to_ascii_lowercase();
    if matches!(lower.as_str(), "inf" | "infinity" | "nan") {
        return Ok(Some(f64::INFINITY));
    }
    let body = lower.strip_prefix("0x").unwrap_or(&lower);
    let (mantissa, exponent) = match body.split_once('p') {
        Some((mantissa, exponent)) => (mantissa, Some(exponent)),
        None => (body, None),
    };
    let (whole, fraction) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    if whole.is_empty() && fraction.is_empty()
        || !whole.bytes().chain(fraction.bytes()).all(|b| b.is_ascii_hexdigit())
    {
        return Ok(None);
    }
    let mut exp: i64 = match exponent {
        None => 0,
        Some(e) => {
            let digits = e.strip_prefix(['+', '-']).unwrap_or(e);
            if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
                return Ok(None);
            }
            let magnitude = digits
                .trim_start_matches('0')
                .parse::<i64>()
                .unwrap_or(if digits.trim_start_matches('0').is_empty() { 0 } else { i64::MAX / 4 })
                .min(i64::MAX / 4);
            if e.starts_with('-') { -magnitude } else { magnitude }
        }
    };
    // The value is `M * 2**exp`: M from the first 30 significant hex digits, the rest sticky.
    let all: Vec<u8> = whole
        .bytes()
        .chain(fraction.bytes())
        .map(|b| (b as char).to_digit(16).unwrap_or(0) as u8)
        .collect();
    exp = exp.saturating_sub(4 * fraction.len() as i64);
    let first = all.iter().position(|d| *d != 0);
    let Some(first) = first else {
        return Ok(Some(if negative { -0.0 } else { 0.0 }));
    };
    let significant = &all[first..];
    let kept = significant.len().min(30);
    let mut m: u128 = 0;
    for d in &significant[..kept] {
        m = (m << 4) | u128::from(*d);
    }
    let sticky = significant[kept..].iter().any(|d| *d != 0);
    exp = exp.saturating_add(4 * (significant.len() - kept) as i64);
    // The top bit's weight is 2**(top + exp); a double keeps 53 bits from 2**-1074 up.
    let top = 127 - i64::from(m.leading_zeros());
    let high = top + exp;
    if high > 1023 {
        return Ok(Some(f64::INFINITY));
    }
    let lowest = (high - 52).max(-1074);
    let drop = lowest - exp;
    let kept_bits: u128 = if drop <= 0 {
        // Exact: at most 53 bits, shifted up into place.
        m << (-drop)
    } else if drop >= 128 {
        // Below half the smallest subnormal (M has at most 120 bits).
        0
    } else {
        // Round half to even, the digits past the 30th counting as more than nothing.
        let drop = drop as u32;
        let kept = m >> drop;
        let rest = m & ((1u128 << drop) - 1);
        let half = 1u128 << (drop - 1);
        let up = rest > half || (rest == half && (sticky || kept & 1 == 1));
        kept + u128::from(up)
    };
    let value = (kept_bits as f64) * pow2(lowest);
    if !value.is_finite() || value > f64::MAX {
        return Ok(Some(f64::INFINITY));
    }
    Ok(Some(if negative { -value } else { value }))
}

/// `2**e` exactly, for `-1074 <= e <= 1023`.
fn pow2(e: i64) -> f64 {
    if e >= -1022 {
        f64::from_bits(((e + 1023) as u64) << 52)
    } else {
        f64::from_bits(1u64 << (e + 1074))
    }
}

/// `float.hex()` of a finite double.
fn hex(value: f64) -> String {
    let bits = value.to_bits();
    let sign = if bits >> 63 == 1 { "-" } else { "" };
    let biased = ((bits >> 52) & 0x7ff) as i64;
    let fraction = bits & ((1u64 << 52) - 1);
    if biased == 0 && fraction == 0 {
        return format!("{sign}0x0.0p+0");
    }
    let (lead, exp) = if biased == 0 { (0, -1022) } else { (1, biased - 1023) };
    format!("{sign}0x{lead}.{fraction:013x}p{exp:+}")
}

/// `checked_value(value)`.
fn checked_value(value: Option<&Py>) -> Checked {
    let Some(Py::List(items)) = value else {
        return said(VALUE);
    };
    let [kind, Py::Str(raw)] = items.as_slice() else {
        return said(VALUE);
    };
    let kind = match kind {
        Py::Str(kind) => kind.as_str(),
        _ => "",
    };
    if kind == "text" && raw.chars().count() <= 1000 {
        return Ok(Ok(Py::List(vec![Py::str("text"), Py::str(raw.clone())])));
    }
    if kind == "integer" {
        let digits = raw.strip_prefix(['+', '-']).unwrap_or(raw);
        if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) {
            let trimmed = digits.trim_start_matches('0');
            if trimmed.len() <= 19 {
                let magnitude: i128 = if trimmed.is_empty() { 0 } else { trimmed.parse().map_err(|_| "digits")? };
                let number = if raw.starts_with('-') { -magnitude } else { magnitude };
                if (-(1i128 << 63)..(1i128 << 63)).contains(&number) {
                    return Ok(Ok(Py::List(vec![
                        Py::str("integer"),
                        Py::str(number.to_string()),
                    ])));
                }
            }
        }
    }
    if kind == "real" {
        let number = if raw.to_ascii_lowercase().contains("0x") {
            from_hex(raw)?
        } else {
            decimal(raw)?
        };
        if let Some(number) = number.filter(|number| number.is_finite()) {
            return Ok(Ok(Py::List(vec![Py::str("real"), Py::str(hex(number))])));
        }
    }
    said(OVERSIZED)
}

/// `checked_rules(rules)`: `{omit: sorted, rows}`.
fn checked_rules(rules: &Py) -> Checked {
    let Py::Dict(fields) = rules else {
        return said("table rules take only omit and rows");
    };
    if fields.iter().any(|(key, _)| key != "omit" && key != "rows") {
        return said("table rules take only omit and rows");
    }
    let empty = Py::List(Vec::new());
    let omit = get(fields, "omit").unwrap_or(&empty);
    let rows = get(fields, "rows").unwrap_or(&empty);
    let omit = match omit {
        Py::List(items) if items.len() <= 500 => items,
        _ => return said("omit must list at most 500 unique columns"),
    };
    let mut columns = Vec::with_capacity(omit.len());
    for one in omit {
        match column(Some(one))? {
            Ok(one) => columns.push(one),
            Err(why) => return Ok(Err(why)),
        }
    }
    let mut unique = columns.clone();
    unique.sort();
    unique.dedup();
    if unique.len() != columns.len() {
        return said("omit must list unique columns");
    }
    let rows = match rows {
        Py::List(items) if items.len() <= 20 => items,
        _ => return said("rows must list at most 20 rules"),
    };
    let mut clean = Vec::with_capacity(rows.len());
    for rule in rows {
        let Py::Dict(rule) = rule else {
            return said("a row rule takes only column, op and value");
        };
        if rule
            .iter()
            .any(|(key, _)| !matches!(key.as_str(), "column" | "op" | "value"))
        {
            return said("a row rule takes only column, op and value");
        }
        let column = match column(get(rule, "column"))? {
            Ok(column) => column,
            Err(why) => return Ok(Err(why)),
        };
        let op = match get(rule, "op") {
            Some(Py::Str(op)) if OPS.contains(&op.as_str()) => op.clone(),
            _ => return said("unknown row operator"),
        };
        let mut out = vec![
            ("column".to_owned(), Py::str(column)),
            ("op".to_owned(), Py::str(op.clone())),
        ];
        if NO_VALUE.contains(&op.as_str()) {
            if get(rule, "value").is_some() {
                return said("this operator takes no value");
            }
        } else {
            let value = match checked_value(get(rule, "value"))? {
                Ok(value) => value,
                Err(why) => return Ok(Err(why)),
            };
            let text = matches!(&value, Py::List(items) if matches!(items.first(), Some(Py::Str(kind)) if kind == "text"));
            if matches!(op.as_str(), "contains" | "starts_with") && !text {
                return said("contains and starts with need text");
            }
            out.push(("value".to_owned(), value));
        }
        clean.push(Py::Dict(out));
    }
    Ok(Ok(Py::Dict(vec![
        (
            "omit".to_owned(),
            Py::List(unique.into_iter().map(Py::str).collect()),
        ),
        ("rows".to_owned(), Py::List(clean)),
    ])))
}

/// `relational.checked_options(options, base=base, label="SQLite")`.
pub fn checked_options(options: Option<&Py>, base: Option<&Py>) -> Checked {
    let empty = Py::Dict(Vec::new());
    let options = match options {
        Some(options) => options,
        None => base.filter(|base| base.truthy()).unwrap_or(&empty),
    };
    let refused = format!("{LABEL} takes table rules, not SQL or mapping options");
    let Py::Dict(fields) = options else {
        return Ok(Err(refused));
    };
    if fields.iter().any(|(key, _)| key != "tables") {
        return Ok(Err(refused));
    }
    let tables = match get(fields, "tables").unwrap_or(&empty) {
        Py::Dict(tables) if tables.len() <= 200 => tables,
        _ => return said("tables must map at most 200 table names to rules"),
    };
    let mut clean = Vec::new();
    for (table, rules) in tables {
        if table.contains('\0') {
            return said(NAMES);
        }
        let checked = match checked_rules(rules)? {
            Ok(checked) => checked,
            Err(why) => return Ok(Err(why)),
        };
        let kept = matches!(&checked, Py::Dict(parts) if parts.iter().any(|(_, value)| matches!(value, Py::List(items) if !items.is_empty())));
        if kept {
            clean.push((table.clone(), checked));
        }
    }
    Ok(Ok(if clean.is_empty() {
        Py::Dict(Vec::new())
    } else {
        Py::Dict(vec![("tables".to_owned(), Py::Dict(clean))])
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_is_python_s() {
        assert_eq!(hex(1.0), "0x1.0000000000000p+0");
        assert_eq!(hex(-0.0), "-0x0.0p+0");
        assert_eq!(hex(0.1), "0x1.999999999999ap-4");
        assert_eq!(hex(100000.0), "0x1.86a0000000000p+16");
        assert_eq!(hex(5e-324), "0x0.0000000000001p-1022");
        assert_eq!(from_hex("0x1.8p1").unwrap(), Some(3.0));
        assert_eq!(from_hex("0x.8").unwrap(), Some(0.5));
        assert_eq!(from_hex(" -0X10 ").unwrap(), Some(-16.0));
        assert_eq!(from_hex("0x1p-1074").unwrap(), Some(5e-324));
        assert_eq!(from_hex("0x1p-1075").unwrap(), Some(0.0));
        assert_eq!(from_hex("0x1.8p-1075").unwrap(), Some(5e-324));
        assert_eq!(from_hex("0x1.00000000000008p0").unwrap(), Some(1.0));
        assert_eq!(from_hex("0x1.00000000000018p0").unwrap(), Some(1.0 + 2f64.powi(-51)));
        assert_eq!(from_hex("0x1.000000000000080001p0").unwrap(), Some(1.0 + 2f64.powi(-52)));
        assert_eq!(from_hex("0x1p1024").unwrap(), Some(f64::INFINITY));
        assert_eq!(from_hex("0x").unwrap(), None);
        assert_eq!(decimal("1_000.5").unwrap(), Some(1000.5));
        assert_eq!(decimal("1__0").unwrap(), None);
        assert_eq!(decimal(" .5e-1 ").unwrap(), Some(0.05));
        assert_eq!(decimal("5.").unwrap(), Some(5.0));
        assert_eq!(decimal(".").unwrap(), None);
    }

    #[test]
    fn secret_columns_fold_as_sre_does() {
        assert!(secret_looking("User_PASSWORD").unwrap());
        assert!(secret_looking("api-key").unwrap() && secret_looking("APIKEY").unwrap());
        assert!(secret_looking("to\u{212a}en").unwrap());
        assert!(!secret_looking("name").unwrap());
    }
}
