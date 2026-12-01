//! The words a work item is titled and summarised by (`operational/work_overview.py`): `_plain_line`,
//! `_clip`, `_sentences` and `_without_leading_mentions`, exactly.
//!
//! Python writes these with `re`; each pattern here is matched by hand, as `re` matches it
//! (leftmost, alternatives in order, greedy and lazy repetition with its backtracking), over code
//! points, with `re`'s own `\s`, `\w` and `\d` (`mentis_record::pyunicode`, Python's tables).
//! `tests/current_work_text.rs` holds every function to Python's on generated text.

use mentis_record::pyunicode::{is_word, isdecimal, isspace};

/// `str.splitlines()`.
pub fn splitlines(text: &str) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    let mut out = Vec::new();
    let mut line = String::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let ends = matches!(
            c,
            '\n' | '\r'
                | '\u{b}'
                | '\u{c}'
                | '\u{1c}'
                | '\u{1d}'
                | '\u{1e}'
                | '\u{85}'
                | '\u{2028}'
                | '\u{2029}'
        );
        if ends {
            out.push(std::mem::take(&mut line));
            if c == '\r' && chars.get(i + 1) == Some(&'\n') {
                i += 1;
            }
        } else {
            line.push(c);
        }
        i += 1;
    }
    if !line.is_empty() {
        out.push(line);
    }
    out
}

/// `" ".join(text.split())`.
pub fn squeeze(text: &str) -> String {
    text.split(isspace)
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

fn strip(text: &str) -> &str {
    text.trim_matches(isspace)
}

/// `_clip(text, limit)`: `None` for nothing; cut to `limit` code points with `…`.
pub fn clip(text: Option<&str>, limit: usize) -> Option<String> {
    let text = text.filter(|t| !t.is_empty())?;
    if text.chars().count() <= limit {
        return Some(text.to_owned());
    }
    let head: String = text.chars().take(limit.saturating_sub(1)).collect();
    let mut out = head.trim_end_matches(isspace).to_owned();
    out.push('\u{2026}');
    Some(out)
}

/// `re.sub(pattern, repl, line)` for a pattern matched at a position by `at`: `Some((end,
/// replacement))` where it matches there.
fn sub(chars: &[char], at: impl Fn(&[char], usize) -> Option<(usize, String)>) -> Vec<char> {
    let mut out = Vec::with_capacity(chars.len());
    let mut i = 0;
    while i < chars.len() {
        if let Some((end, put)) = at(chars, i) {
            out.extend(put.chars());
            i = end;
        } else {
            out.push(chars[i]);
            i += 1;
        }
    }
    out
}

fn text_of(chars: &[char]) -> String {
    chars.iter().collect()
}

/// `!\[([^\]]*)\]\([^)]*\)` -> `\1`
fn image(c: &[char], i: usize) -> Option<(usize, String)> {
    if c.get(i) != Some(&'!') || c.get(i + 1) != Some(&'[') {
        return None;
    }
    let close = (i + 2..c.len()).find(|&k| c[k] == ']')?;
    link_tail(c, close).map(|end| (end, text_of(&c[i + 2..close])))
}

/// `\]\([^)]*\)` from `close`, the `]`: where it ends.
fn link_tail(c: &[char], close: usize) -> Option<usize> {
    if c.get(close + 1) != Some(&'(') {
        return None;
    }
    let shut = (close + 2..c.len()).find(|&k| c[k] == ')')?;
    Some(shut + 1)
}

/// `\[([^\]]+)\]\([^)]*\)` -> `\1`
fn link(c: &[char], i: usize) -> Option<(usize, String)> {
    if c.get(i) != Some(&'[') {
        return None;
    }
    let close = (i + 1..c.len()).find(|&k| c[k] == ']')?;
    if close == i + 1 {
        return None;
    }
    link_tail(c, close).map(|end| (end, text_of(&c[i + 1..close])))
}

/// `\[\[([^\]]+)\]\]` -> `\1`
fn wiki(c: &[char], i: usize) -> Option<(usize, String)> {
    if c.get(i) != Some(&'[') || c.get(i + 1) != Some(&'[') {
        return None;
    }
    let close = (i + 2..c.len()).find(|&k| c[k] == ']')?;
    if close == i + 2 || c.get(close + 1) != Some(&']') {
        return None;
    }
    Some((close + 2, text_of(&c[i + 2..close])))
}

/// `` `+([^`]*)`+ `` -> `\1`
fn code(c: &[char], i: usize) -> Option<(usize, String)> {
    if c.get(i) != Some(&'`') {
        return None;
    }
    let run = (i..c.len()).take_while(|&k| c[k] == '`').count();
    let after = i + run;
    // the opening run whole, then what is not a backtick, then a closing run, greedy
    let inner_end = (after..c.len()).find(|&k| c[k] == '`');
    if let Some(close) = inner_end {
        let shut = (close..c.len()).take_while(|&k| c[k] == '`').count();
        return Some((close + shut, text_of(&c[after..close])));
    }
    // no closing backtick: the opening run gives one back to close itself, with nothing between
    if run >= 2 {
        return Some((after, String::new()));
    }
    None
}

/// `(\*\*|__)(.+?)\1` -> `\2`
fn strong(c: &[char], i: usize) -> Option<(usize, String)> {
    let mark = match (c.get(i), c.get(i + 1)) {
        (Some('*'), Some('*')) => '*',
        (Some('_'), Some('_')) => '_',
        _ => return None,
    };
    let from = i + 2;
    let mut end = from + 1;
    while end + 1 < c.len() {
        if c[end] == mark && c[end + 1] == mark {
            return Some((end + 2, text_of(&c[from..end])));
        }
        end += 1;
    }
    None
}

fn word_or_star(c: Option<&char>) -> bool {
    c.is_some_and(|&c| c == '*' || is_word(c))
}

/// `(?<![\w*])[*_](\S(?:.*?\S)?)[*_](?![\w*])` -> `\1`
fn emphasis(c: &[char], i: usize) -> Option<(usize, String)> {
    if !matches!(c.get(i), Some('*' | '_')) {
        return None;
    }
    if i > 0 && word_or_star(c.get(i - 1)) {
        return None;
    }
    let s = i + 1;
    if !c.get(s).is_some_and(|&ch| !isspace(ch)) {
        return None;
    }
    let closes = |p: usize| matches!(c.get(p), Some('*' | '_')) && !word_or_star(c.get(p + 1));
    // the optional `(?:.*?\S)` first, lazily longer
    let mut p = s + 1;
    while p < c.len() {
        if !isspace(c[p]) && closes(p + 1) {
            return Some((p + 2, text_of(&c[s..=p])));
        }
        p += 1;
    }
    if closes(s + 1) {
        return Some((s + 2, text_of(&c[s..=s])));
    }
    None
}

/// `~~(.+?)~~` -> `\1`
fn strike(c: &[char], i: usize) -> Option<(usize, String)> {
    if c.get(i) != Some(&'~') || c.get(i + 1) != Some(&'~') {
        return None;
    }
    let from = i + 2;
    let mut end = from + 1;
    while end + 1 < c.len() {
        if c[end] == '~' && c[end + 1] == '~' {
            return Some((end + 2, text_of(&c[from..end])));
        }
        end += 1;
    }
    None
}

/// `_LEAD`: `^\s*(?:#{1,6}\s+|>\s*|[-*+]\s+(?:\[[ xX]\]\s+)?|\d+[.)]\s+)+`, where it ends.
fn lead(c: &[char]) -> usize {
    let spaces = |from: usize| (from..c.len()).take_while(|&k| isspace(c[k])).count();
    let start = spaces(0);
    let one = |p: usize| -> Option<usize> {
        match c.get(p)? {
            '#' => {
                let run = (p..c.len()).take_while(|&k| c[k] == '#').count();
                if run > 6 {
                    return None;
                }
                let sp = spaces(p + run);
                (sp > 0).then_some(p + run + sp)
            }
            '>' => Some(p + 1 + spaces(p + 1)),
            '-' | '*' | '+' => {
                let sp = spaces(p + 1);
                if sp == 0 {
                    return None;
                }
                let q = p + 1 + sp;
                if c.get(q) == Some(&'[')
                    && matches!(c.get(q + 1), Some(' ' | 'x' | 'X'))
                    && c.get(q + 2) == Some(&']')
                {
                    let sp2 = spaces(q + 3);
                    if sp2 > 0 {
                        return Some(q + 3 + sp2);
                    }
                }
                Some(q)
            }
            d if isdecimal(*d) => {
                let run = (p..c.len()).take_while(|&k| isdecimal(c[k])).count();
                if !matches!(c.get(p + run), Some('.' | ')')) {
                    return None;
                }
                let sp = spaces(p + run + 1);
                (sp > 0).then_some(p + run + 1 + sp)
            }
            _ => None,
        }
    };
    let mut at = start;
    let mut matched = false;
    while let Some(next) = one(at) {
        at = next;
        matched = true;
    }
    if matched { at } else { 0 }
}

fn rule_only(line: &str) -> bool {
    line.chars()
        .all(|ch| matches!(ch, '-' | '*' | '_' | '=' | '`' | '~' | '|' | ':') || isspace(ch))
}

/// One line made plain, as `_plain_line` makes each: its leading Markdown off, then images, links,
/// wiki links, code, bold, emphasis and strike-through to their words, then its words squeezed.
fn plain(line: &str) -> String {
    let chars: Vec<char> = line.chars().collect();
    let mut c: Vec<char> = chars[lead(&chars)..].to_vec();
    for pattern in [image, link, wiki, code, strong, emphasis, strike] {
        c = sub(&c, pattern);
    }
    squeeze(&text_of(&c))
}

/// `_plain_line(text)`: the first non-empty line of some Markdown, as plain text.
pub fn plain_line(text: Option<&str>) -> Option<String> {
    for line in splitlines(text.unwrap_or("")) {
        let line = plain(&line);
        if !line.is_empty() && !rule_only(&line) {
            return Some(line);
        }
    }
    None
}

/// `_sentences(text, limit)`: one or two sentences of some prose, plain, read only as far as the
/// start of a third.
pub fn sentences(text: Option<&str>, limit: usize) -> Option<String> {
    let mut flat: Vec<char> = Vec::new();
    let mut ends = 0usize;
    for line in splitlines(text.unwrap_or("")) {
        let piece = squeeze(&plain_line(Some(&line)).unwrap_or_default());
        if piece.is_empty() {
            continue;
        }
        let before = flat.len();
        if !flat.is_empty() {
            flat.push(' ');
        }
        flat.extend(piece.chars());
        let from = before.saturating_sub(1);
        ends += (from..flat.len().saturating_sub(1))
            .filter(|&k| matches!(flat[k], '.' | '!' | '?') && flat[k + 1] == ' ')
            .count();
        if ends >= 2 {
            break;
        }
    }
    if flat.is_empty() {
        return None;
    }
    // re.split(r"(?<=[.!?])\s+", flat)[:2]
    let mut parts: Vec<String> = Vec::new();
    let mut part = String::new();
    let mut k = 0;
    while k < flat.len() {
        if isspace(flat[k]) && k > 0 && matches!(flat[k - 1], '.' | '!' | '?') {
            parts.push(std::mem::take(&mut part));
            while k < flat.len() && isspace(flat[k]) {
                k += 1;
            }
            continue;
        }
        part.push(flat[k]);
        k += 1;
    }
    parts.push(part);
    let two = parts.into_iter().take(2).collect::<Vec<_>>().join(" ");
    clip(Some(&two), limit)
}

/// `_MENTIONS.sub("", line, count=1)`: `^\s*(?:@[\w.\-]+[\s,:]*)+` off the line's start.
fn without_mentions(line: &str) -> String {
    let c: Vec<char> = line.chars().collect();
    let mut at = (0..c.len()).take_while(|&k| isspace(c[k])).count();
    let mut matched = false;
    loop {
        if c.get(at) != Some(&'@') {
            break;
        }
        let name = (at + 1..c.len())
            .take_while(|&k| is_word(c[k]) || c[k] == '.' || c[k] == '-')
            .count();
        if name == 0 {
            break;
        }
        at += 1 + name;
        at += (at..c.len())
            .take_while(|&k| isspace(c[k]) || c[k] == ',' || c[k] == ':')
            .count();
        matched = true;
    }
    if matched {
        text_of(&c[at..])
    } else {
        line.to_owned()
    }
}

/// `_without_leading_mentions(text)`: a request's words without the @mentions that open it. Words
/// that are only mentions are kept as they were.
pub fn without_leading_mentions(text: &str) -> String {
    if text.is_empty() {
        return String::new();
    }
    let lines = splitlines(text);
    for (i, line) in lines.iter().enumerate() {
        if strip(line).is_empty() {
            continue;
        }
        let rest = without_mentions(line);
        if !strip(&rest).is_empty() {
            let mut out = vec![rest];
            out.extend(lines[i + 1..].iter().cloned());
            return out.join("\n");
        }
        if !lines[i + 1..].iter().any(|x| !strip(x).is_empty()) {
            return text.to_owned();
        }
    }
    text.to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markdown_reads_as_its_words() {
        assert_eq!(
            plain_line(Some("## **Fix** the `build` [now](http://x)")),
            Some("Fix the build now".into())
        );
        assert_eq!(plain_line(Some("---\n\n- [ ] _do_ it")), Some("do it".into()));
        assert_eq!(plain_line(Some("***a***")), Some("*a*".into()));
        assert_eq!(plain_line(Some("``")), None);
        assert_eq!(plain_line(Some("snake_case_name")), Some("snake_case_name".into()));
        assert_eq!(clip(Some("abcdef"), 4), Some("abc\u{2026}".into()));
        assert_eq!(clip(Some(""), 4), None);
    }

    #[test]
    fn two_sentences_and_no_more() {
        assert_eq!(
            sentences(Some("One. Two!\nThree? Four."), 280),
            Some("One. Two!".into())
        );
        assert_eq!(sentences(Some("\n\n"), 280), None);
    }

    #[test]
    fn mentions_that_open_a_request_are_not_its_title() {
        assert_eq!(without_leading_mentions("@Caretaker I approve"), "I approve");
        assert_eq!(without_leading_mentions("@Caretaker\nDo X"), "Do X");
        assert_eq!(without_leading_mentions("@Caretaker"), "@Caretaker");
    }
}
