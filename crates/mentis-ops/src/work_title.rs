//! `operational.work_overview._title`: what a request is headed by wherever current work is listed.
//! The question a form asked, else the request post's words without the @mentions that open them,
//! else why it was asked: the first line that says anything, as plain text, cut at 90 characters.
//!
//! Python's seven Markdown substitutions and its lead and mention patterns are walked here by hand,
//! in Python's order and with its backtracking. `None` from [`plain_line`] or
//! [`without_leading_mentions`] where whether a character beyond Latin and general punctuation is a
//! word character decides the answer: Python's tables say, so the caller forwards.

use crate::python;

/// `TITLE_MAX`.
const MOST: usize = 90;

/// Python's `\w`, as far as it is plainly the same here.
fn word(c: char) -> Option<bool> {
    if c.is_ascii() {
        return Some(c.is_ascii_alphanumeric() || c == '_');
    }
    match c {
        '\u{c0}'..='\u{24f}' => Some(!matches!(c, '\u{d7}' | '\u{f7}')),
        '\u{2000}'..='\u{206f}' => Some(false),
        _ if python::is_space(c) => Some(false),
        // Emoji and pictographs are never word characters.
        '\u{2190}'..='\u{2bff}' if !c.is_alphanumeric() => Some(false),
        '\u{1f000}'..='\u{1faff}' if !c.is_alphanumeric() => Some(false),
        _ => None,
    }
}

fn space(c: char) -> bool {
    python::is_space(c)
}

/// The first index at or after `from` holding `wanted`.
fn find(s: &[char], from: usize, wanted: char) -> Option<usize> {
    (from..s.len()).find(|&i| s[i] == wanted)
}

/// `re.sub` of one pattern: at each position in turn, `at` answers the match's end and what
/// replaces it.
fn sub(
    s: &[char],
    mut at: impl FnMut(&[char], usize) -> Option<Option<(usize, usize, usize)>>,
) -> Option<Vec<char>> {
    let mut out = Vec::with_capacity(s.len());
    let mut i = 0;
    while i < s.len() {
        match at(s, i)? {
            Some((end, from, to)) => {
                out.extend_from_slice(&s[from..to]);
                i = end;
            }
            None => {
                out.push(s[i]);
                i += 1;
            }
        }
    }
    Some(out)
}

/// `[label](target)` from `open`, the label at least `least` characters: `(end, label)`.
fn linked(s: &[char], open: usize, least: usize) -> Option<(usize, usize, usize)> {
    if s.get(open) != Some(&'[') {
        return None;
    }
    let close = find(s, open + 1, ']')?;
    if close - open - 1 < least || s.get(close + 1) != Some(&'(') {
        return None;
    }
    let end = find(s, close + 2, ')')?;
    Some((end + 1, open + 1, close))
}

/// `(delimiter)(.+?)(delimiter)`, the delimiter two of `mark`.
fn doubled(s: &[char], i: usize, mark: char) -> Option<(usize, usize, usize)> {
    if s.get(i) != Some(&mark) || s.get(i + 1) != Some(&mark) {
        return None;
    }
    let close = (i + 3..s.len().saturating_sub(1)).find(|&j| s[j] == mark && s[j + 1] == mark)?;
    Some((close + 2, i + 2, close))
}

/// `` `+([^`]*)`+ ``.
fn code(s: &[char], i: usize) -> Option<(usize, usize, usize)> {
    if s[i] != '`' {
        return None;
    }
    let run = s[i..].iter().take_while(|&&c| c == '`').count();
    let after = i + run;
    match find(s, after, '`') {
        Some(close) => {
            let end = close + s[close..].iter().take_while(|&&c| c == '`').count();
            Some((end, after, close))
        }
        // Nothing closes the run: it gives its last backtick back to close itself.
        None if run >= 2 => Some((after, after, after)),
        None => None,
    }
}

/// `(?<![\w*])[*_](\S(?:.*?\S)?)[*_](?![\w*])`.
fn emphasis(s: &[char], i: usize) -> Option<Option<(usize, usize, usize)>> {
    let mark = |c: char| c == '*' || c == '_';
    if !mark(s[i]) || s.get(i + 1).is_none_or(|&c| space(c)) {
        return Some(None);
    }
    if i > 0 && (s[i - 1] == '*' || word(s[i - 1])?) {
        return Some(None);
    }
    // A closing mark at `j`: followed by neither a word character nor `*`.
    let closes = |j: usize| -> Option<bool> {
        if !s.get(j).is_some_and(|&c| mark(c)) {
            return Some(false);
        }
        match s.get(j + 1) {
            None => Some(true),
            Some('*') => Some(false),
            Some(&next) => Some(!word(next)?),
        }
    };
    // The optional group first, as short as it closes; then the one character alone.
    for j in i + 3..s.len() {
        if !space(s[j - 1]) && closes(j)? {
            return Some(Some((j + 1, i + 1, j)));
        }
    }
    if closes(i + 2)? {
        return Some(Some((i + 3, i + 1, i + 2)));
    }
    Some(None)
}

/// `_LEAD`: headings, quotes, bullets, tick boxes and numbers that open a line.
fn lead(s: &[char]) -> Option<usize> {
    let spaces = |mut i: usize| {
        while s.get(i).is_some_and(|&c| space(c)) {
            i += 1;
        }
        i
    };
    let mut taken = 0;
    let mut i = spaces(0);
    loop {
        let Some(&c) = s.get(i) else { break };
        let spaced = |j: usize| s.get(j).is_some_and(|&c| space(c));
        let next = if c == '#' {
            let marks = s[i..].iter().take_while(|&&c| c == '#').count();
            (marks <= 6 && spaced(i + marks)).then(|| spaces(i + marks))
        } else if c == '>' {
            Some(spaces(i + 1))
        } else if matches!(c, '-' | '*' | '+') && spaced(i + 1) {
            let j = spaces(i + 1);
            let boxed = s.get(j) == Some(&'[')
                && matches!(s.get(j + 1), Some(' ' | 'x' | 'X'))
                && s.get(j + 2) == Some(&']')
                && spaced(j + 3);
            Some(if boxed { spaces(j + 3) } else { j })
        } else if c.is_numeric() {
            // `\d` is any decimal digit; which others count is Python's.
            let digits = s[i..].iter().take_while(|c| c.is_ascii_digit()).count();
            if s.get(i + digits)
                .is_some_and(|c| !c.is_ascii() && c.is_numeric())
            {
                return None;
            }
            (digits > 0 && matches!(s.get(i + digits), Some('.' | ')')) && spaced(i + digits + 1))
                .then(|| spaces(i + digits + 1))
        } else {
            None
        };
        match next {
            Some(next) => {
                taken = next;
                i = next;
            }
            None => break,
        }
    }
    Some(taken)
}

/// `_plain_line`: the first non-empty line of some Markdown, as plain text.
pub fn plain_line(text: &str) -> Option<Option<String>> {
    for line in python::lines(text) {
        let chars: Vec<char> = line.chars().collect();
        let mut s = chars[lead(&chars)?..].to_vec();
        // Images, links, wiki links, code, bold, emphasis, strike.
        s = sub(&s, |s, i| {
            Some((s[i] == '!').then(|| linked(s, i + 1, 0)).flatten())
        })?;
        s = sub(&s, |s, i| Some(linked(s, i, 1)))?;
        s = sub(&s, |s, i| {
            if s[i] != '[' || s.get(i + 1) != Some(&'[') {
                return Some(None);
            }
            Some(find(s, i + 2, ']').and_then(|close| {
                (close > i + 2 && s.get(close + 1) == Some(&']')).then_some((
                    close + 2,
                    i + 2,
                    close,
                ))
            }))
        })?;
        s = sub(&s, |s, i| Some(code(s, i)))?;
        s = sub(&s, |s, i| {
            Some(doubled(s, i, '*').or_else(|| doubled(s, i, '_')))
        })?;
        s = sub(&s, emphasis)?;
        s = sub(&s, |s, i| Some(doubled(s, i, '~')))?;
        let plain: String = s.into_iter().collect();
        let plain = python::words(&plain).collect::<Vec<_>>().join(" ");
        let rule = |c: char| "-*_=`~|:".contains(c) || space(c);
        if !plain.is_empty() && !plain.chars().all(rule) {
            return Some(Some(plain));
        }
    }
    Some(None)
}

/// `_MENTIONS`: how many characters the mentions that open `line` take.
fn mentions(s: &[char]) -> Option<usize> {
    let mut i = 0;
    while s.get(i).is_some_and(|&c| space(c)) {
        i += 1;
    }
    let mut taken = 0;
    while s.get(i) == Some(&'@') {
        let mut j = i + 1;
        while let Some(&c) = s.get(j) {
            if matches!(c, '.' | '-') || word(c)? {
                j += 1;
            } else {
                break;
            }
        }
        if j == i + 1 {
            break;
        }
        while s.get(j).is_some_and(|&c| space(c) || c == ',' || c == ':') {
            j += 1;
        }
        taken = j;
        i = j;
    }
    Some(taken)
}

/// `_without_leading_mentions`: the words without the mentions that open them, or all of them where
/// they are nothing but mentions.
pub fn without_leading_mentions(text: &str) -> Option<String> {
    let lines: Vec<&str> = python::lines(text).collect();
    let blank = |line: &str| python::strip(line).is_empty();
    for (at, line) in lines.iter().enumerate() {
        if blank(line) {
            continue;
        }
        let chars: Vec<char> = line.chars().collect();
        let rest: String = chars[mentions(&chars)?..].iter().collect();
        if !blank(&rest) {
            let mut out = vec![rest.as_str()];
            out.extend(&lines[at + 1..]);
            return Some(out.join("\n"));
        }
        if lines[at + 1..].iter().all(|line| blank(line)) {
            break;
        }
    }
    Some(text.to_owned())
}

/// `_clip(line, TITLE_MAX)`.
fn clip(line: String) -> String {
    if line.chars().count() <= MOST {
        return line;
    }
    let cut: String = line.chars().take(MOST - 1).collect();
    format!("{}…", cut.trim_end_matches(space))
}

/// `_title`. `Some(None)` where nothing says anything; `None` where Python has to say.
pub fn title(question: Option<&str>, words: &str, because: Option<&str>) -> Option<Option<String>> {
    if let Some(question) = question
        && let Some(line) = plain_line(question)?
    {
        return Some(Some(clip(line)));
    }
    if let Some(line) = plain_line(&without_leading_mentions(words)?)? {
        return Some(Some(clip(line)));
    }
    Some(plain_line(because.unwrap_or_default())?.map(clip))
}
