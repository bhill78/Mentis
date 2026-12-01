//! Record summaries (`mentis/record_summaries.py`): the one sentence a list row shows for a
//! record, kept beside the record in `<corpus>/presentation/record-summaries.json` or taken from
//! the record's own first sentence. Presentation only.

use std::path::Path;

use sha2::{Digest, Sha256};

use crate::pyjson::{Py, dict, loads};
use crate::stored::python_says;
use crate::{OpError, python};

/// What is kept for this Brain. A missing or unreadable file is no summaries, never an error.
#[derive(Debug)]
pub(crate) struct Summaries(Py);

impl Summaries {
    pub fn read(root: &Path) -> Result<Summaries, OpError> {
        let path = root.join("presentation").join("record-summaries.json");
        let Ok(bytes) = std::fs::read(path) else {
            return Ok(Summaries(Py::None));
        };
        let Ok(text) = String::from_utf8(bytes) else {
            return Ok(Summaries(Py::None));
        };
        let Some(data) = loads(&text) else {
            // Python reads some of what this parser doesn't (a lone surrogate, deep nesting).
            return Err(python_says("record summaries this can't read"));
        };
        let rows = data.get("summaries").filter(|rows| rows.is_dict());
        Ok(Summaries(rows.cloned().unwrap_or(Py::None)))
    }

    /// `kept_for`: the kept row of this record, if it was written for these words.
    pub fn kept_for(&self, entry: &str, words: &str) -> Option<&Py> {
        let row = self.0.get(entry).filter(|row| row.is_dict())?;
        row.get("summary").and_then(Py::as_str)?;
        let mut digest = String::with_capacity(64);
        for byte in Sha256::digest(words.as_bytes()).iter() {
            digest.push_str(&format!("{byte:02x}"));
        }
        (row.get("of").and_then(Py::as_str) == Some(digest.as_str())).then_some(row)
    }
}

/// Where a sentence ends in one line of words: `(?<=[.!?])["')\]]*\s+(?=["'(\[]?[A-Z0-9@#])`. Gives
/// the byte at which the first such break starts.
fn sentence_end(text: &str) -> Option<usize> {
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    for start in 1..chars.len() {
        if !matches!(chars[start - 1].1, '.' | '!' | '?') {
            continue;
        }
        let mut at = start;
        while chars
            .get(at)
            .is_some_and(|(_, c)| matches!(c, '"' | '\'' | ')' | ']'))
        {
            at += 1;
        }
        let spaces = at;
        while chars.get(at).is_some_and(|(_, c)| python::is_space(*c)) {
            at += 1;
        }
        if at == spaces {
            continue;
        }
        let opens = chars
            .get(at)
            .is_some_and(|(_, c)| matches!(c, '"' | '\'' | '(' | '['));
        let begins = |at: usize| {
            chars
                .get(at)
                .is_some_and(|(_, c)| matches!(c, 'A'..='Z' | '0'..='9' | '@' | '#'))
        };
        if (opens && begins(at + 1)) || begins(at) {
            return Some(chars[start].0);
        }
    }
    None
}

/// `_SENTENCE_END.split(text, maxsplit=1)[0]`.
fn first_sentence(text: &str) -> &str {
    sentence_end(text).map_or(text, |end| &text[..end])
}

fn one_line(text: &str) -> String {
    python::words(text).collect::<Vec<_>>().join(" ")
}

const LIMIT: usize = 140;

/// `derive`: the record's own first sentence, shortened at a word.
pub(crate) fn derive(words: &str, name: Option<&str>) -> Result<String, OpError> {
    let text = one_line(words);
    let mut lead = one_line(name.unwrap_or_default());
    if !lead.is_empty() {
        let lower = |text: &str| super::records::lowered(text);
        if lower(&text)?.starts_with(&lower(&lead)?) {
            lead = String::new();
        }
    }
    let mut first = if text.is_empty() {
        String::new()
    } else {
        first_sentence(&text).to_owned()
    };
    let length = first.chars().count();
    if length > 0 && length < 24 && text.chars().count() > length {
        // A first "sentence" of a few characters says nothing alone.
        let after = text[first.len()..].trim_start_matches(python::is_space);
        let rest = first_sentence(after);
        first = python::strip(&format!("{first} {rest}")).to_owned();
    }
    let said = match (lead.is_empty(), first.is_empty()) {
        (false, false) => format!("{lead}: {first}"),
        (false, true) => lead,
        (true, _) => first,
    };
    if said.chars().count() <= LIMIT {
        return Ok(said);
    }
    let head: String = said.chars().take(LIMIT).collect();
    let cut = head.rsplit_once(' ').map_or(head.as_str(), |(cut, _)| cut);
    let cut = cut.trim_end_matches([',', ';', ':', '\u{2014}', '-']);
    Ok(format!(
        "{}\u{2026}",
        if cut.is_empty() { head.as_str() } else { cut }
    ))
}

/// `web.ladder._summary` but for `by_alias`, which the caller adds: the sentence and where it came
/// from.
pub(crate) fn shown(
    kept: &Summaries,
    entry: &str,
    words: &str,
    name: Option<&str>,
) -> Result<Py, OpError> {
    let Some(row) = kept.kept_for(entry, words) else {
        return Ok(dict([
            ("text", Py::Str(derive(words, name)?)),
            ("source", Py::str("derived")),
        ]));
    };
    let field = |name: &str| row.get(name).cloned().unwrap_or(Py::None);
    let earlier = match row.get("earlier") {
        Some(earlier) if earlier.truthy() => earlier
            .as_list()
            .ok_or_else(|| python_says("earlier summaries that aren't a list"))?
            .len(),
        _ => 0,
    };
    Ok(dict([
        ("text", field("summary")),
        ("source", field("source")),
        ("by", field("by")),
        ("at", field("at")),
        ("model", field("model")),
        ("earlier", Py::int(earlier)),
    ]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_row_is_the_first_sentence_shortened_at_a_word() {
        let derived = |words: &str, name: Option<&str>| derive(words, name).unwrap();
        assert_eq!(
            derived("The first sentence is long enough. Then another.", None),
            "The first sentence is long enough."
        );
        assert_eq!(
            derived("Met. The rest of what was said here. More.", None),
            "Met. The rest of what was said here."
        );
        // A short first sentence takes the next, which keeps the quote the break had taken.
        assert_eq!(
            derived("It ends here.\"  (Then) this", None),
            "It ends here. \" (Then) this"
        );
        assert_eq!(
            derived("Do the work well.", Some("Reviewer")),
            "Reviewer: Do the work well."
        );
        assert_eq!(
            derived("Reviewer reviews.", Some("reviewer")),
            "Reviewer reviews."
        );
        let long = "word ".repeat(60);
        let cut = derived(&long, None);
        assert!(
            cut.ends_with('\u{2026}') && cut.chars().count() <= 141,
            "{cut}"
        );
    }
}
