//! The reference index's extraction rules, `spine/erasure.py` (`REF_RULES = 2`): which ids a row
//! names, rule for rule, so the rows a Rust append adds to `ref_index` are the rows Python's would.

use std::collections::BTreeSet;

use crate::pyjson::{self, Py};

use super::WriteError;

/// `_ID`'s prefixes: `\b(?:ent|adm|opr|dlv|exe)-[0-9a-f]{8,32}\b`.
const PREFIXES: [&str; 5] = ["ent-", "adm-", "opr-", "dlv-", "exe-"];

/// Python's `\w` for a `str` pattern: `str.isalnum()` or `_`.
///
/// Exact for ASCII. Past it this takes Rust's `is_alphanumeric`, which differs from Python's
/// `isalnum` only on `Other_Alphabetic` characters (Rust: word, Python: not), mostly combining
/// marks, and on what each side's Unicode version adds. [`unsure`] names the characters that may be
/// one of those, and an id written directly against one is refused rather than guessed.
fn word(c: char) -> bool {
    if c.is_ascii() {
        c.is_ascii_alphanumeric() || c == '_'
    } else {
        c.is_alphanumeric()
    }
}

/// Whether Python's `\w` and [`word`] could differ on `c`: a non-ASCII alphabetic character that
/// isn't plainly a letter. A cased letter is `L*` (bar the listed `Other_Alphabetic` symbols that
/// are also cased); a CJK, kana or Hangul character is `Lo`. Anything else alphabetic might be a mark.
fn unsure(c: char) -> bool {
    if c.is_ascii() || !c.is_alphabetic() {
        return false;
    }
    let n = c as u32;
    let cased_symbol =
        n == 0x0345 || (0x24B6..=0x24E9).contains(&n) || (0x1F130..=0x1F189).contains(&n);
    let cjk = (0x3040..=0x9FFF).contains(&n)
        || (0xAC00..=0xD7AF).contains(&n)
        || (0xF900..=0xFAFF).contains(&n)
        || n >= 0x20000;
    cased_symbol || !(c.is_lowercase() || c.is_uppercase() || cjk)
}

fn hex(c: u8) -> bool {
    c.is_ascii_digit() || (b'a'..=b'f').contains(&c)
}

/// `_ID.findall(text)`, into `out`. `Err` where a boundary falls on a non-ASCII character that
/// Python and Rust might class differently.
pub(crate) fn ids_in_text(text: &str, out: &mut BTreeSet<String>) -> Result<(), WriteError> {
    let bytes = text.as_bytes();
    let mut at = 0;
    while at + 4 <= bytes.len() {
        let here = &bytes[at..];
        if !PREFIXES.iter().any(|p| here.starts_with(p.as_bytes())) {
            at += 1;
            continue;
        }
        let before = text[..at].chars().next_back();
        let run = here[4..].iter().take_while(|b| hex(**b)).count();
        let end = at + 4 + run;
        let after = text[end..].chars().next();
        if (8..=32).contains(&run) && (before.is_some_and(unsure) || after.is_some_and(unsure)) {
            return Err(WriteError::Unsure {
                detail: "an id sits against a character Python may class differently".into(),
            });
        }
        if before.is_none_or(|c| !word(c))
            && (8..=32).contains(&run)
            && after.is_none_or(|c| !word(c))
        {
            out.insert(text[at..end].to_owned());
            at = end;
        } else {
            at += 1;
        }
    }
    Ok(())
}

/// `_ids_in`: every id named in a decoded value, in values and in object keys.
pub(crate) fn ids_in(value: &Py, out: &mut BTreeSet<String>) -> Result<(), WriteError> {
    match value {
        Py::Str(text) => ids_in_text(text, out),
        Py::Dict(items) => {
            for (key, item) in items {
                ids_in_text(key, out)?;
                ids_in(item, out)?;
            }
            Ok(())
        }
        Py::List(items) => items.iter().try_for_each(|item| ids_in(item, out)),
        _ => Ok(()),
    }
}

/// `erasure.erased_by`: the deletion an erased value names.
pub(crate) fn erased_by(value: &Py) -> Option<String> {
    match value {
        Py::Str(text) => {
            if !text.starts_with("{\"erased\":") {
                return None;
            }
            erased_by(&pyjson::loads(text)?)
        }
        Py::Dict(_) => value.get("erased").and_then(Py::as_str).map(str::to_owned),
        _ => None,
    }
}

/// `_decode`: the stored text as `json.loads` holds it. `Err` where Python would decode it and
/// this can't (nesting past `loads`'s depth, a lone surrogate): the writer refuses.
pub(crate) fn decode(text: Option<&str>) -> Result<Option<Py>, WriteError> {
    let Some(text) = text else { return Ok(None) };
    match pyjson::loads(text) {
        Some(value) => Ok(Some(value)),
        None if looks_like_json(text) => Err(WriteError::Unsure {
            detail: "a JSON value this writer can't read back as Python would".into(),
        }),
        None => Ok(None),
    }
}

/// Whether text `loads` refused could still be what `json.loads` reads: its first byte starts a
/// value. Stored JSON always does, so in practice every refusal here is a refusal.
fn looks_like_json(text: &str) -> bool {
    matches!(
        text.trim_start_matches([' ', '\t', '\n', '\r'])
            .bytes()
            .next(),
        Some(b'{' | b'[' | b'"' | b'-' | b'0'..=b'9' | b't' | b'f' | b'n' | b'N' | b'I')
    )
}

/// One `ref_index` row before its home is known: (src, target, kind).
pub(crate) type Ref = (String, String, String);

/// `erasure.entry_refs`.
pub(crate) fn entry_refs(
    eid: &str,
    body: Option<&Py>,
    link_from: Option<&str>,
    link_to: Option<&str>,
    relation: Option<&str>,
) -> Result<Vec<Ref>, WriteError> {
    let mut out = Vec::new();
    let erased = body.and_then(erased_by).is_some();
    if let Some(relation) = relation {
        if let (Some(from), Some(to)) = (
            link_from.filter(|s| !s.is_empty()),
            link_to.filter(|s| !s.is_empty()),
        ) {
            out.push((from.to_owned(), to.to_owned(), format!("link:{relation}")));
        }
        if erased {
            return Ok(out);
        }
        let mut found = BTreeSet::new();
        if let Some(body) = body {
            ids_in(body, &mut found)?;
        }
        for target in found {
            if Some(target.as_str()) == link_from || Some(target.as_str()) == link_to {
                continue;
            }
            out.push((eid.to_owned(), target, "body".to_owned()));
        }
        return Ok(out);
    }
    if erased {
        return Ok(out);
    }
    let mut parts = BTreeSet::new();
    if let Some(Py::List(items)) = body.and_then(|b| b.get("parts")) {
        for part in items {
            if let Some(Py::Str(target)) = part.get("ref") {
                parts.insert(target.clone());
            }
        }
    }
    let mut found = BTreeSet::new();
    if let Some(body) = body {
        ids_in(body, &mut found)?;
    }
    for target in &parts {
        out.push((eid.to_owned(), target.clone(), "part".to_owned()));
    }
    for target in found {
        if parts.contains(&target) || target == eid {
            continue;
        }
        out.push((eid.to_owned(), target, "body".to_owned()));
    }
    Ok(out)
}

/// `iter(about)` as `dict.fromkeys(about or ())` takes it: a list's items, a dict's keys, a
/// string's characters. `Err` where Python raises (an unhashable item, a non-iterable).
fn about_items(about: &Py) -> Result<Vec<Option<String>>, WriteError> {
    let unsure = || WriteError::Unsure {
        detail: "an act's `about` that Python's reference index would raise on".into(),
    };
    if !about.truthy() {
        return Ok(Vec::new());
    }
    match about {
        Py::List(items) => items
            .iter()
            .map(|item| match item {
                Py::Str(text) => Ok(Some(text.clone())),
                Py::List(_) | Py::Dict(_) => Err(unsure()),
                _ => Ok(None),
            })
            .collect(),
        Py::Dict(items) => Ok(items.iter().map(|(key, _)| Some(key.clone())).collect()),
        Py::Str(text) => Ok(text.chars().map(|c| Some(c.to_string())).collect()),
        _ => Err(unsure()),
    }
}

/// `erasure.act_refs`.
pub(crate) fn act_refs(
    aid: &str,
    act: &str,
    about: &Py,
    detail: Option<&Py>,
    because: Option<&str>,
) -> Result<Vec<Ref>, WriteError> {
    let mut out = Vec::new();
    let mut seen = BTreeSet::from([aid.to_owned()]);
    for target in about_items(about)?.into_iter().flatten() {
        if !target.is_empty() && seen.insert(target.clone()) {
            out.push((aid.to_owned(), target, format!("act:{act}")));
        }
    }
    let mut found = BTreeSet::new();
    if let Some(detail) = detail
        && erased_by(detail).is_none()
    {
        ids_in(detail, &mut found)?;
    }
    if let Some(because) = because {
        ids_in_text(because, &mut found)?;
    }
    for target in found {
        if !seen.contains(&target) {
            out.push((aid.to_owned(), target, format!("detail:{act}")));
        }
    }
    Ok(out)
}

/// `erasure.delivery_refs`.
pub(crate) fn delivery_refs(did: &str, material: Option<&Py>) -> Result<Vec<Ref>, WriteError> {
    let Some(material) = material else {
        return Ok(Vec::new());
    };
    if erased_by(material).is_some() {
        return Ok(Vec::new());
    }
    let mut found = BTreeSet::new();
    ids_in(material, &mut found)?;
    Ok(found
        .into_iter()
        .filter(|t| t != did)
        .map(|t| (did.to_owned(), t, "material".to_owned()))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(text: &str) -> Vec<String> {
        let mut out = BTreeSet::new();
        ids_in_text(text, &mut out).unwrap();
        out.into_iter().collect()
    }

    #[test]
    fn finds_ids_as_the_pattern_does() {
        assert_eq!(ids("see ent-0123456789ab."), ["ent-0123456789ab"]);
        assert_eq!(ids("xent-0123456789ab"), Vec::<String>::new());
        assert_eq!(ids("ent-0123456"), Vec::<String>::new());
        assert_eq!(ids("ent-0123456789abc_"), Vec::<String>::new());
        assert_eq!(ids("ent-ent-01234567"), ["ent-01234567"]);
        assert_eq!(
            ids(&format!("opr-{}", "a".repeat(33))),
            Vec::<String>::new()
        );
        assert_eq!(
            ids(&format!("opr-{}", "a".repeat(32))),
            [format!("opr-{}", "a".repeat(32))]
        );
        assert_eq!(ids("\nadm-0123456789ab\t"), ["adm-0123456789ab"]);
        assert_eq!(
            ids("ENT-0123456789ab exe-0123456789AB"),
            Vec::<String>::new()
        );
    }

    #[test]
    fn only_a_character_python_may_class_differently_is_refused() {
        let mut out = BTreeSet::new();
        // COMBINING GREEK YPOGEGRAMMENI: Other_Alphabetic, so Rust's word and Python's not
        assert!(ids_in_text("\u{0345}ent-0123456789ab", &mut out).is_err());
        // letters both sides call letters, and punctuation neither does
        assert_eq!(ids("éent-0123456789ab"), Vec::<String>::new());
        assert_eq!(ids("见ent-0123456789ab"), Vec::<String>::new());
        assert_eq!(ids("— ent-0123456789ab —"), ["ent-0123456789ab"]);
    }
}
