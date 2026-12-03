//! `GET /api/sources/cite` (`extract.verify.verify(corpus, cite, quote=..., make=False)`): whether
//! a citation of an acquired source still says what it said, for the chip on a cite in a Turn.
//!
//! The one citation grammar (`extract.cite.parse` and its `_why`) is said here by hand, as its
//! regular expressions match. A direct citation is checked against the held bytes; an extracted
//! one against exactly its identity's stored key ([`read::stored`], [`read::locate`]), never
//! another's. A missing key of the identity registered here is made in the background by the
//! same memory search uses ([`search::schedule_cited`]) and the answer is `pending`: a hover never
//! builds an extraction while it waits. Reach is `_bulk_admission`'s ([`read::bulk_admission`])
//! with the purge check ([`read::is_purged`]).

use super::*;

const VERIFIED: &str = "verified";
const PENDING: &str = "pending";
const NOT_REPRODUCIBLE: &str = "not reproducible here";
const MISMATCH: &str = "mismatch";
const UNREADABLE: &str = "unreadable";

/// One parsed citation (`cite.Cite`).
struct Cite {
    reference: String,
    source12: String,
    start: u64,
    end: u64,
    extracted: Option<Extracted>,
}

struct Extracted {
    extractor_id: String,
    representation12: String,
    scheme: String,
    token: String,
}

/// Python's `\s` on text: `str.isspace`.
fn py_space(c: char) -> bool {
    c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c)
}

fn hex(c: char) -> bool {
    c.is_ascii_digit() || ('a'..='f').contains(&c)
}

/// `adm-[0-9a-f]{8,}` at the start: its length.
fn adm(s: &str) -> Option<usize> {
    let rest = s.strip_prefix("adm-")?;
    let run = rest.chars().take_while(|c| hex(*c)).count();
    (run >= 8).then_some(4 + run)
}

/// `@` or `/` then `[0-9a-f]{12}` at the start.
fn d12(s: &str, lead: char) -> Option<&str> {
    let rest = s.strip_prefix(lead)?;
    let digits = rest.get(..12)?;
    digits.chars().all(hex).then_some(digits)
}

/// `extract.ID` at the start: its length.
fn extractor_id(s: &str) -> Option<usize> {
    let bytes = s.as_bytes();
    let name = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit();
    if !bytes.first().copied().is_some_and(name) {
        return None;
    }
    let mut at = 1 + bytes[1..]
        .iter()
        .take_while(|b| name(**b) || **b == b'.' || **b == b'-')
        .count();
    if bytes.get(at) != Some(&b'@') {
        return None;
    }
    at += 1;
    if !bytes.get(at).is_some_and(u8::is_ascii_alphanumeric) {
        return None;
    }
    at += 1 + bytes[at + 1..]
        .iter()
        .take_while(|b| b.is_ascii_alphanumeric() || **b == b'.' || **b == b'-')
        .count();
    if bytes.get(at) != Some(&b'+') {
        return None;
    }
    at += 1;
    let tail = s.get(at..at + 12)?;
    tail.chars().all(hex).then_some(at + 12)
}

/// `0|[1-9][0-9]*` at the start: its text.
fn number(s: &str) -> Option<&str> {
    let digits = s.bytes().take_while(u8::is_ascii_digit).count();
    let text = &s[..digits];
    match text.as_bytes() {
        [] => None,
        [b'0', ..] => Some(&text[..1]),
        _ => Some(text),
    }
}

/// `\[(0|[1-9][0-9]*):(0|[1-9][0-9]*)\]` at the start: the two numbers' text and the length.
fn span(s: &str) -> Option<(&str, &str, usize)> {
    let rest = s.strip_prefix('[')?;
    let a = number(rest)?;
    let rest = rest[a.len()..].strip_prefix(':')?;
    let b = number(rest)?;
    rest[b.len()..].strip_prefix(']')?;
    Some((a, b, 1 + a.len() + 1 + b.len() + 1))
}

/// `SCHEME` (`[a-z0-9][a-z0-9.-]*/[0-9]+`), whole.
fn is_scheme(s: &str) -> bool {
    let Some((name, version)) = s.split_once('/') else {
        return false;
    };
    let lower = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit();
    name.bytes().next().is_some_and(lower)
        && name.bytes().all(|b| lower(b) || b == b'.' || b == b'-')
        && !version.is_empty()
        && version.bytes().all(|b| b.is_ascii_digit())
}

/// `cite.parse`: the citation, `Err(Ok(why))` where it is malformed, `Err(Err(_))` where a number
/// is past what this door holds (Python's `int` is not bounded).
fn parse(s: &str) -> Result<Cite, Result<String, Forward>> {
    if s != mentis_ops::python::strip(s) {
        return Err(Ok("a citation has no surrounding whitespace".into()));
    }
    let int = |text: &str| text.parse::<u64>().map_err(|_| Err(Forward::Case));
    let head = adm(s).and_then(|n| d12(&s[n..], '@').map(|d| (n, d)));
    let parsed = head.and_then(|(n, source12)| {
        let rest = &s[n + 13..];
        // `_EXTRACTED`.
        if let Some(after) = rest.strip_prefix('~') {
            let id = extractor_id(after)?;
            let representation12 = d12(&after[id..], '/')?;
            let rest = &after[id + 13..];
            let (a, b, used) = span(rest)?;
            let location = rest[used..].strip_prefix('{')?.strip_suffix('}')?;
            let (scheme, token) = location.split_once(':')?;
            if !is_scheme(scheme)
                || token.is_empty()
                || token.chars().any(|c| py_space(c) || c == '{' || c == '}')
            {
                return None;
            }
            return Some((
                n,
                source12,
                a,
                b,
                Some((&after[..id], representation12, scheme, token)),
            ));
        }
        // `_DIRECT`.
        let (a, b, used) = span(rest)?;
        (used == rest.len()).then_some((n, source12, a, b, None))
    });
    let Some((n, source12, a, b, extracted)) = parsed else {
        return Err(Ok(why(s)));
    };
    let cite = Cite {
        reference: s[..n].to_owned(),
        source12: source12.to_owned(),
        start: int(a)?,
        end: int(b)?,
        extracted: extracted.map(|(id, r12, scheme, token)| Extracted {
            extractor_id: id.to_owned(),
            representation12: r12.to_owned(),
            scheme: scheme.to_owned(),
            token: token.to_owned(),
        }),
    };
    if cite.end <= cite.start {
        return Err(Ok(format!(
            "[{}:{}] is empty or reversed",
            cite.start, cite.end
        )));
    }
    Ok(cite)
}

/// `cite._why`: the first thing wrong with something that is not a citation.
fn why(s: &str) -> String {
    let Some(n) = adm(s) else {
        return "a citation starts with the source's adm- reference".into();
    };
    let rest = &s[n..];
    if d12(rest, '@').is_none() {
        return "after the adm- reference comes @ and the first 12 hex digits of the source digest"
            .into();
    }
    let rest = &rest[13..];
    if let Some(after) = rest.strip_prefix('~') {
        let Some(id) = extractor_id(after) else {
            return "after ~ comes the extractor id, name@version+hash12".into();
        };
        let rest = &after[id..];
        if d12(rest, '/').is_none() {
            return "after the extractor id comes / and the first 12 hex digits of the \
                    representation digest"
                .into();
        }
        let rest = &rest[13..];
        let Some((_, _, used)) = span(rest) else {
            return "an extracted citation gives [start:end] in code points".into();
        };
        if rest[used..].is_empty() {
            return "an extracted citation ends with {scheme:token}, the source location; it is \
                    missing"
                .into();
        }
        return "{scheme:token} is a registered scheme name/version, a colon, and a token with no \
                whitespace or braces, closing the citation"
            .into();
    }
    if span(rest).is_none() {
        return "a direct citation gives [start:end] in bytes".into();
    }
    "a direct citation ends at its ]".into()
}

/// `{"cite": cite, **c.public(), "quote": quote}`.
fn public(given: &str, c: &Cite, quote: Option<&str>) -> Dict {
    let mut out = Dict::new();
    out.say("cite", given);
    out.say("ref", &c.reference);
    out.say("source_digest12", &c.source12);
    out.put("start", Stored::of(&c.start));
    out.put("end", Stored::of(&c.end));
    out.say("unit", if c.extracted.is_some() { "codepoint" } else { "byte" });
    out.say("form", if c.extracted.is_some() { "extracted" } else { "direct" });
    if let Some(x) = &c.extracted {
        out.say("extractor_id", &x.extractor_id);
        out.say("representation_digest12", &x.representation12);
        out.say("scheme", &x.scheme);
        out.say("token", &x.token);
    }
    out.put("quote", quote.map_or_else(Stored::null, |quote| Stored::of(&quote)));
    out
}

/// `_source`: the citation's source under source reach, its digest, and why not.
fn source(
    scope: &mut dyn ReadScope,
    c: &Cite,
) -> Result<(Option<Observed>, Option<String>, String), Forward> {
    let entry = match read::bulk_admission(scope, &c.reference)? {
        Ok(entry) => entry,
        Err(why) => return Ok((None, None, why)),
    };
    let digest = read::digest_of(entry.body.get("locator"))?;
    let present = entry.obs.says("state", "present").map_err(|_| Forward::Case)?;
    let held = entry.body.says("content", "held").map_err(|_| Forward::Case)?;
    let Some(digest) = digest.clone().filter(|_| present && held) else {
        let why = format!("{} records no held bytes", c.reference);
        return Ok((Some(entry), digest, why));
    };
    if !digest.starts_with(&c.source12) {
        let why = format!(
            "{} holds {}, not the cited {}",
            c.reference,
            &digest[..12],
            c.source12
        );
        return Ok((Some(entry), Some(digest), why));
    }
    if read::is_purged(scope, &entry.id)? {
        let why = format!("{} was purged", c.reference);
        return Ok((Some(entry), Some(digest), why));
    }
    Ok((Some(entry), Some(digest), String::new()))
}

fn with(mut out: Dict, fields: &[(&str, Stored)]) -> Answered {
    for (key, value) in fields {
        out.put(key, value.clone());
    }
    out.finish()
}

fn word(text: &str) -> Stored {
    Stored::of(&text)
}

/// `verify.verify(corpus, cite, quote=quote, make=False)`.
pub(super) fn verify(
    record: &dyn RecordReader,
    root: &Path,
    given: &str,
    quote: Option<&str>,
) -> Answered {
    let c = match parse(given) {
        Ok(c) => c,
        Err(Ok(why)) => {
            let mut out = Dict::new();
            out.say("cite", given);
            out.say("status", "malformed");
            out.say("why", &why);
            return out.finish();
        }
        Err(Err(forward)) => return Err(forward),
    };
    let mut out = public(given, &c, quote);
    let (entry, digest, why) = {
        let mut scope = record.read_scope(class())?;
        source(&mut *scope, &c)?
    };
    if let Some(entry) = &entry {
        out.put("collection", entry.obs.get_or_null("collection"));
        out.put("key", entry.obs.get_or_null("object"));
        // `reading._label(o.get("connector") or "", o.get("object"), o)`.
        let key = entry.object()?.ok_or(Forward::Case)?;
        out.put("label", label(entry.obs.get("connector"), &key, &entry.obs)?);
    }
    let Some(x) = &c.extracted else {
        if !why.is_empty() {
            return with(out, &[("status", word(UNREADABLE)), ("why", word(&why))]);
        }
        let digest = digest.ok_or(Forward::Case)?;
        let data = match read::held_state(root, &digest)? {
            read::Held::Present(data) => data,
            other => {
                let why = format!("the source bytes are {}", other.word());
                return with(out, &[("status", word(UNREADABLE)), ("why", word(&why))]);
            }
        };
        if c.end > data.len() as u64 {
            let why = format!(
                "[{}:{}] is past the end ({} bytes)",
                c.start,
                c.end,
                data.len()
            );
            return with(out, &[("status", word(MISMATCH)), ("why", word(&why))]);
        }
        return with(
            out,
            &[("status", word(VERIFIED)), ("source_digest", word(&digest))],
        );
    };
    let unreproducible = |out: Dict, reason: &str| -> Answered {
        let mut shows = Dict::new();
        shows.say("source", &c.reference);
        shows.say("location", &format!("{}:{}", x.scheme, x.token));
        shows.put("quote", quote.map_or_else(Stored::null, |quote| Stored::of(&quote)));
        with(
            out,
            &[
                ("status", word(NOT_REPRODUCIBLE)),
                ("why", word(reason)),
                ("shows", Stored::of(&shows.0)),
            ],
        )
    };
    if !why.is_empty() {
        return unreproducible(out, &why);
    }
    let digest = digest.ok_or(Forward::Case)?;
    // `engine.verified`: the held bytes are there and hash to their name.
    let data = match read::held_state(root, &digest)? {
        read::Held::Present(data) => data,
        _ => {
            return unreproducible(
                out,
                "the source's held bytes are not present and verified",
            );
        }
    };
    let id = &x.extractor_id;
    let got = match read::stored(root, &digest, id)? {
        read::Kept::Held(got) => got,
        // `store.Corrupt` says how; that is Python's to word.
        read::Kept::Corrupt => return Err(Forward::Case),
        read::Kept::Absent => {
            // `representation(make=False)` raised `Unavailable`; then `by_id` and `runnable`.
            if *id != search::current_pdf() {
                return unreproducible(
                    out,
                    &format!(
                        "{id} is not stored here and cannot be run: {id} is not stored for this \
                         source and is not registered here"
                    ),
                );
            }
            // The registered identity takes PDF bytes; anything else is the host's to say.
            if !data.starts_with(read::PDF_SIGNATURE) {
                return Err(Forward::Case);
            }
            return match search::schedule_cited(root, &digest, &data) {
                Some((state, why)) => {
                    let why = format!(
                        "{id} is being made again by its exact identity ({state}: {why}); ask \
                         again"
                    );
                    with(out, &[("status", word(PENDING)), ("why", word(&why))])
                }
                None => unreproducible(
                    out,
                    &format!(
                        "{id} is not stored here and cannot be run: {id} is not stored for this \
                         source"
                    ),
                ),
            };
        }
    };
    out.say("source_digest", &digest);
    out.say("representation_digest", &got.representation_digest);
    out.put("map_digest", got.map_digest.clone());
    out.say("extraction_status", &got.status);
    if !got.representation_digest.starts_with(&x.representation12) {
        let why = format!(
            "{id} gives {} for this source, not the cited {}: a defect, never re-pointed",
            &got.representation_digest[..12],
            x.representation12
        );
        return with(out, &[("status", word(MISMATCH)), ("why", word(&why))]);
    }
    let size = got.text.chars().count() as u64;
    if c.end > size {
        let why = format!(
            "[{}:{}] is past the representation's {size} code points",
            c.start, c.end
        );
        return with(out, &[("status", word(MISMATCH)), ("why", word(&why))]);
    }
    let at = read::locate(&got, c.start, c.end)?;
    if (got.locator_scheme.as_str(), at.token.as_str()) != (x.scheme.as_str(), x.token.as_str()) {
        let why = format!(
            "the map locates [{}:{}] at {}:{}, not the cited {}:{}",
            c.start, c.end, got.locator_scheme, at.token, x.scheme, x.token
        );
        return with(out, &[("status", word(MISMATCH)), ("why", word(&why))]);
    }
    out.say("display", &at.display);
    let text: String = got
        .text
        .chars()
        .skip(c.start as usize)
        .take((c.end - c.start) as usize)
        .collect();
    with(out, &[("status", word(VERIFIED)), ("text", word(&text))])
}
