//! Worker `check_rendering`: `render_check.check`, `about_unresolved` and `said` as a dry run says them,
//! over the UI's own readers. **The engine and the bundle are `mentis_extract`'s:** nothing here reads
//! Markdown. Python's module stays, whole, for what posting checks (`dispatch`, `respond`, `responses`)
//! until R7.
//!
//! **What this forwards, whole:**
//!
//! - **A draft that could hold a written choice.** `with_choices` warns of one when the run raised no
//!   decision, and that takes the grant's `instance`, which the mirror doesn't hold, and `choices.find`'s
//!   regular expressions. A choice is two or more list items, so a draft with fewer than two lines that
//!   could start one holds none, and its answer can't depend on either.
//! - **Anything the engine fails at,** whose words name Python's own exception. And what the reader
//!   hands back that isn't a well-formed report.
//!
//! `syntax=` without a draft is answered from [`crate::renderer_syntax`], `renderers.py`'s words,
//! held to them byte for byte by `--test object_reads`.

use std::collections::HashMap;

use mentis_extract::MAX_CHARS;
use mentis_record::{Flow, Param, READ_SCOPE_LIMIT, ReadClass, ReadScope, RecordReader};
use serde_json::{Map, Value};

use crate::pyjson::{self, Py, dict};
use crate::renderer_syntax::BLOCKS;
use crate::window::reads::{CONTRIBUTION, CONVERSATION, heads};
use crate::window::{Prepared, Window, python_says};
use crate::{Budget, OpError, ReadAnswer, ReadOp, ReadRequest, python};

/// `render_check.BUILD_FILE`.
const BUILD_FILE: &str = "build-identity.json";

const DRY_RUN: &str = "a dry run: nothing was written. ";
const CLEAN: &str = "No problems: every marked block in it renders.";

/// Whether this line could start a list item: `ITEM`, `conversation/choices.py:52`, read generously.
fn could_be_an_item(line: &str) -> bool {
    let line = line.trim_start_matches(python::is_space);
    line.chars()
        .next()
        .is_some_and(|c| matches!(c, '-' | '*' | '+') || c.is_numeric())
}

/// Characters outside ASCII that Python's `re.IGNORECASE` matches with an ASCII letter of a cue
/// (`K` with k, `\u{17f}` with s, the dotted and dotless i): a line holding one is read by Python.
fn folds_to_ascii(c: char) -> bool {
    matches!(c, '\u{212a}' | '\u{17f}' | '\u{130}' | '\u{131}')
}

/// A line, ASCII-lowercased, for the small grammar of `choices.CUE` and `choices.TRAIL`.
/// GENEROUS WHERE PYTHON'S TABLES DECIDE: a word boundary is taken wherever the neighbour is not
/// an ASCII word character, so a letter outside ASCII never hides a cue.
struct Said(Vec<char>);

impl Said {
    fn new(line: &str) -> Said {
        Said(line.chars().map(|c| c.to_ascii_lowercase()).collect())
    }

    fn word_char(&self, at: usize) -> bool {
        self.0.get(at).is_some_and(|c| c.is_ascii_alphanumeric() || *c == '_')
    }

    /// `\b` before `at`, read generously.
    fn opens(&self, at: usize) -> bool {
        at == 0 || !self.word_char(at - 1)
    }

    /// `\b` after a word ending before `at`, read generously.
    fn closes(&self, at: usize) -> bool {
        !self.word_char(at)
    }

    /// These letters at `at`: where they end.
    fn lit(&self, at: usize, word: &str) -> Option<usize> {
        let mut end = at;
        for c in word.chars() {
            if self.0.get(end) != Some(&c) {
                return None;
            }
            end += 1;
        }
        Some(end)
    }

    /// `\s+` at `at`: where it ends.
    fn gap(&self, at: usize) -> Option<usize> {
        let mut end = at;
        while self.0.get(end).is_some_and(|c| python::is_space(*c)) {
            end += 1;
        }
        (end > at).then_some(end)
    }

    /// `\s*` at `at`.
    fn spaces(&self, at: usize) -> usize {
        self.gap(at).unwrap_or(at)
    }

    /// Words with `\s+` between them, the last one closed (`a\s+b\s+c\b`): where they end.
    fn words(&self, at: usize, words: &[&str]) -> Option<usize> {
        let mut end = at;
        for (n, word) in words.iter().enumerate() {
            if n > 0 {
                end = self.gap(end)?;
            }
            end = self.lit(end, word)?;
        }
        self.closes(end).then_some(end)
    }

    fn any(&self, at: usize, phrases: &[&[&str]]) -> Option<usize> {
        phrases.iter().find_map(|phrase| self.words(at, phrase))
    }

    /// `^\s*(?:which|(?:should|shall)\s+(?:i|we)|i\s+need\s+you\s+to)\b`: how a lead-in opens.
    fn opens_asking(&self) -> bool {
        self.any(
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
        .is_some()
    }

    /// `choices.CUE.search(line)`, generously.
    fn asks(&self) -> bool {
        if self.opens_asking() {
            return true;
        }
        (0..self.0.len()).any(|at| self.opens(at) && self.asks_at(at))
    }

    fn asks_at(&self, at: usize) -> bool {
        // choose | pick | select | prefer | decide, whole words
        if self
            .any(at, &[&["choose"], &["pick"], &["select"], &["prefer"], &["decide"]])
            .is_some()
        {
            return true;
        }
        // which one(s) | option(s) | of these/them/the/those | would you | do you | should i/we
        if let Some(next) = self.lit(at, "which").and_then(|end| self.gap(end))
            && self
                .any(
                    next,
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
                .is_some()
        {
            return true;
        }
        // option(s) :
        if let Some(end) = self.lit(at, "option") {
            let end = self.lit(end, "s").unwrap_or(end);
            if self.0.get(self.spaces(end)) == Some(&':') {
                return true;
            }
        }
        // would you like/rather/prefer | do you want | let me know which/whether | your call
        if self
            .any(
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
            )
            .is_some()
        {
            return true;
        }
        // should i/we .. ?  with no full stop between
        if let Some(end) = self.any(at, &[&["should", "i"], &["should", "we"]])
            && self.0[end..].iter().take_while(|c| **c != '.').any(|c| *c == '?')
        {
            return true;
        }
        // either .. or  with no full stop between
        if let Some(end) = self.words(at, &["either"]) {
            let mut k = end;
            while k < self.0.len() && self.0[k] != '.' {
                if self.opens(k) && self.words(k, &["or"]).is_some() {
                    return true;
                }
                k += 1;
            }
        }
        false
    }

    /// `choices.TRAIL`: `^\s*which\b[^\n]*\?\s*$`.
    fn trails(&self) -> bool {
        self.words(self.spaces(0), &["which"]).is_some()
            && self.0.iter().rev().find(|c| !python::is_space(**c)) == Some(&'?')
    }
}

fn blank(line: &str) -> bool {
    line.chars().all(python::is_space)
}

/// Whether this line is SURELY a list item as `choices.ITEM` reads one. False for anything a
/// character outside ASCII could decide: Python then reads it, and nothing is ruled out by it.
fn surely_an_item(line: &str) -> bool {
    if !line.is_ascii() {
        return false;
    }
    let c: Vec<char> = line.chars().collect();
    let mut at = 0;
    while at < c.len() && python::is_space(c[at]) {
        at += 1;
    }
    if at > 3 {
        return false;
    }
    match c.get(at) {
        Some('-' | '*' | '+') => at += 1,
        Some(d) if d.is_ascii_digit() => {
            at += 1;
            if c.get(at).is_some_and(char::is_ascii_digit) {
                at += 1;
            }
            if !matches!(c.get(at), Some('.' | ')')) {
                return false;
            }
            at += 1;
        }
        _ => return false,
    }
    // `\s+`, then something that is not space.
    c.get(at).is_some_and(|x| python::is_space(*x)) && c[at..].iter().any(|x| !python::is_space(*x))
}

/// Whether this line could be a lead-in that asks for a choice (`choices.CUE`).
fn could_ask(line: &str) -> bool {
    line.chars().any(folds_to_ascii) || Said::new(line).asks()
}

/// Whether this line could be the question after a list that asks which of it (`choices.TRAIL`).
fn could_trail(line: &str) -> bool {
    line.chars().any(folds_to_ascii) || Said::new(line).trails()
}

/// Whether this line, if it is a list item, could be named as an option (`choices.LETTERED`):
/// "A) ..", "(b) ..", "Option 2: ..", with or without emphasis. Read generously.
fn could_be_lettered(line: &str) -> bool {
    let rest = line.trim_start_matches(python::is_space);
    // Past the marker: a bullet, or a number and its point.
    let rest = match rest.chars().next() {
        Some('-' | '*' | '+') => &rest[1..],
        _ => rest
            .trim_start_matches(char::is_numeric)
            .trim_start_matches(['.', ')']),
    };
    let mut rest = rest.trim_start_matches(python::is_space);
    // Past a tick box.
    if rest.starts_with('[')
        && let Some(close) = rest.find(']')
    {
        rest = rest[close + 1..].trim_start_matches(python::is_space);
    }
    let rest = rest
        .strip_prefix("**")
        .or_else(|| rest.strip_prefix("__"))
        .unwrap_or(rest);
    let head: String = rest.chars().take(8).collect();
    if head.chars().any(folds_to_ascii) || head.to_lowercase().starts_with("option") {
        return true;
    }
    let rest = rest.strip_prefix('(').unwrap_or(rest);
    let mut chars = rest.chars();
    matches!(chars.next(), Some('a'..='h' | 'A'..='H')) && matches!(chars.next(), Some('.' | ')' | ':'))
}

/// Whether `choices.find` could find anything in this text. NEVER FALSE FOR A TEXT IT FINDS A
/// CHOICE IN (the oracle test compares the two); true for more, and what is true is read by
/// Python. Both of its readings take two items. Beyond that a list is a choice only where its
/// lead-in asks for one (the nearest line of prose above it, at most two lines up), where the
/// line of prose after it asks which (at most one blank line between), or where two of its
/// items are named as options; and a `checklist` block is read by its title too, so any text
/// naming one is Python's. Code fences are not read here: what is inside one counts as written.
pub fn could_hold_a_choice(text: &str) -> bool {
    let lines: Vec<&str> = text.split('\n').collect();
    let items: Vec<bool> = lines.iter().map(|line| could_be_an_item(line)).collect();
    if items.iter().filter(|item| **item).count() < 2 {
        return false;
    }
    if text.contains("checklist") {
        return true;
    }
    let lettered = lines
        .iter()
        .zip(&items)
        .filter(|(line, item)| **item && could_be_lettered(line))
        .count();
    if lettered >= 2 {
        return true;
    }
    let item = |k: usize| items.get(k).copied().unwrap_or(false);
    for at in (0..lines.len()).filter(|at| item(*at)) {
        // A list that could start here, and its lead-in: `_lead_in`.
        if item(at + 1) {
            for k in [at.checked_sub(1), at.checked_sub(2)].into_iter().flatten() {
                if blank(lines[k]) {
                    continue;
                }
                if !surely_an_item(lines[k]) && could_ask(lines[k]) {
                    return true;
                }
                break;
            }
        }
        // A list that could end here, and the question after it: `_trail`.
        if at >= 1 && item(at - 1) {
            for k in [at + 1, at + 2] {
                let Some(line) = lines.get(k) else {
                    break;
                };
                if blank(line) {
                    continue;
                }
                if !surely_an_item(line) && could_trail(line) {
                    return true;
                }
                break;
            }
        }
    }
    false
}

/// Whether `prose_decisions.leave_asked` could find the yes/no question a reply ENDS on
/// ("Should I merge it now?", "Want me to ..?", "OK to ..?"): Mentis raises that as a decision
/// form for the owner, which is Python's to do. NEVER FALSE FOR A TEXT IT FINDS ONE IN: such a
/// text ends, after whitespace, with a question mark, and names one of the words its readings
/// start with.
pub fn could_end_asking_leave(text: &str) -> bool {
    if !text.trim_end_matches(python::is_space).ends_with('?') {
        return false;
    }
    if text.chars().any(folds_to_ascii) {
        return true;
    }
    let said = text.to_lowercase();
    ["should", "shall", "want", "would", "ok"]
        .iter()
        .any(|word| said.contains(word))
}

fn is_int(value: Option<&Py>) -> bool {
    matches!(value, Some(Py::Int(_)))
}

/// `malformed(report) is None`: what everything downstream reads a report as.
fn well_formed(report: &Py) -> bool {
    if !report.is_dict() {
        return false;
    }
    if !["blocks", "errors", "warnings"]
        .iter()
        .all(|name| is_int(report.get(name)))
    {
        return false;
    }
    let Some(problems) = report.get("problems").and_then(Py::as_list) else {
        return false;
    };
    problems.iter().all(|problem| {
        let words = |name: &str| matches!(problem.get(name), Some(Py::Str(_)));
        let words_or_none =
            |name: &str| matches!(problem.get(name), None | Some(Py::None | Py::Str(_)));
        problem.is_dict()
            && words("block")
            && is_int(problem.get("line"))
            && words("severity")
            && words("where")
            && words("message")
            && words_or_none("type")
            && words_or_none("fix")
            && (problem.get("part").is_none() || is_int(problem.get("part")))
    })
}

/// `str(value)` of an int this report was checked to hold.
fn digits(value: Option<&Py>) -> &str {
    match value {
        Some(Py::Int(digits)) => digits,
        _ => "",
    }
}

fn said_of(value: Option<&Py>) -> &str {
    value.and_then(Py::as_str).unwrap_or("")
}

/// `said(report, posted=False)` of a well-formed checked report.
fn said(report: &Py) -> Option<String> {
    said_as(report, false)
}

/// `said(report, posted=...)` of a well-formed checked report.
fn said_as(report: &Py, posted: bool) -> Option<String> {
    let problems = report.get("problems").and_then(Py::as_list)?;
    if problems.is_empty() {
        return None;
    }
    let mut lines = vec![format!(
        "{}{} error(s) and {} warning(s) in its Markdown blocks: a block with an error is shown as \
         readable source instead of being drawn. {}",
        if posted { "Posted as written. " } else { "" },
        digits(report.get("errors")),
        digits(report.get("warnings")),
        if posted {
            "Fix them in your next post, or check a draft first with check_rendering."
        } else {
            "Fix them before posting."
        }
    )];
    for problem in problems {
        let place = match problem.get("part") {
            Some(part) => format!("part {}, ", digits(Some(part))),
            None => String::new(),
        };
        let kind = problem
            .get("type")
            .and_then(Py::as_str)
            .filter(|kind| !kind.is_empty())
            .unwrap_or("bare fence");
        let mut line = format!(
            "- block {} ({kind}), {place}line {}, {} ({}): {}",
            said_of(problem.get("block")),
            digits(problem.get("line")),
            said_of(problem.get("severity")),
            said_of(problem.get("where")),
            said_of(problem.get("message")),
        );
        if let Some(fix) = problem
            .get("fix")
            .and_then(Py::as_str)
            .filter(|fix| !fix.is_empty())
        {
            line.push_str(" Fix: ");
            line.push_str(fix);
        }
        lines.push(line);
    }
    Some(lines.join("\n"))
}

/// `about=` ids a report names: what `about_unresolved` asks the record, in its order.
fn about_ids(report: &Py) -> Result<Vec<&str>, OpError> {
    let about = match report.get("about") {
        None => return Ok(Vec::new()),
        Some(about) if !about.truthy() => return Ok(Vec::new()),
        Some(Py::List(about)) => about,
        Some(_) => return Err(python_says("an about that isn't a list")),
    };
    let mut out = Vec::new();
    for row in about {
        if !row.is_dict() {
            return Err(python_says("an about row that isn't an object"));
        }
        let ids = match row.get("ids") {
            None => continue,
            Some(ids) if !ids.truthy() => continue,
            Some(Py::List(ids)) => ids,
            Some(_) => return Err(python_says("about ids that aren't a list")),
        };
        for id in ids {
            let id = id
                .as_str()
                .ok_or_else(|| python_says("an about id that isn't text"))?;
            out.push(id);
        }
    }
    Ok(out)
}

struct KindsOf;

impl ReadOp for KindsOf {
    type Args = Vec<String>;
    type Row = Prepared<HashMap<String, Option<String>>>;

    const NAME: &'static str = "about-kinds";
    /// `corpus.heads`.
    const BUDGET: Budget = Budget { statements: 1 };

    fn read(
        &self,
        scope: &mut dyn ReadScope,
        request: &ReadRequest<Vec<String>>,
    ) -> Result<ReadAnswer<Self::Row>, OpError> {
        let ids: Vec<&str> = request.args.iter().map(String::as_str).collect();
        let kinds = heads(scope, &ids)?
            .into_iter()
            .map(|(id, head)| (id, head.kind))
            .collect();
        Ok(ReadAnswer {
            rows: vec![Prepared(kinds)],
            as_of: scope.position(),
            more: None,
            not_searched: Vec::new(),
        })
    }
}

/// `about_unresolved`: the report, with a warning for each `about=` id the record doesn't hold as a Topic,
/// Conversation or post. Its problems and warnings stay where they were.
fn with_about(report: Py, record: &dyn RecordReader, class: ReadClass) -> Result<Py, OpError> {
    let ids: Vec<String> = about_ids(&report)?.into_iter().map(str::to_owned).collect();
    if ids.is_empty() {
        return Ok(report);
    }
    let request = ReadRequest {
        args: ids,
        cursor: None,
        limit: None,
        deadline: std::time::Instant::now() + READ_SCOPE_LIMIT,
    };
    let mut read = crate::run(&KindsOf, record, class, &request)?;
    let Prepared(kinds) = read.rows.pop().ok_or_else(|| python_says("no kinds"))?;
    about_warned(report, &kinds)
}

/// `about_unresolved` over a scope the caller holds: a writer's own transaction, which sees what it
/// has written (the posted Turn included), as Python's keyed transaction does.
fn with_about_in(report: Py, scope: &mut dyn ReadScope) -> Result<Py, OpError> {
    let ids: Vec<&str> = about_ids(&report)?;
    if ids.is_empty() {
        return Ok(report);
    }
    let kinds: HashMap<String, Option<String>> = heads(scope, &ids)
        .map_err(|e| python_says(&format!("the about reads: {e}")))?
        .into_iter()
        .map(|(id, head)| (id, head.kind))
        .collect();
    about_warned(report, &kinds)
}

/// The warnings `about_unresolved` adds, for what the record holds of each `about=` id.
fn about_warned(mut report: Py, kinds: &HashMap<String, Option<String>>) -> Result<Py, OpError> {
    let mut extra: Vec<Py> = Vec::new();
    let empty: Vec<Py> = Vec::new();
    let rows = report.get("about").and_then(Py::as_list).unwrap_or(&empty);
    for row in rows {
        let ids = row.get("ids").and_then(Py::as_list).unwrap_or(&[]);
        for id in ids {
            let id = id.as_str().unwrap_or("");
            let why = match kinds.get(id) {
                None => "Mentis holds no entry with that id".to_owned(),
                Some(Some(kind))
                    if kind == "topic" || kind == CONVERSATION || kind == CONTRIBUTION =>
                {
                    continue;
                }
                Some(kind) => format!(
                    "it is a {}, not a Topic, Conversation or post",
                    kind.as_deref().unwrap_or("None")
                ),
            };
            let of_row = |name: &str| {
                row.get(name)
                    .cloned()
                    .ok_or_else(|| python_says("an about row short of a field"))
            };
            let mut warning = dict([
                ("block", of_row("block")?),
                ("type", Py::str("timer")),
                ("line", of_row("line")?),
                ("where", Py::str("about")),
                ("severity", Py::str("warning")),
                (
                    "message",
                    Py::Str(format!(
                        "about= names {id}, but {why}: it is shown as unresolved, and no time \
                         spent is added up for it."
                    )),
                ),
                (
                    "fix",
                    Py::Str(format!(
                        "Replace {id} with the id of an existing Topic, Conversation or post, \
                         found with the tools."
                    )),
                ),
                ("from", Py::str("check")),
            ]);
            if let Some(part) = row.get("part") {
                warning.set("part", part.clone());
            }
            extra.push(warning);
        }
    }
    if extra.is_empty() {
        return Ok(report);
    }
    let warnings: i128 = digits(report.get("warnings"))
        .parse()
        .map_err(|_| python_says("warnings past what this holds"))?;
    let added = i128::try_from(extra.len()).map_err(|_| python_says("too many warnings"))?;
    report.set("warnings", Py::int(warnings + added));
    let mut problems = report
        .get("problems")
        .and_then(Py::as_list)
        .unwrap_or(&[])
        .to_vec();
    problems.extend(extra);
    report.set("problems", Py::List(problems));
    Ok(report)
}

/// `_engine`'s `renderer`. A build identity that isn't there is none, as Python's `except` has it; one
/// that's there and this can't read is Python's to say.
fn renderer(window: &Window, bundle: &mentis_extract::Bundle) -> Result<Py, OpError> {
    let built = window
        .beside_bundle(BUILD_FILE)
        .and_then(|path| std::fs::read(path).ok())
        .and_then(|bytes| String::from_utf8(bytes).ok());
    let built = match built {
        None => Py::None,
        Some(text) => pyjson::loads(&text).ok_or_else(|| python_says("a build identity"))?,
    };
    if built.truthy() && !built.is_dict() {
        return Err(python_says("a build identity that isn't an object"));
    }
    let of_built = |name: &str| built.get(name).cloned().unwrap_or(Py::None);
    Ok(dict([
        ("bundle", Py::Str(window.bundle_text())),
        ("sha256", Py::str(&bundle.digest[..16])),
        ("built_from", of_built("commit")),
        ("built_dirty", of_built("dirty")),
    ]))
}

/// `{"ok": True, **got, "note": ...}`.
fn dry_run(got: Py, words: &str) -> Py {
    let mut out = dict([("ok", Py::Bool(true))]);
    if let Py::Dict(fields) = got {
        for (name, value) in fields {
            out.set(&name, value);
        }
    }
    out.set("note", Py::Str(format!("{DRY_RUN}{words}")));
    out
}

fn check_text(
    text: &str,
    window: &Window,
    record: &dyn RecordReader,
    class: ReadClass,
) -> Result<Py, OpError> {
    let length = text.chars().count();
    if length > MAX_CHARS {
        let why = format!("the text is {length} characters; the check reads at most {MAX_CHARS}");
        let words = format!("Its Markdown was NOT checked for rendering: {why}");
        let got = dict([("checked", Py::Bool(false)), ("why_not", Py::Str(why))]);
        return Ok(dry_run(got, &words));
    }
    let bundle = window.bundle()?;
    let answer = window
        .engines
        .check(&bundle, text)
        .map_err(|why| python_says(&why.to_string()))?;
    let report = pyjson::loads(&answer)
        .filter(well_formed)
        .ok_or_else(|| python_says("a report this can't read"))?;
    let mut got = dict([("checked", Py::Bool(true))]);
    if let Py::Dict(fields) = report {
        for (name, value) in fields {
            if name != "types" {
                got.set(&name, value);
            }
        }
    }
    got.set("renderer", renderer(window, &bundle)?);
    let got = with_about(got, record, class)?;
    let words = said(&got).unwrap_or_else(|| CLEAN.to_owned());
    Ok(dry_run(got, &words))
}

/// `render_check.of_turn` of a written Turn whose one text part is `text`: `check`, then
/// `about_unresolved` read through `scope` (the writer's own transaction, which holds the Turn),
/// and `said(posted=True)` as its `note`. `bundle` is read by the caller before the job starts.
/// What only Python's engine can word (an engine failure, a malformed report, a NUL) is an
/// `OpError`, and the caller forwards with nothing written.
pub fn of_posted_text(
    text: &str,
    window: &Window,
    bundle: &mentis_extract::Bundle,
    scope: &mut dyn ReadScope,
) -> Result<Py, OpError> {
    let got = match posted_check(text, window, bundle)? {
        Ok(got) => got,
        Err(unchecked) => return Ok(unchecked),
    };
    noted(with_about_in(got, scope)?)
}

/// `check(text)` of one posted text, before `about_unresolved`: `Ok` the checked report (the
/// engine's fields less `types`, then `renderer`), `Err` the unchecked one with its posted `note`
/// (what `of_turn` answers for it, `about_unresolved` leaving it as it is).
fn posted_check(
    text: &str,
    window: &Window,
    bundle: &mentis_extract::Bundle,
) -> Result<Result<Py, Py>, OpError> {
    if text.contains('\0') {
        return Err(python_says(
            "a NUL, which only Python's engine can say what it does with",
        ));
    }
    let length = text.chars().count();
    if length > MAX_CHARS {
        let why = format!("the text is {length} characters; the check reads at most {MAX_CHARS}");
        let words = format!("Posted as written. Its Markdown was NOT checked for rendering: {why}");
        return Ok(Err(dict([
            ("checked", Py::Bool(false)),
            ("why_not", Py::Str(why)),
            ("note", Py::Str(words)),
        ])));
    }
    let answer = window
        .engines
        .check(bundle, text)
        .map_err(|why| python_says(&why.to_string()))?;
    let report = pyjson::loads(&answer)
        .filter(well_formed)
        .ok_or_else(|| python_says("a report this can't read"))?;
    let mut got = dict([("checked", Py::Bool(true))]);
    if let Py::Dict(fields) = report {
        for (name, value) in fields {
            if name != "types" {
                got.set(&name, value);
            }
        }
    }
    got.set("renderer", renderer(window, bundle)?);
    Ok(Ok(got))
}

/// `said(report)` as the posted Turn's `note`, where there is anything to say.
fn noted(mut got: Py) -> Result<Py, OpError> {
    if let Some(words) = said_as(&got, true) {
        got.set("note", Py::Str(words));
    }
    Ok(got)
}

/// `render_check.of_turn` of a written Turn whose text parts are `texts`, each `(its index among
/// the Turn's parts, its text)` in order (`check_parts`). One text is [`of_posted_text`]. Several
/// are each checked on their own, and their counts summed; each problem and `about` row says its
/// part, first; the first text not checked is the answer, as it is. Then `about_unresolved` read
/// through `scope`, and the posted `note`. A Turn with no text is checked, and nothing is found.
pub fn of_posted_texts(
    texts: &[(usize, &str)],
    window: &Window,
    bundle: &mentis_extract::Bundle,
    scope: &mut dyn ReadScope,
) -> Result<Py, OpError> {
    match texts {
        // `check_parts` is None, and `of_turn` says it was checked and found nothing.
        [] => {
            return Ok(dict([
                ("checked", Py::Bool(true)),
                ("blocks", Py::int(0)),
                ("errors", Py::int(0)),
                ("warnings", Py::int(0)),
                ("problems", Py::List(Vec::new())),
            ]));
        }
        [(_, text)] => return of_posted_text(text, window, bundle, scope),
        _ => {}
    }
    let count = |report: &Py, name: &str| -> Result<i128, OpError> {
        digits(report.get(name))
            .parse::<i128>()
            .map_err(|_| python_says("a count past what this holds"))
    };
    let mut out = dict([
        ("checked", Py::Bool(true)),
        ("blocks", Py::int(0)),
        ("errors", Py::int(0)),
        ("warnings", Py::int(0)),
        ("problems", Py::List(Vec::new())),
    ]);
    let mut problems: Vec<Py> = Vec::new();
    let mut about: Option<Vec<Py>> = None;
    for (i, text) in texts {
        let got = match posted_check(text, window, bundle)? {
            Ok(got) => got,
            Err(unchecked) => return Ok(unchecked),
        };
        out.set(
            "renderer",
            got.get("renderer").cloned().unwrap_or(Py::None),
        );
        for name in ["blocks", "errors", "warnings"] {
            let sum = count(&out, name)? + count(&got, name)?;
            out.set(name, Py::int(sum));
        }
        let of_part = |row: &Py| -> Py {
            let mut with = dict([("part", Py::int(*i))]);
            if let Py::Dict(fields) = row {
                for (name, value) in fields {
                    with.set(name, value.clone());
                }
            }
            with
        };
        problems.extend(got.get("problems").and_then(Py::as_list).unwrap_or(&[]).iter().map(of_part));
        out.set("problems", Py::List(problems.clone()));
        let rows = about.get_or_insert_with(Vec::new);
        rows.extend(got.get("about").and_then(Py::as_list).unwrap_or(&[]).iter().map(of_part));
        out.set("about", Py::List(rows.clone()));
    }
    noted(with_about_in(out, scope)?)
}

// -- the reply a run's end writes -------------------------------------------------------------
//
// `dispatch`'s completion path: `render_check.of_turn` of the reply it wrote, then
// `with_choices`. Never fails: what could not be checked is said as not checked, as Python's
// `check` does. In three steps so that the engine runs before a writer's transaction is taken.

/// `render_check.check(text)`: the report on one text, or why there is none.
pub fn check_of_text(text: &str, window: &Window) -> Py {
    let not_checked = |why: String| {
        dict([
            ("checked", Py::Bool(false)),
            ("why_not", Py::Str(why.chars().take(600).collect())),
        ])
    };
    let length = text.chars().count();
    if length > MAX_CHARS {
        return not_checked(format!(
            "the text is {length} characters; the check reads at most {MAX_CHARS}"
        ));
    }
    let bundle = match mentis_extract::Bundle::read(window.bundle_path()) {
        Ok(bundle) => bundle,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return not_checked(format!(
                "the render check is not built: {} is missing (it is written by the UI build)",
                window.bundle_text()
            ));
        }
        Err(error) => return not_checked(format!("the render check failed: {error}")),
    };
    let answer = match window.engines.check(&bundle, text) {
        Ok(answer) => answer,
        Err(error) => return not_checked(format!("the render check failed: {error}")),
    };
    let Some(report) = pyjson::loads(&answer).filter(well_formed) else {
        return not_checked("the render check returned a malformed report".into());
    };
    let mut got = dict([("checked", Py::Bool(true))]);
    if let Py::Dict(fields) = report {
        for (name, value) in fields {
            if name != "types" {
                got.set(&name, value);
            }
        }
    }
    match renderer(window, &bundle) {
        Ok(renderer) => got.set("renderer", renderer),
        Err(error) => return not_checked(format!("the render check failed: {error}")),
    }
    got
}

/// `about_unresolved(report, corpus)`: the report as it stands where the record cannot be read.
pub fn about_of_written(report: Py, scope: &mut dyn ReadScope) -> Py {
    if report.get("checked") != Some(&Py::Bool(true)) {
        return report;
    }
    with_about_in(report.clone(), scope).unwrap_or(report)
}

/// `render_check.said(report)` of a posted Turn.
pub fn said_of_posted(report: &Py) -> Option<String> {
    if report.get("checked") != Some(&Py::Bool(true)) {
        let why = report
            .get("why_not")
            .and_then(Py::as_str)
            .filter(|why| !why.is_empty())
            .unwrap_or("no reason was given");
        return Some(format!(
            "Posted as written. Its Markdown was NOT checked for rendering: {why}"
        ));
    }
    said_as(report, true)
}

/// `render_check.CHOICE_SAYS` / `CHOICE_ASKED` and their fixes.
fn choice_message(kind: &str, options: usize, asked: Option<&str>) -> (String, &'static str) {
    match asked {
        Some(form) => (
            format!(
                "a choice for the owner is written here as a {kind} of {options} options; this \
                 run raised no decision, so Mentis asked it as decision form {form}, owed by the \
                 owner, on this post"
            ),
            "Next time ask it with request_decision and leave the options out of the reply.",
        ),
        None => (
            format!(
                "a choice for the owner is written here as a {kind} of {options} options, and \
                 this run has raised no decision: nothing waits for the answer and the owner \
                 cannot answer it where it is asked"
            ),
            "Ask it with request_decision (one question, or several at once in `questions`, each \
             with its options) and leave the options out of the reply.",
        ),
    }
}

/// `render_check.with_choices` of a posted Turn of one text part: a warning for each choice
/// written into it, when the run raised no decision (`raised`) or Mentis asked it (`asked`).
pub fn with_choices(report: Py, text: &str, raised: bool, asked: Option<&str>) -> Py {
    choices_said(report, &[(None, text)], raised, asked, true)
}

/// [`with_choices`] of a written Turn's text parts as `texts_of_turn` gives them: `(its index
/// among the Turn's parts, its text)`; the index is said, first, on each problem only where the
/// Turn has several texts.
pub fn with_choices_of_parts(
    report: Py,
    texts: &[(usize, &str)],
    raised: bool,
    asked: Option<&str>,
) -> Py {
    let several = texts.len() > 1;
    let texts: Vec<(Option<usize>, &str)> = texts
        .iter()
        .map(|(i, text)| (several.then_some(*i), *text))
        .collect();
    choices_said(report, &texts, raised, asked, true)
}

/// `with_choices(..., posted=)`: `posted` false is a dry run, where nothing was delivered.
fn choices_said(
    mut report: Py,
    texts: &[(Option<usize>, &str)],
    raised: bool,
    asked: Option<&str>,
    posted: bool,
) -> Py {
    let mut found = Vec::new();
    for (i, text) in texts {
        let Ok(choices) = crate::choices::find(text) else {
            return report;
        };
        found.extend(choices.into_iter().map(|choice| (*i, choice)));
    }
    if found.is_empty() || (asked.is_none() && raised) {
        return report;
    }
    let problems: Vec<Py> = found
        .iter()
        .map(|(i, choice)| {
            let (message, fix) = choice_message(choice.kind, choice.items.len(), asked);
            let mut problem = match i {
                Some(i) => dict([("part", Py::int(*i))]),
                None => dict([]),
            };
            for (name, value) in [
                ("block", Py::str("prose")),
                ("type", Py::str("choice")),
                ("line", Py::int(choice.line)),
                ("where", Py::str("choice")),
                ("severity", Py::str("warning")),
                ("message", Py::Str(message)),
                ("fix", Py::str(fix)),
                ("from", Py::str("decision-check")),
            ] {
                problem.set(name, value);
            }
            if let Some(form) = asked {
                problem.set("asked_as", Py::str(form));
            }
            problem
        })
        .collect();
    if report.get("checked") == Some(&Py::Bool(true)) && well_formed(&report) {
        let mut all = report
            .get("problems")
            .and_then(Py::as_list)
            .unwrap_or(&[])
            .to_vec();
        let warnings = match report.get("warnings") {
            Some(Py::Int(held)) => held.parse::<usize>().unwrap_or(0),
            _ => 0,
        } + problems.len();
        all.extend(problems);
        report.set("problems", Py::List(all));
        report.set("warnings", Py::int(warnings));
        if let Some(words) = said_as(&report, posted) {
            report.set("note", Py::Str(words));
        }
        return report;
    }
    let mut lines: Vec<String> = report
        .get("note")
        .and_then(Py::as_str)
        .filter(|note| !note.is_empty())
        .map(str::to_owned)
        .into_iter()
        .collect();
    lines.push("A choice written instead of asked:".into());
    for problem in &problems {
        lines.push(format!(
            "- line {}: {}. Fix: {}",
            digits(problem.get("line")),
            said_of(problem.get("message")),
            said_of(problem.get("fix")),
        ));
    }
    report.set("choices", Py::List(problems));
    report.set("note", Py::Str(lines.join("\n")));
    report
}

/// `render_check.raised_decision`: whether the run has asked the owner for a decision.
const RAISED_DECISION: &str = "SELECT 1 FROM operational WHERE execution = ?1 \
     AND +act = 'decision-requested' LIMIT 1";

/// This module's own reads of the record, for the plan guard.
pub const STATEMENTS: [&str; 1] = [RAISED_DECISION];

/// `{"ok": True, "syntax": renderers.syntax(block)}`: the rules and example of one block, or of
/// every block for "all" or blank, and Python's refusal of a name that is no block.
fn block_syntax(block: &str) -> Result<Py, OpError> {
    let asked = crate::python::strip(block).to_lowercase();
    let all = asked.is_empty() || asked == "all";
    let wanted: Vec<(String, Py)> = BLOCKS
        .iter()
        .filter(|(name, _, _)| all || *name == asked)
        .map(|(name, rules, example)| ((*name).to_owned(), Py::str(format!("{rules}\n{example}"))))
        .collect();
    if wanted.is_empty() {
        let shown = crate::python::repr(block)
            .ok_or_else(|| python_says("a block name Python would spell differently"))?;
        let there: Vec<&str> = BLOCKS.iter().map(|(name, _, _)| *name).collect();
        return Ok(dict([
            ("ok", Py::Bool(false)),
            (
                "error",
                Py::str(format!("{shown} is not a block; there are: {}", there.join(", "))),
            ),
        ]));
    }
    Ok(dict([("ok", Py::Bool(true)), ("syntax", Py::Dict(wanted))]))
}

/// `_result`'s `check_rendering` branch, and the door's `with_choices` of it, where neither can say
/// anything here that this doesn't. `args` is `payload["args"]`; `execution` is the asking grant's,
/// whose run is warned of a choice written and not asked.
pub fn check_rendering(
    args: &Map<String, Value>,
    window: &Window,
    record: &dyn RecordReader,
    class: ReadClass,
    execution: Option<&str>,
) -> Result<Py, OpError> {
    let given = |name: &str| match args.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(words)) => Ok(Some(words.as_str())),
        Some(_) => Err(python_says("a value this door doesn't coerce")),
    };
    let text = given("text")?.filter(|text| !text.is_empty());
    let syntax = given("syntax")?.filter(|syntax| !syntax.is_empty());
    let Some(text) = text else {
        if let Some(block) = syntax {
            return block_syntax(block);
        }
        return Ok(dict([
            ("ok", Py::Bool(false)),
            (
                "error",
                Py::str("give `text` to check, or `syntax` (a block name, or all)"),
            ),
        ]));
    };
    if text.contains('\0') {
        return Err(python_says(
            "a NUL, which only Python's engine can say what it does with",
        ));
    }
    let report = check_text(text, window, record, class)?;
    let Some(execution) = execution.filter(|execution| !execution.is_empty()) else {
        return Ok(report);
    };
    // `could_hold_a_choice` is never false where `choices::find` finds one.
    if !could_hold_a_choice(text) {
        return Ok(report);
    }
    let found = crate::choices::find(text)
        .map_err(|_| python_says("a draft whose written choices only Python reads"))?;
    if found.is_empty() {
        return Ok(report);
    }
    let mut raised = false;
    record
        .read_scope(class)?
        .query(RAISED_DECISION, &[Param::Text(execution)], &mut |_| {
            raised = true;
            Ok(Flow::Stop)
        })?;
    Ok(choices_said(report, &[(None, text)], raised, None, false))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Was `a_choice_takes_two_lines_that_could_start_items`: two lines that could start items
    /// are still needed, in every script and spacing Python reads; they are a choice only
    /// where something asks for one, names them as options, or a checklist block is there.
    /// (`tests/choices_superset.rs` compares this with `choices.find` itself.)
    #[test]
    fn a_choice_takes_two_lines_that_could_start_items_and_something_that_asks() {
        assert!(!could_hold_a_choice("plain\ntext"));
        assert!(!could_hold_a_choice("- one item only\nand words"));
        assert!(!could_hold_a_choice("Which one?\n- one item only\nand words"));
        // Two items, asked for: by a lead-in, by a question after them, by their lettering.
        assert!(could_hold_a_choice("Pick one:\n- a\n- b"));
        assert!(could_hold_a_choice("Which do you prefer?\n\n  1. a\n\u{a0}* b"));
        assert!(could_hold_a_choice("\u{663}) a\n+ b\n\nWhich should I do?"));
        assert!(could_hold_a_choice("- A) a\n- B) b"));
        assert!(could_hold_a_choice("1. **Option 1**: a\n2. **Option 2**: b"));
        assert!(could_hold_a_choice("```checklist\n- [ ] a\n- [ ] b\n```"));
        // A letter Python's IGNORECASE reads as ASCII is Python's to read.
        assert!(could_hold_a_choice("wh\u{131}ch?\n- a\n- b"));
        // A list of things done says none of these.
        assert!(!could_hold_a_choice("- a\n- b"));
        assert!(!could_hold_a_choice("Done:\n\n- built the cache\n- ran the tests\n\nAll green."));
        assert!(!could_hold_a_choice("Which one?\n\n\n\n- a\n- b"));
        // What asks is the list's own lead-in or the question right after it, in whole words.
        assert!(!could_hold_a_choice("Which one?\nIt was this:\n- a\n- b"));
        assert!(!could_hold_a_choice("I picked these and decided:\n- a\n- b"));
        assert!(!could_hold_a_choice("The selected options were:\n- a\n- b\n\nShould be fine."));
        assert!(!could_hold_a_choice("- a\n- should I do b?\n- c"));
        assert!(could_hold_a_choice("Either the first or the second\n- a\n- b"));
        assert!(!could_hold_a_choice("Either way. It works or not\n- a\n- b"));
        assert!(could_hold_a_choice("Options :\n\n- a\n- b"));
        assert!(could_hold_a_choice("\u{e9}pick one\n- a\n- b"));
    }

    fn report(text: &str) -> Py {
        pyjson::loads(text).unwrap()
    }

    #[test]
    fn a_report_is_held_to_what_malformed_holds_it_to() {
        let good = r#"{"blocks": 1, "errors": 0, "warnings": 0, "problems": []}"#;
        assert!(well_formed(&report(good)));
        for bad in [
            r#"[]"#,
            r#"{"blocks": 1, "errors": 0, "warnings": 0}"#,
            r#"{"blocks": true, "errors": 0, "warnings": 0, "problems": []}"#,
            r#"{"blocks": 1, "errors": 0, "warnings": 0, "problems": [1]}"#,
            r#"{"blocks": 1, "errors": 0, "warnings": 0, "problems": [{"block": "b"}]}"#,
        ] {
            assert!(!well_formed(&report(bad)), "{bad}");
        }
    }

    #[test]
    fn what_a_dry_run_says_of_a_problem() {
        let got = report(
            r#"{"errors": 1, "warnings": 0, "problems": [
                {"block": "b1", "type": "chart", "line": 3, "severity": "error",
                 "where": "body", "message": "bad", "fix": "Do this."},
                {"block": "b2", "type": null, "line": 9, "part": 2, "severity": "warning",
                 "where": "info", "message": "odd", "fix": ""}]}"#,
        );
        assert_eq!(
            said(&got).unwrap(),
            "1 error(s) and 0 warning(s) in its Markdown blocks: a block with an error is shown \
             as readable source instead of being drawn. Fix them before posting.\n\
             - block b1 (chart), line 3, error (body): bad Fix: Do this.\n\
             - block b2 (bare fence), part 2, line 9, warning (info): odd"
        );
        assert_eq!(said(&report(r#"{"problems": []}"#)), None);
    }
}
