//! A choice written into a reply instead of asked: `conversation/choices.py` and the pure
//! readings of `web/prose_decisions.py`, as Python's `re` reads them (`IGNORECASE` where the
//! pattern says it, whole-string Unicode `\s`, `\d` and `\b`).
//!
//! `tests/choices_superset.rs` compares every function here with the Python it ports.

use mentis_record::pyunicode;

/// One choice found, as `choices.find` returns it. `line` is 1-based.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Choice {
    pub line: usize,
    pub kind: &'static str,
    pub items: Vec<String>,
    pub lead: String,
}

/// One question a reply asks the owner, as `prose_decisions.questions_in` gives it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Question {
    pub question: String,
    /// Empty for the closing yes/no question, which has no invented choices.
    pub options: Vec<String>,
    pub because: &'static str,
}

const WRITTEN: &str = "written as a choice in the reply; asked here so it can be answered";
const LEAVE: &str = "the reply ends asking this; asked here so it can be answered";

fn space(c: char) -> bool {
    pyunicode::isspace(c)
}

fn strip(text: &str) -> &str {
    text.trim_matches(space)
}

/// A pattern letter under `re.IGNORECASE`: `i`, `s` and `k` also match their Unicode partners.
fn same(c: char, x: char) -> bool {
    c.to_ascii_lowercase() == x
        || match x {
            'i' => matches!(c, '\u{130}' | '\u{131}'),
            's' => c == '\u{17f}',
            'k' => c == '\u{212a}',
            _ => false,
        }
}

/// The text as characters, with the few things a pattern asks of a position.
struct Text(Vec<char>);

impl Text {
    fn new(text: &str) -> Text {
        Text(text.chars().collect())
    }

    fn len(&self) -> usize {
        self.0.len()
    }

    fn word_char(&self, at: usize) -> bool {
        self.0.get(at).is_some_and(|c| pyunicode::is_word(*c))
    }

    /// `\b` at `at`.
    fn bound(&self, at: usize) -> bool {
        let before = at > 0 && self.word_char(at - 1);
        before != self.word_char(at)
    }

    /// `\s*` from `at`.
    fn spaces(&self, mut at: usize) -> usize {
        while self.0.get(at).is_some_and(|c| space(*c)) {
            at += 1;
        }
        at
    }

    /// `\s+` from `at`.
    fn gap(&self, at: usize) -> Option<usize> {
        Some(self.spaces(at)).filter(|end| *end > at)
    }

    /// A literal under `IGNORECASE`.
    fn lit(&self, mut at: usize, word: &str) -> Option<usize> {
        for x in word.chars() {
            if !self.0.get(at).is_some_and(|c| same(*c, x)) {
                return None;
            }
            at += 1;
        }
        Some(at)
    }

    /// Words with `\s+` between them.
    fn phrase(&self, at: usize, words: &[&str]) -> Option<usize> {
        let mut at = at;
        for (n, word) in words.iter().enumerate() {
            if n > 0 {
                at = self.gap(at)?;
            }
            at = self.lit(at, word)?;
        }
        Some(at)
    }

    /// One of `phrases` at `at`, followed by `\b`.
    fn any_bounded(&self, at: usize, phrases: &[&[&str]]) -> bool {
        phrases
            .iter()
            .any(|p| self.phrase(at, p).is_some_and(|end| self.bound(end)))
    }

    /// `choices.CUE.search`.
    fn cue(&self) -> bool {
        (0..=self.len()).any(|at| self.bound(at) && self.cue_at(at))
    }

    fn cue_at(&self, at: usize) -> bool {
        if self.any_bounded(
            at,
            &[&["choose"], &["pick"], &["select"], &["prefer"], &["decide"]],
        ) {
            return true;
        }
        if let Some(after) = self.lit(at, "which").and_then(|e| self.gap(e))
            && self.any_bounded(
                after,
                &[
                    &["one"],
                    &["ones"],
                    &["option"],
                    &["options"],
                    &["of", "these"],
                    &["of", "them"],
                    &["of", "the"],
                    &["of", "those"],
                    &["would", "you"],
                    &["do", "you"],
                    &["should", "i"],
                    &["should", "we"],
                ],
            )
        {
            return true;
        }
        // options?\s*:
        if let Some(end) = self.lit(at, "option")
            && [Some(end), self.lit(end, "s")]
                .into_iter()
                .flatten()
                .any(|e| self.0.get(self.spaces(e)) == Some(&':'))
        {
            return true;
        }
        if self.any_bounded(
            at,
            &[
                &["would", "you", "like"],
                &["would", "you", "rather"],
                &["would", "you", "prefer"],
                &["do", "you", "want"],
                &["let", "me", "know", "which"],
                &["let", "me", "know", "whether"],
                &["your", "call"],
            ],
        ) {
            return true;
        }
        // should\s+(?:i|we)\b[^.\n]*\?
        for who in ["i", "we"] {
            if let Some(end) = self.phrase(at, &["should", who])
                && self.bound(end)
                && self.0[end..]
                    .iter()
                    .take_while(|c| !matches!(c, '.' | '\n'))
                    .any(|c| *c == '?')
            {
                return true;
            }
        }
        // either\b[^.\n]*\bor\b
        if let Some(end) = self.lit(at, "either")
            && self.bound(end)
        {
            let mut k = end;
            loop {
                if self.bound(k) && self.lit(k, "or").is_some_and(|e| self.bound(e)) {
                    return true;
                }
                match self.0.get(k) {
                    Some('.' | '\n') | None => break,
                    Some(_) => k += 1,
                }
            }
        }
        // ^\s*(?:which|(?:should|shall)\s+(?:i|we)|i\s+need\s+you\s+to)\b
        at == 0
            && self.any_bounded(
                self.spaces(0),
                &[
                    &["which"],
                    &["should", "i"],
                    &["should", "we"],
                    &["shall", "i"],
                    &["shall", "we"],
                    &["i", "need", "you", "to"],
                ],
            )
    }

    /// `choices.TRAIL.match`.
    fn trails(&self) -> bool {
        let Some(end) = self.lit(self.spaces(0), "which").filter(|e| self.bound(*e)) else {
            return false;
        };
        let Some(last) = self.0.iter().rposition(|c| !space(*c)) else {
            return false;
        };
        last >= end && self.0[last] == '?' && !self.0[end..last].contains(&'\n')
    }

    /// `prose_decisions.ASKS_READER.search`.
    fn asks_reader(&self) -> bool {
        if self.any_bounded(
            0,
            &[
                &["which"],
                &["would", "you"],
                &["do", "you"],
                &["should", "i"],
                &["should", "we"],
                &["shall", "i"],
                &["shall", "we"],
                &["i", "need", "you", "to"],
            ],
        ) {
            return true;
        }
        // `^(?:please\s+)?`: with it and, backtracking, without.
        let please = self.lit(0, "please").and_then(|e| self.gap(e));
        for start in [please, Some(0)].into_iter().flatten() {
            for verb in ["choose", "pick", "select", "decide"] {
                let Some(end) = self.lit(start, verb) else {
                    continue;
                };
                if self.spaces(end) == self.len() {
                    return true;
                }
                let Some(next) = self.gap(end) else {
                    continue;
                };
                if self.any_bounded(
                    next,
                    &[
                        &["one"],
                        &["which"],
                        &["whether"],
                        &["between"],
                        &["from"],
                        &["among"],
                        &["a", "option"],
                        &["an", "option"],
                        &["the", "one"],
                        &["one", "of"],
                        &["what"],
                    ],
                ) {
                    return true;
                }
            }
            for lead in [&["tell", "me"][..], &["let", "me", "know"][..]] {
                if let Some(next) = self.phrase(start, lead).and_then(|e| self.gap(e))
                    && self.any_bounded(next, &[&["which"], &["whether"]])
                {
                    return true;
                }
            }
        }
        (0..self.len()).any(|at| {
            self.bound(at)
                && self.any_bounded(
                    at,
                    &[
                        &["your", "call"],
                        &["your", "decision"],
                        &["your", "choice"],
                        &["your", "pick"],
                        &["for", "you", "to", "decide"],
                        &["need", "your", "decision"],
                        &["need", "your", "call"],
                        &["need", "your", "choice"],
                        &["needs", "your", "decision"],
                        &["needs", "your", "call"],
                        &["needs", "your", "choice"],
                    ],
                )
        })
    }

    /// The prefix of `ASKS_LEAVE`'s question at `at`, with its `\b`: every place it can end.
    fn leave_prefixes(&self, at: usize) -> Vec<usize> {
        [
            &["should", "i"][..],
            &["shall", "i"],
            &["do", "you", "want", "me", "to"],
            &["want", "me", "to"],
            &["would", "you", "like", "me", "to"],
            &["ok", "to"],
            &["okay", "to"],
            &["is", "it", "ok", "if", "i"],
            &["is", "it", "ok", "to"],
            &["is", "it", "okay", "if", "i"],
            &["is", "it", "okay", "to"],
        ]
        .iter()
        .filter_map(|p| self.phrase(at, p))
        .filter(|end| self.bound(*end))
        .collect()
    }
}

/// `choices.ITEM.match(line)`: the item's `rest`.
fn item(line: &str) -> Option<&str> {
    let (marker_end, bulleted) = marker(line)?;
    let after = &line[marker_end..];
    let rest = after.trim_start_matches(space);
    if rest.len() == after.len() || rest.is_empty() {
        return None;
    }
    let _ = bulleted;
    Some(ticked(rest).unwrap_or(rest))
}

/// `^\s{0,3}(?:[-*+]|\d{1,2}[.)])`: the byte the marker ends at, and whether it was a bullet.
fn marker(line: &str) -> Option<(usize, bool)> {
    let mut chars = line.char_indices().peekable();
    let mut leading = 0;
    while chars.peek().is_some_and(|(_, c)| space(*c)) {
        chars.next();
        leading += 1;
    }
    if leading > 3 {
        return None;
    }
    let (at, first) = chars.next()?;
    if matches!(first, '-' | '*' | '+') {
        return Some((at + 1, true));
    }
    if !pyunicode::isdecimal(first) {
        return None;
    }
    let (mut at, mut next) = chars.next()?;
    if pyunicode::isdecimal(next) {
        (at, next) = chars.next()?;
    }
    matches!(next, '.' | ')').then_some((at + 1, false))
}

/// `\[[ xX]\]\s+(?=\S)` at the start of `rest`: what follows the tick box, where something does.
fn ticked(rest: &str) -> Option<&str> {
    let after = rest.strip_prefix('[')?;
    let after = after.strip_prefix([' ', 'x', 'X'])?.strip_prefix(']')?;
    let words = after.trim_start_matches(space);
    (words.len() < after.len() && !words.is_empty()).then_some(words)
}

/// `choices.TICK.match(line)`.
fn tick(line: &str) -> bool {
    let Some((end, true)) = marker(line) else {
        return false;
    };
    let after = &line[end..];
    let rest = after.trim_start_matches(space);
    rest.len() < after.len() && ticked(rest).is_some()
}

/// `choices.LETTERED.match(rest)`.
fn lettered(rest: &str) -> bool {
    let rest = rest
        .strip_prefix("**")
        .or_else(|| rest.strip_prefix("__"))
        .unwrap_or(rest);
    let text = Text::new(rest);
    let at = usize::from(text.0.first() == Some(&'('));
    let letter = |c: Option<&char>| c.is_some_and(|c| matches!(c.to_ascii_lowercase(), 'a'..='h'));
    if letter(text.0.get(at))
        && matches!(text.0.get(at + 1), Some('.' | ')' | ':'))
        && text.0.get(at + 2).is_some_and(|c| space(*c))
    {
        return true;
    }
    let Some(end) = text.lit(0, "option").and_then(|e| text.gap(e)) else {
        return false;
    };
    (letter(text.0.get(end)) || text.0.get(end).is_some_and(|c| pyunicode::isdecimal(*c)))
        && text.bound(end + 1)
}

/// `choices.FENCE.match(line)`: the mark, the info word and what follows it.
fn fence(line: &str) -> Option<(char, usize, &str, &str)> {
    let rest = line.trim_start_matches(space);
    if line[..line.len() - rest.len()].chars().count() > 3 {
        return None;
    }
    let mark = rest.chars().next().filter(|c| matches!(c, '`' | '~'))?;
    let long = rest.chars().take_while(|c| *c == mark).count();
    if long < 3 {
        return None;
    }
    let after = rest[long..].trim_start_matches(space);
    let info_end = after.find(space).unwrap_or(after.len());
    Some((mark, long, &after[..info_end], &after[info_end..]))
}

/// A checklist's title as `find` reads it (`TITLE.search`, then `group(1) or group(2)`): `""`
/// where there is none, `None` where Python holds `None` (`title=""`).
fn title(rest: &str) -> Option<String> {
    let text = Text::new(rest);
    let key: Vec<char> = "title=".chars().collect();
    for at in 0..text.len() {
        if !text.bound(at) || !text.0[at..].starts_with(&key) {
            continue;
        }
        let value = &text.0[at + key.len()..];
        if value.first() == Some(&'"')
            && let Some(close) = value[1..].iter().position(|c| *c == '"')
        {
            return (close > 0).then(|| value[1..=close].iter().collect());
        }
        let word: String = value.iter().take_while(|c| !space(**c)).collect();
        if !word.is_empty() {
            return Some(word);
        }
    }
    Some(String::new())
}

fn cue(text: &str) -> bool {
    Text::new(text).cue()
}

fn lead_in(lines: &[&str], start: usize) -> String {
    for k in [start.checked_sub(1), start.checked_sub(2)].into_iter().flatten() {
        let line = strip(lines[k]);
        if !line.is_empty() {
            return if item(lines[k]).is_some() {
                String::new()
            } else {
                line.to_owned()
            };
        }
    }
    String::new()
}

fn trail(lines: &[&str], end: usize) -> String {
    for line in lines.iter().take(end + 2).skip(end) {
        let line = strip(line);
        if !line.is_empty() {
            return if Text::new(line).trails() {
                line.to_owned()
            } else {
                String::new()
            };
        }
    }
    String::new()
}

/// `choices.find(text)`. `Err` where Python raises (an empty `title=""` on a checklist of two
/// or more items), which its callers read as nothing to add.
pub fn find(text: &str) -> Result<Vec<Choice>, &'static str> {
    let mut out = Vec::new();
    if text.is_empty() {
        return Ok(out);
    }
    let lines: Vec<&str> = text.split('\n').collect();
    let (mut i, n) = (0, lines.len());
    while i < n {
        if let Some((mark, long, info, rest)) = fence(lines[i]) {
            let close: String = std::iter::repeat_n(mark, long).collect();
            let mut j = i + 1;
            while j < n && !strip(lines[j]).starts_with(&close) {
                j += 1;
            }
            if info == "checklist" {
                // An unclosed fence reads to the end.
                let items: Vec<String> = lines[(i + 1).min(n)..j.min(n)]
                    .iter()
                    .filter_map(|line| item(line))
                    .map(|rest| strip(rest).to_owned())
                    .collect();
                let said = title(rest);
                let mut lead = lead_in(&lines, i);
                if !cue(&lead) {
                    let after = trail(&lines, j + 1);
                    if !after.is_empty() {
                        lead = after;
                    }
                }
                if items.len() >= 2 {
                    let said = said.ok_or("a checklist with an empty title")?;
                    let titled = cue(&said);
                    if titled || cue(&lead) {
                        out.push(Choice {
                            line: i + 1,
                            kind: "checklist",
                            items,
                            lead: if titled { said } else { lead },
                        });
                    }
                }
            }
            i = j + 1;
            continue;
        }
        if item(lines[i]).is_some() {
            let mut j = i;
            while j < n && item(lines[j]).is_some() {
                j += 1;
            }
            let items: Vec<String> = lines[i..j]
                .iter()
                .filter_map(|line| item(line))
                .map(|rest| strip(rest).to_owned())
                .collect();
            let named = items.iter().filter(|x| lettered(x)).count();
            let mut lead = lead_in(&lines, i);
            if !cue(&lead) {
                let after = trail(&lines, j);
                if !after.is_empty() {
                    lead = after;
                }
            }
            if items.len() >= 2 && (cue(&lead) || named >= 2) {
                let ticks = lines[i..j].iter().all(|line| tick(line));
                out.push(Choice {
                    line: i + 1,
                    kind: if ticks { "checklist" } else { "list" },
                    items,
                    lead,
                });
            }
            i = j;
            continue;
        }
        i += 1;
    }
    Ok(out)
}

/// `prose_decisions._clean`.
fn clean(words: &str) -> String {
    let bare: String = words.chars().filter(|c| !matches!(c, '*' | '_' | '`')).collect();
    bare.split(space)
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// `prose_decisions.asks_reader`.
pub fn asks_reader(lead: &str) -> bool {
    let words = clean(lead);
    let words = words.trim_end_matches([' ', ':']);
    !words.is_empty() && (words.ends_with('?') || Text::new(words).asks_reader())
}

/// The last paragraph of `text`, split at `\n\s*\n`.
fn last_paragraph(text: &str) -> &str {
    let text = strip(text);
    // The last run of whitespace holding two newlines ends the paragraph before the last.
    let mut from = 0;
    let (mut newlines, mut run_open) = (0, false);
    for (at, c) in text.char_indices() {
        if space(c) {
            if !run_open {
                (run_open, newlines) = (true, 0);
            }
            if c == '\n' {
                newlines += 1;
                if newlines >= 2 {
                    from = at + 1;
                }
            }
        } else {
            run_open = false;
        }
    }
    strip(&text[from..])
}

/// `prose_decisions.leave_asked`: the yes/no question a reply ENDS on.
pub fn leave_asked(text: &str) -> Option<String> {
    let last = last_paragraph(text);
    if last.is_empty()
        || ["```", "~~~", "-", "*", "|", ">"]
            .iter()
            .any(|opening| last.starts_with(opening))
    {
        return None;
    }
    let t = Text::new(last);
    // `last` is stripped: its question mark, if it ends on one, is its last character.
    let end = t.len() - 1;
    if t.0[end] != '?' {
        return None;
    }
    for at in 0..end {
        let opens = at == 0 || t.0[at - 1] == '\n' || {
            let mut k = at;
            while k > 0 && space(t.0[k - 1]) {
                k -= 1;
            }
            k < at && k > 0 && matches!(t.0[k - 1], '.' | '!' | ':' | '?')
        };
        if !opens {
            continue;
        }
        for from in t.leave_prefixes(at) {
            if from <= end
                && (2..=300).contains(&(end - from))
                && !t.0[from..end].iter().any(|c| matches!(c, '?' | '\n'))
            {
                return Some(clean(&t.0[at..].iter().collect::<String>()));
            }
        }
    }
    None
}

/// `prose_decisions.questions_in` of a reply's text parts, in order.
pub fn questions_in(texts: &[&str]) -> Result<Vec<Question>, &'static str> {
    let mut out: Vec<Question> = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    for text in texts {
        for choice in find(text)? {
            let mut options = Vec::new();
            let mut keys: Vec<String> = Vec::new();
            for entry in &choice.items {
                let label = clean(entry);
                let key = pyunicode::casefold(&label);
                if !label.is_empty() && !keys.contains(&key) {
                    keys.push(key);
                    options.push(label);
                }
            }
            if options.len() < 2 || !asks_reader(&choice.lead) {
                continue;
            }
            let mut question = clean(&choice.lead);
            if seen.contains(&pyunicode::casefold(&question)) {
                question = format!("{question} (line {})", choice.line);
            }
            seen.push(pyunicode::casefold(&question));
            out.push(Question {
                question,
                options,
                because: WRITTEN,
            });
        }
    }
    if let Some(last) = texts.last()
        && let Some(question) = leave_asked(last)
        && !seen.contains(&pyunicode::casefold(&question))
    {
        out.push(Question {
            question,
            options: Vec::new(),
            because: LEAVE,
        });
    }
    Ok(out)
}
