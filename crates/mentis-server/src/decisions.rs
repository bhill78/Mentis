//! `request_decision` on the Turn-writing core's job (M3): `decision_presentation.validate_batch`
//! and `worker._write_decision_form` for a form on no post yet, which writes no Turn. One
//! `decision-form` act caused by the carried request, one `kind="decision"` expectation of the
//! owner per question (naming the form, its index and its own words), and the
//! `decision-requested` act, then the answer `cv.decision_form(form)` draws of it.
//!
//! **The checks are Python's, word for word.** `validate_batch`'s problems are said as
//! `InvalidDecision` says them (`path: code (words)`), and the form's own refusals in
//! `_write_decision_form`'s words. Python's regular expressions (`_POINTERS`, `_LOCAL`) are matched
//! by hand here, with `re`'s leftmost-first, greedy-with-backtracking semantics worked out for each
//! alternative, and its Unicode reading of a `str`: `\w`, `\d` and `\s` by the oracle's character
//! tables, and `re.I`'s folding of the pattern's ASCII letters (`mentis_record::pyunicode`);
//! `casefold` by the oracle's table. URLs are read by `urlsplit` itself (`crate::pyurl`), and
//! `questions` or `options` sent as JSON text by `json.loads` (`pyjson::loads`, where Python could
//! not hold it otherwise). Unknown keys are listed sorted, as Python now lists them.
//!
//! **One form per run**: a later call of a run whose form still waits for its answer post adds
//! its questions to that form (`_pending_form_of_run`).
//!
//! **Forwarded, decided before anything is written** (the job rolls back regardless): an `on`
//! post that was deleted (`inert_refusal`'s words), a waiting form a question of which has a
//! later word (or an approval form), JSON text `json.loads` would read but this can't hold (a
//! lone surrogate, nesting past `pyjson`'s depth), a request that isn't an expectation, and a
//! `because` that isn't text.

use mentis_record::pyjson::{self, Py};
use mentis_record::pyunicode;
use sha2::{Digest, Sha256};

use crate::artifacts::{Act, Grant, R, Rec, fwd, repr, under_refused};
use crate::leases::{Answer, is_py_space, plain_refusal};
use crate::turns::{CONTRIBUTION, EXPECTATION, World, act, act_at, owner, who};

const DECISION_FORM: &str = "decision-form";
const DECISION_REQUESTED: &str = "decision-requested";
const DECISION_FORM_ATTACHED: &str = "decision-form-attached";
/// `DECISION_QUESTIONS_MAX`.
const QUESTIONS_MAX: usize = 20;

const TYPES: [&str; 4] = [
    "artifact_approval",
    "action_approval",
    "choice",
    "free_response",
];
const STAGES: [&str; 5] = [
    "design",
    "implementation",
    "integration",
    "deployment",
    "other",
];
const PRESENTATION_KEYS: [&str; 12] = [
    "version",
    "type",
    "scope",
    "stages",
    "primary",
    "primary_reason",
    "supporting",
    "applies_when",
    "steps",
    "summary",
    "group",
    "recommended",
];
/// `RECOMMENDED_KEYS`: `presentation.recommended`, the answer the asker recommends and why.
const RECOMMENDED_KEYS: [&str; 2] = ["answer", "because"];
const STEPS_MAX: usize = 20;
const STEP_MAX: usize = 600;
const UNHELD_MAX: usize = 12;

/// `SAYS`: a refusal code's words.
fn says(code: &str) -> Option<&'static str> {
    match code {
        "self_contained_question_required" => Some(
            "the question must be answerable from its own text: once ids, paths, URLs and hashes \
             are set aside it says almost nothing. Write in the question what is being decided \
             and the facts it rests on; put any steps, values or commands the owner needs in \
             presentation.steps. References only support it",
        ),
        "steps_array_1_to_20" => Some(
            "presentation.steps is a list of 1 to 20 steps, each a non-blank string of at most \
             600 characters, in the order the owner does them",
        ),
        "one_question_per_decision" => Some(
            "ask one question per decision: this text asks several. Put each independent \
             question in its own entry of `questions`, with its own options and recommendation, \
             and keep `because` an explanation",
        ),
        "options_belong_in_options" => Some(
            "the answers to choose from are written into the text as (a), (b), ...: give them \
             as `options` (each a label and its consequence) with presentation.type \"choice\", \
             so the owner can pick one",
        ),
        "recommended_not_an_option" => Some(
            "presentation.recommended.answer must be the label of one of the question's options",
        ),
        _ => None,
    }
}

/// `_POINTING`.
const POINTING: &[&str] = &[
    "see", "answer", "answered", "read", "check", "open", "review", "per", "as", "in", "on", "at",
    "the", "this", "that", "these", "those", "please", "file", "doc", "docs", "document",
    "decision", "question", "post", "above", "below", "link", "it", "its", "my", "your", "reply",
    "to", "and", "or", "of", "for", "is", "here", "there", "details", "detail", "attached",
    "report", "what", "about", "re", "respond", "decide", "approve",
];

#[derive(Clone, Debug)]
pub(crate) struct Problem {
    path: String,
    code: String,
}

/// `str(InvalidDecision(problems))`.
fn invalid_words(problems: &[Problem]) -> String {
    problems
        .iter()
        .map(|p| match says(&p.code) {
            Some(w) => format!("{}: {} ({w})", p.path, p.code),
            None => format!("{}: {}", p.path, p.code),
        })
        .collect::<Vec<_>>()
        .join("; ")
}

// -- `re`, by hand -----------------------------------------------------------------------------------

/// `\w` of a `str` pattern.
fn w(c: char) -> bool {
    pyunicode::is_word(c)
}

/// `[A-Za-z]` of a pattern compiled with `re.I`.
fn letter_i(c: char) -> bool {
    pyunicode::ignorecase_ascii_letter(c)
}

fn at(cs: &[char], i: usize) -> Option<char> {
    cs.get(i).copied()
}

fn before(cs: &[char], i: usize) -> Option<char> {
    i.checked_sub(1).and_then(|j| at(cs, j))
}

fn is_hex(c: char) -> bool {
    c.is_ascii_hexdigit()
}

fn slash(c: char) -> bool {
    c == '/' || c == '\\'
}

/// `[\w.-]`.
fn wdd(c: char) -> bool {
    w(c) || c == '.' || c == '-'
}

/// `[\w-]`.
fn wd(c: char) -> bool {
    w(c) || c == '-'
}

/// `\b` at `i`.
fn boundary(cs: &[char], i: usize) -> bool {
    before(cs, i).is_some_and(w) != at(cs, i).is_some_and(w)
}

/// The end of the run of `class` from `i`.
fn run(cs: &[char], i: usize, class: impl Fn(char) -> bool) -> usize {
    let mut j = i;
    while at(cs, j).is_some_and(&class) {
        j += 1;
    }
    j
}

/// The pattern's ASCII `text` at `i`, as `re.I` matches it.
fn ci(cs: &[char], i: usize, text: &str) -> bool {
    text.chars().enumerate().all(|(k, t)| {
        at(cs, i + k).is_some_and(|c| {
            if t.is_ascii_alphabetic() {
                pyunicode::ignorecase_is(c, t)
            } else {
                c == t
            }
        })
    })
}

/// `(?:ext|...)\b` after a `.` at `i`: the first alternative with a boundary after it.
fn extension(cs: &[char], i: usize, exts: &[&str]) -> Option<usize> {
    exts.iter().find_map(|e| {
        let end = i + e.chars().count();
        (ci(cs, i, e) && !at(cs, end).is_some_and(w)).then_some(end)
    })
}

const POINTER_EXTS: [&str; 21] = [
    "md", "txt", "json", "yaml", "yml", "toml", "ps1", "py", "sh", "csv", "log", "html", "htm",
    "pdf", "png", "jpeg", "jpg", "docx", "doc", "xlsx", "xls",
];
const LOCAL_EXTS: [&str; 18] = [
    "md", "txt", "json", "yaml", "yml", "toml", "ps1", "py", "sh", "csv", "log", "html", "htm",
    "pdf", "docx", "doc", "xlsx", "xls",
];

/// `(?:~|\.{1,2})?(?:[\w.-]*[\\/])+[\w.-]+` from `b` (after any `~`): the run of `[\w.-]` and
/// slashes, ending after the segment that follows the last slash with one.
fn path_body(cs: &[char], b: usize) -> Option<usize> {
    let end = run(cs, b, |c| wdd(c) || slash(c));
    let slashes: Vec<usize> = (b..end).filter(|&k| slash(cs[k])).collect();
    for &s in slashes.iter().rev() {
        let seg = run(cs, s + 1, wdd);
        if seg > s + 1 {
            return Some(seg);
        }
    }
    None
}

/// One `_POINTERS` alternative at `i`, in its order.
fn pointer_at(cs: &[char], i: usize) -> Option<usize> {
    // https?://\S+
    for (lead, n) in [("https://", 8), ("http://", 7)] {
        if ci(cs, i, lead) {
            let e = run(cs, i + n, |c| !is_py_space(c));
            if e > i + n {
                return Some(e);
            }
        }
    }
    // (?<![0-9A-Za-z_-])(?:ent|opr|adm|dlv)-[0-9a-fA-F]{4,}(?![0-9A-Za-z_-])
    let id_char = |c: char| c.is_ascii_digit() || letter_i(c) || c == '_' || c == '-';
    if !before(cs, i).is_some_and(id_char)
        && ["ent", "opr", "adm", "dlv"].iter().any(|p| ci(cs, i, p))
        && at(cs, i + 3) == Some('-')
    {
        let e = run(cs, i + 4, is_hex);
        if e >= i + 8 && !at(cs, e).is_some_and(id_char) {
            return Some(e);
        }
    }
    // [A-Za-z]:[\\/][^\s"'`<>|]*
    if at(cs, i).is_some_and(letter_i)
        && at(cs, i + 1) == Some(':')
        && at(cs, i + 2).is_some_and(slash)
    {
        return Some(run(cs, i + 3, |c| {
            !is_py_space(c) && !"\"'`<>|".contains(c)
        }));
    }
    // (?:~|\.{1,2})?(?:[\w.-]*[\\/])+[\w.-]+
    let b = if at(cs, i) == Some('~') { i + 1 } else { i };
    if let Some(e) = path_body(cs, b) {
        return Some(e);
    }
    // \b[\w-]+\.(?:md|...)\b
    if boundary(cs, i) {
        let e = run(cs, i, wd);
        if e > i
            && at(cs, e) == Some('.')
            && let Some(end) = extension(cs, e + 1, &POINTER_EXTS)
        {
            return Some(end);
        }
    }
    // \b(?=[0-9a-fA-F]*[0-9])[0-9a-fA-F]{7,64}\b
    if boundary(cs, i) && at(cs, i).is_some_and(is_hex) {
        let e = run(cs, i, is_hex);
        if (7..=64).contains(&(e - i))
            && cs[i..e].iter().any(char::is_ascii_digit)
            && !at(cs, e).is_some_and(w)
        {
            return Some(e);
        }
    }
    None
}

/// `(?:[class]+/)+` from `b`: where each group ends.
fn groups(cs: &[char], b: usize, class: impl Fn(char) -> bool + Copy) -> Vec<usize> {
    let mut out = Vec::new();
    let mut p = b;
    loop {
        let e = run(cs, p, class);
        if e > p && at(cs, e) == Some('/') {
            out.push(e + 1);
            p = e + 1;
        } else {
            return out;
        }
    }
}

/// One `_LOCAL` alternative at `i`, in its order.
fn local_at(cs: &[char], i: usize) -> Option<usize> {
    // [A-Za-z]:[\\/][^\s"'`<>|),;]*[^\s"'`<>|),;.]
    if at(cs, i).is_some_and(letter_i)
        && at(cs, i + 1) == Some(':')
        && at(cs, i + 2).is_some_and(slash)
    {
        let e = run(cs, i + 3, |c| !is_py_space(c) && !"\"'`<>|),;".contains(c));
        if let Some(last) = (i + 3..e).rev().find(|&k| cs[k] != '.') {
            return Some(last + 1);
        }
    }
    // (?<![\w:/.])/(?:[\w.-]+/)+[\w.-]*\w
    if at(cs, i) == Some('/') && !before(cs, i).is_some_and(|c| w(c) || ":/.".contains(c)) {
        let ends = groups(cs, i + 1, wdd);
        for &start in ends.iter().rev() {
            let e = run(cs, start, wdd);
            if let Some(last) = (start..e).rev().find(|&k| w(cs[k])) {
                return Some(last + 1);
            }
        }
    }
    // (?<![\w/\\.])(?:[\w-]+/)+[\w-]+\.\w{1,5}\b
    if !before(cs, i).is_some_and(|c| w(c) || "/\\.".contains(c))
        && let Some(&start) = groups(cs, i, wd).last()
    {
        let e = run(cs, start, wd);
        if e > start && at(cs, e) == Some('.') {
            let x = run(cs, e + 1, w);
            if (1..=5).contains(&(x - e - 1)) {
                return Some(x);
            }
        }
    }
    // (?<![\w/\\.-])[\w-]+\.(?:md|...)\b
    if !before(cs, i).is_some_and(|c| w(c) || "/\\.-".contains(c)) {
        let e = run(cs, i, wd);
        if e > i
            && at(cs, e) == Some('.')
            && let Some(end) = extension(cs, e + 1, &LOCAL_EXTS)
        {
            return Some(end);
        }
    }
    None
}

/// `pattern.finditer(text)`: each match's span.
fn find_all(cs: &[char], one: fn(&[char], usize) -> Option<usize>) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < cs.len() {
        match one(cs, i) {
            Some(e) if e > i => {
                out.push((i, e));
                i = e;
            }
            _ => i += 1,
        }
    }
    out
}

/// `self_contained(question)`.
fn self_contained(question: &str) -> bool {
    let cs: Vec<char> = question.chars().collect();
    let found = find_all(&cs, pointer_at);
    if found.is_empty() {
        return !question.trim_matches(is_py_space).is_empty();
    }
    let mut rest: Vec<char> = Vec::new();
    let mut pos = 0;
    for (a, b) in found {
        rest.extend_from_slice(&cs[pos..a]);
        rest.push(' ');
        pos = b;
    }
    rest.extend_from_slice(&cs[pos..]);
    // [^\W\d_]{2,}: runs of letters.
    let letter = |c: char| w(c) && c != '_' && !pyunicode::isdecimal(c);
    let mut k = 0;
    while k < rest.len() {
        let e = run(&rest, k, letter);
        if e - k >= 2 {
            let word = pyunicode::casefold(&rest[k..e].iter().collect::<String>());
            if !POINTING.contains(&word.as_str()) {
                return true;
            }
        }
        k = e.max(k + 1);
    }
    false
}

/// `several_questions(text)`: two or more `\?(?=\s|$)`, question marks that end a sentence.
fn several_questions(text: &str) -> bool {
    let cs: Vec<char> = text.chars().collect();
    let ends = (0..cs.len())
        .filter(|&i| cs[i] == '?' && cs.get(i + 1).is_none_or(|c| is_py_space(*c)))
        .count();
    ends >= 2
}

/// `lettered_answers(text)`: `(a)` and `(b)` both in it, either case (`re.I`).
fn lettered_answers(text: &str) -> bool {
    let lower: String = text
        .chars()
        .map(|c| match c {
            'A' => 'a',
            'B' => 'b',
            c => c,
        })
        .collect();
    lower.contains("(a)") && lower.contains("(b)")
}

/// `_LOCAL.finditer(text)`'s matches.
fn local_paths(text: &str) -> Vec<String> {
    let cs: Vec<char> = text.chars().collect();
    find_all(&cs, local_at)
        .into_iter()
        .map(|(a, b)| cs[a..b].iter().collect())
        .collect()
}

// -- validate_question ------------------------------------------------------------------------------

struct Check {
    problems: Vec<Problem>,
}

impl Check {
    fn bad(&mut self, path: &str, code: &str) {
        self.problems.push(Problem {
            path: path.to_owned(),
            code: code.to_owned(),
        });
    }

    /// `text(v, p, limit, required)`.
    fn text(&mut self, v: Option<&Py>, p: &str, limit: usize, required: bool) -> Option<String> {
        match v {
            Some(Py::Str(s)) if !s.trim_matches(is_py_space).is_empty() => {
                let t = s.trim_matches(is_py_space).to_owned();
                if t.chars().count() > limit {
                    self.bad(p, &format!("max_length_{limit}"));
                }
                Some(t)
            }
            _ => {
                let none = matches!(v, None | Some(Py::None));
                if required || !none {
                    self.bad(p, if none { "required" } else { "nonblank_string" });
                }
                None
            }
        }
    }

    /// `for k in sorted(v.keys() - keys, key=str): bad(...)`: by code point, as `str` sorts.
    fn unknown_keys(&mut self, v: &Py, keys: &[&str], p: &str) -> R<()> {
        let Py::Dict(items) = v else { return Ok(()) };
        let mut extra: Vec<&String> = items
            .iter()
            .map(|(k, _)| k)
            .filter(|k| !keys.contains(&k.as_str()))
            .collect();
        extra.sort();
        for k in extra {
            self.bad(&format!("{p}.{k}"), "unknown_key");
        }
        Ok(())
    }

    /// `reference(v, p)`.
    fn reference(&mut self, v: &Py, p: &str) -> R<()> {
        if !v.is_dict() {
            self.bad(p, "reference_object");
            return Ok(());
        }
        let kind = v.get("kind").and_then(Py::as_str);
        let mut keys = vec!["kind", "label"];
        self.text(v.get("label"), &format!("{p}.label"), 160, true);
        match kind {
            Some("record") => {
                keys.push("id");
                if !v.get("id").and_then(Py::as_str).is_some_and(record_id) {
                    self.bad(&format!("{p}.id"), "record_identity");
                }
            }
            Some("commit") => {
                keys.extend(["repository", "sha"]);
                self.text(v.get("repository"), &format!("{p}.repository"), 2000, true);
                let full = v
                    .get("sha")
                    .and_then(Py::as_str)
                    .is_some_and(|s| s.chars().count() == 40 && s.chars().all(is_hex));
                if !full {
                    self.bad(&format!("{p}.sha"), "full_commit_hash");
                }
            }
            Some("url") => {
                keys.push("url");
                let u = v.get("url").and_then(Py::as_str).unwrap_or("");
                if !crate::pyurl::http_url(u) {
                    self.bad(&format!("{p}.url"), "http_url");
                }
            }
            _ => self.bad(&format!("{p}.kind"), "unsupported_reference_kind"),
        }
        self.unknown_keys(v, &keys, p)
    }
}

/// `re.fullmatch(r"(?:ent|opr|adm)-[0-9a-fA-F]+", id)`.
fn record_id(id: &str) -> bool {
    ["ent-", "opr-", "adm-"].iter().any(|p| {
        id.strip_prefix(p)
            .is_some_and(|h| !h.is_empty() && h.chars().all(is_hex))
    })
}

/// `re.fullmatch(r"approve (?:this|the) work[?.! ]*", q, re.I)`.
fn approve_the_work(q: &str) -> bool {
    let cs: Vec<char> = q.chars().collect();
    ["approve this work", "approve the work"].iter().any(|lead| {
        let n = lead.chars().count();
        ci(&cs, 0, lead) && cs[n.min(cs.len())..].iter().all(|c| "?.! ".contains(*c))
    })
}

/// `json.loads(text)` of `questions` or `options` sent as text: the value, or `None` where Python
/// raises (`ValueError`, so the text is kept). Where `json.loads` would read what `pyjson` can't
/// hold (a lone surrogate escape, nesting past its depth) it forwards.
fn json_text(text: &str) -> R<Option<Py>> {
    if let Some(v) = pyjson::loads(text) {
        return Ok(Some(v));
    }
    let lower = text.to_ascii_lowercase();
    let surrogate = lower.match_indices("\\ud").any(|(i, _)| {
        lower[i + 3..].chars().next().is_some_and(|c| matches!(c, '8'..='9' | 'a'..='f'))
    });
    let nested = text.chars().filter(|c| matches!(c, '[' | '{')).count() >= 200;
    if surrogate || nested {
        return fwd("JSON text json.loads reads and this can't hold");
    }
    Ok(None)
}

fn has(v: &Py, key: &str) -> bool {
    v.get(key).is_some()
}

fn strip_in(v: &mut Py, key: &str) {
    if let Some(Py::Str(s)) = v.get(key) {
        let t = s.trim_matches(is_py_space).to_owned();
        v.set(key, Py::Str(t));
    }
}

/// `validate_question(raw, because=..., path=..., authoring=...)`: the question as asked, or its
/// problems. `because` is the fallback when `raw` has no `because` key.
pub(crate) fn validate_question(
    raw: &Py,
    because: Option<&Py>,
    path: &str,
    authoring: bool,
) -> R<Result<Py, Vec<Problem>>> {
    if !raw.is_dict() {
        return Ok(Err(vec![Problem {
            path: path.to_owned(),
            code: "question_object".into(),
        }]));
    }
    let mut c = Check {
        problems: Vec::new(),
    };
    let question = c.text(raw.get("question"), &format!("{path}.question"), 1000, true);
    let because = if has(raw, "because") {
        raw.get("because")
    } else {
        because
    };
    let because = c.text(because, &format!("{path}.because"), 2000, true);
    if authoring
        && let Some(q) = &question
        && !self_contained(q)
    {
        c.bad(
            &format!("{path}.question"),
            "self_contained_question_required",
        );
    }
    if authoring
        && let Some(q) = &question
        && several_questions(q)
    {
        c.bad(&format!("{path}.question"), "one_question_per_decision");
    }
    if authoring
        && let Some(b) = &because
        && several_questions(b)
    {
        c.bad(&format!("{path}.because"), "one_question_per_decision");
    }
    // `json.loads(opts)` of text, kept as text where it raises.
    let opts: Option<Py> = match raw.get("options") {
        Some(Py::Str(t)) => Some(json_text(t)?.unwrap_or_else(|| Py::Str(t.clone()))),
        o => o.cloned(),
    }
    .filter(|o| *o != Py::None);
    let opts = opts.as_ref();
    let mut options = None;
    if let Some(o) = opts {
        match o {
            Py::List(items) if items.len() >= 2 => {
                let mut normalized = Vec::new();
                let mut seen: Vec<String> = Vec::new();
                for (i, o) in items.iter().enumerate() {
                    let p = format!("{path}.options[{i}]");
                    let empty = Py::Dict(Vec::new());
                    let o = if o.is_dict() { o } else { &empty };
                    let label = c.text(o.get("label"), &format!("{p}.label"), 200, true);
                    let consequence = c.text(
                        o.get("consequence"),
                        &format!("{p}.consequence"),
                        2000,
                        true,
                    );
                    if let Some(l) = &label {
                        let key = pyunicode::casefold(l);
                        if seen.contains(&key) {
                            c.bad(&format!("{p}.label"), "duplicate_label");
                        }
                        seen.push(key);
                    }
                    normalized.push(pyjson::dict([
                        ("label", Py::opt_str(label.as_deref())),
                        ("consequence", Py::opt_str(consequence.as_deref())),
                    ]));
                }
                options = Some(Py::List(normalized));
            }
            _ => c.bad(&format!("{path}.options"), "at_least_two"),
        }
    }
    let meta = raw.get("presentation");
    let p = format!("{path}.presentation");
    let mut presentation = None;
    match meta {
        Some(m @ Py::Dict(_)) => {
            c.unknown_keys(m, &PRESENTATION_KEYS, &p)?;
            if !matches!(m.get("version"), Some(Py::Int(v)) if v.as_str() == "1") {
                c.bad(&format!("{p}.version"), "unsupported_version");
            }
            let typ = m
                .get("type")
                .and_then(Py::as_str)
                .filter(|t| TYPES.contains(t));
            if typ.is_none() {
                c.bad(&format!("{p}.type"), "unsupported_type");
            }
            let approval = matches!(typ, Some("artifact_approval" | "action_approval"));
            c.text(m.get("scope"), &format!("{p}.scope"), 2000, true);
            match m.get("stages") {
                Some(Py::List(stages))
                    if stages
                        .iter()
                        .all(|s| s.as_str().is_some_and(|s| STAGES.contains(&s))) =>
                {
                    if approval && stages.is_empty() {
                        c.bad(&format!("{p}.stages"), "approval_stage_required");
                    }
                }
                _ => c.bad(&format!("{p}.stages"), "stage_array"),
            }
            match m.get("primary") {
                None => c.bad(&format!("{p}.primary"), "required"),
                Some(Py::None) => {
                    c.text(
                        m.get("primary_reason"),
                        &format!("{p}.primary_reason"),
                        2000,
                        true,
                    );
                }
                Some(r) => c.reference(r, &format!("{p}.primary"))?,
            }
            if typ == Some("artifact_approval") {
                let exact = match m.get("primary") {
                    Some(r @ Py::Dict(_)) => r.get("kind").and_then(Py::as_str) != Some("url"),
                    _ => false,
                };
                if !exact {
                    c.bad(&format!("{p}.primary"), "exact_artifact_required");
                }
            }
            if let Some(refs) = m.get("supporting") {
                match refs {
                    Py::List(items) if items.len() <= 24 => {
                        for (i, r) in items.iter().enumerate() {
                            c.reference(r, &format!("{p}.supporting[{i}]"))?;
                        }
                    }
                    _ => c.bad(&format!("{p}.supporting"), "reference_array_max_24"),
                }
            }
            for (k, limit) in [("applies_when", 1000), ("primary_reason", 2000)] {
                if has(m, k) {
                    c.text(m.get(k), &format!("{p}.{k}"), limit, true);
                }
            }
            if let Some(steps) = m.get("steps") {
                let fine = match steps {
                    Py::List(items) => {
                        (1..=STEPS_MAX).contains(&items.len())
                            && items.iter().all(|x| {
                                x.as_str().is_some_and(|s| {
                                    let t = s.trim_matches(is_py_space);
                                    !t.is_empty() && t.chars().count() <= STEP_MAX
                                })
                            })
                    }
                    _ => false,
                };
                if !fine {
                    c.bad(&format!("{p}.steps"), "steps_array_1_to_20");
                }
            }
            for (k, limit) in [("summary", 200), ("group", 120)] {
                if has(m, k) {
                    c.text(m.get(k), &format!("{p}.{k}"), limit, true);
                }
            }
            if let Some(rec) = m.get("recommended") {
                if rec.is_dict() {
                    c.unknown_keys(rec, &RECOMMENDED_KEYS, &format!("{p}.recommended"))?;
                    let answer =
                        c.text(rec.get("answer"), &format!("{p}.recommended.answer"), 200, true);
                    c.text(rec.get("because"), &format!("{p}.recommended.because"), 1000, true);
                    let labels: Vec<String> = match &options {
                        Some(Py::List(os)) => os
                            .iter()
                            .filter_map(|o| o.get("label").and_then(Py::as_str))
                            .map(pyunicode::casefold)
                            .collect(),
                        _ => Vec::new(),
                    };
                    if let Some(a) = &answer
                        && !labels.is_empty()
                        && !labels.contains(&pyunicode::casefold(a))
                    {
                        c.bad(
                            &format!("{p}.recommended.answer"),
                            "recommended_not_an_option",
                        );
                    }
                } else {
                    c.bad(&format!("{p}.recommended"), "object");
                }
            }
            if authoring && opts.is_none() && typ != Some("choice") {
                let both = format!(
                    "{} {}",
                    question.as_deref().unwrap_or(""),
                    because.as_deref().unwrap_or("")
                );
                if lettered_answers(&both) {
                    c.bad(&format!("{path}.options"), "options_belong_in_options");
                }
            }
            if typ == Some("free_response") && has(raw, "options") {
                c.bad(&format!("{path}.options"), "omit_for_free_response");
            }
            if typ == Some("choice") && opts.is_none() {
                c.bad(&format!("{path}.options"), "choice_options_required");
            }
            if approval && approve_the_work(question.as_deref().unwrap_or("")) {
                c.bad(
                    &format!("{path}.question"),
                    "specific_approval_question_required",
                );
            }
            let mut copy = m.clone();
            for k in ["scope", "primary_reason", "applies_when", "summary", "group"] {
                strip_in(&mut copy, k);
            }
            if let Py::Dict(items) = &mut copy
                && let Some((_, rec)) = items.iter_mut().find(|(k, _)| k == "recommended")
                && rec.is_dict()
            {
                strip_in(rec, "answer");
                strip_in(rec, "because");
            }
            if let Some(Py::List(steps)) = copy.get("steps") {
                let stripped = steps
                    .iter()
                    .map(|x| match x {
                        Py::Str(s) => Py::str(s.trim_matches(is_py_space)),
                        other => other.clone(),
                    })
                    .collect();
                copy.set("steps", Py::List(stripped));
            }
            let strip_ref = |r: &mut Py| {
                if r.is_dict() {
                    strip_in(r, "label");
                    strip_in(r, "repository");
                }
            };
            if let Py::Dict(items) = &mut copy {
                for (k, v) in items.iter_mut() {
                    if k == "primary" {
                        strip_ref(v);
                    } else if k == "supporting"
                        && let Py::List(refs) = v
                    {
                        refs.iter_mut().for_each(strip_ref);
                    }
                }
            }
            presentation = Some(copy);
        }
        None | Some(Py::None) => c.bad(&p, "required"),
        Some(_) => c.bad(&p, "object"),
    }
    if !c.problems.is_empty() {
        return Ok(Err(c.problems));
    }
    let mut out = pyjson::dict([
        ("question", Py::opt_str(question.as_deref())),
        ("because", Py::opt_str(because.as_deref())),
    ]);
    if let Some(o) = options {
        out.set("options", o);
    }
    if let Some(m) = presentation {
        out.set("presentation", m);
    }
    Ok(Ok(out))
}

/// `validate_batch(args)`.
fn validate_batch(args: &Py) -> R<Result<Vec<Py>, Vec<Problem>>> {
    let shorthand = ["question", "because", "options", "presentation"];
    let raw = match args.get("questions") {
        None | Some(Py::None) => Py::List(vec![Py::Dict(
            shorthand
                .iter()
                .filter_map(|k| args.get(k).map(|v| ((*k).to_owned(), v.clone())))
                .collect(),
        )]),
        Some(_)
            if ["question", "options", "presentation"]
                .iter()
                .any(|k| has(args, k)) =>
        {
            return Ok(Err(vec![Problem {
                path: "questions".into(),
                code: "use_shorthand_or_batch".into(),
            }]));
        }
        Some(Py::Str(t)) => json_text(t)?.unwrap_or_else(|| Py::Str(t.clone())),
        Some(q) => q.clone(),
    };
    let items = match &raw {
        Py::List(items) if (1..=QUESTIONS_MAX).contains(&items.len()) => items,
        _ => {
            return Ok(Err(vec![Problem {
                path: "questions".into(),
                code: "array_length_1_to_20".into(),
            }]));
        }
    };
    let (mut out, mut problems) = (Vec::new(), Vec::new());
    for (i, q) in items.iter().enumerate() {
        match validate_question(q, args.get("because"), &format!("questions[{i}]"), true)? {
            Ok(v) => out.push(v),
            Err(p) => problems.extend(p),
        }
    }
    Ok(if problems.is_empty() {
        Ok(out)
    } else {
        Err(problems)
    })
}

/// `str(InvalidDecision(problems))`, and the problems as a refused claim keeps them.
pub(crate) struct Invalid {
    pub(crate) why: String,
    pub(crate) problems: Py,
}

impl Invalid {
    fn of(problems: &[Problem]) -> Invalid {
        Invalid {
            why: invalid_words(problems),
            problems: Py::List(
                problems
                    .iter()
                    .map(|p| {
                        pyjson::dict([
                            ("path", Py::str(&p.path)),
                            ("code", Py::str(&p.code)),
                        ])
                    })
                    .collect(),
            ),
        }
    }

    fn at(path: impl Into<String>, code: &str) -> Invalid {
        Invalid::of(&[Problem {
            path: path.into(),
            code: code.into(),
        }])
    }
}

/// `decision_approval.normalize`: an outcome claim's explicit approval descriptor, without
/// consulting the record.
pub(crate) fn normalize_approval(raw: &Py) -> R<Result<Py, Invalid>> {
    let mode = raw.get("mode").and_then(Py::as_str);
    let (Py::Dict(fields), Some(mode @ ("existing" | "create"))) = (raw, mode) else {
        return Ok(Err(Invalid::at(
            "approval.mode",
            "use_existing_or_create_not_artifact_shorthand",
        )));
    };
    let allowed: &[&str] = if mode == "existing" {
        &["mode", "questions", "form"]
    } else {
        &["mode", "questions", "because"]
    };
    let mut unknown = fields
        .iter()
        .filter(|(key, _)| !allowed.contains(&key.as_str()));
    if let Some((key, _)) = unknown.next() {
        if unknown.next().is_some() {
            return fwd("several unknown approval keys, which Python lists in a set's order");
        }
        return Ok(Err(Invalid::at(format!("approval.{key}"), "unknown_key")));
    }
    if mode == "create" {
        let mut args = raw.clone();
        if let Py::Dict(fields) = &mut args {
            fields.retain(|(key, _)| key != "mode");
        }
        return Ok(match validate_batch(&args)? {
            Ok(questions) => Ok(pyjson::dict([
                ("mode", Py::str("create")),
                ("questions", Py::List(questions)),
            ])),
            Err(problems) => Err(Invalid::of(
                &problems
                    .into_iter()
                    .map(|p| Problem {
                        path: format!("approval.{}", p.path),
                        code: p.code,
                    })
                    .collect::<Vec<_>>(),
            )),
        });
    }
    let Some(form) = raw
        .get("form")
        .and_then(Py::as_str)
        .filter(|form| form.starts_with("opr-"))
    else {
        return Ok(Err(Invalid::at("approval.form", "form_identity_required")));
    };
    let questions = raw.get("questions").and_then(Py::as_list).filter(|qs| {
        (1..=QUESTIONS_MAX).contains(&qs.len())
            && qs
                .iter()
                .all(|q| q.as_str().is_some_and(|q| q.starts_with("opr-")))
            && !qs.iter().enumerate().any(|(at, q)| qs[..at].contains(q))
    });
    let Some(questions) = questions else {
        return Ok(Err(Invalid::at(
            "approval.questions",
            "exact_unique_question_ids_required",
        )));
    };
    Ok(Ok(pyjson::dict([
        ("mode", Py::str("existing")),
        ("form", Py::str(form)),
        ("questions", Py::List(questions.to_vec())),
    ])))
}

/// Whose claim an approval is bound for, and the post that presents the work.
pub(crate) struct Asking<'a> {
    pub(crate) request: &'a str,
    pub(crate) actor: &'a str,
    pub(crate) execution: Option<&'a str>,
    pub(crate) runtime: Option<&'a str>,
    pub(crate) reply_turn: Option<&'a str>,
}

/// What a claim keeps of its approval: the form, the exact questions and, for questions this
/// claim asked, the digest of their descriptors.
pub(crate) struct Bound {
    pub(crate) form: Py,
    pub(crate) questions: Py,
    pub(crate) digest: Option<Py>,
}

impl Bound {
    /// The claim's `approval`, `approval_questions` and `approval_digest`.
    pub(crate) fn keep(&self, detail: &mut Py) {
        detail.set("approval", self.form.clone());
        detail.set("approval_questions", self.questions.clone());
        if let Some(digest) = &self.digest {
            detail.set("approval_digest", digest.clone());
        }
    }
}

/// One question of a form, as `decision_form` reads it.
struct Drawn {
    expectation: String,
    index: i64,
    of: Option<String>,
    open: bool,
    complete: bool,
}

/// `cv.decision_form(form)`, as far as binding an approval reads it.
struct View {
    act: Act,
    post: Option<String>,
    questions: Vec<Drawn>,
}

impl View {
    fn closed(&self) -> bool {
        !self.questions.is_empty() && !self.questions.iter().any(|q| q.open)
    }
}

fn form_view(rec: &mut Rec<'_, '_>, form: &str) -> R<Option<View>> {
    let Some(act) = rec.act(Some(form))?.filter(|a| a.is(DECISION_FORM)) else {
        return Ok(None);
    };
    let Some(request) = act.caused_by.clone().filter(|c| !c.is_empty()) else {
        return fwd("a decision form asked under no request");
    };
    let mut found: Vec<(i64, String)> = Vec::new();
    for a in rec.children(&request)? {
        if !a.is(EXPECTATION) || a.detail_get("form")?.and_then(Py::as_str) != Some(form) {
            continue;
        }
        let index = match a.detail_get("index")? {
            None => 0,
            Some(Py::Int(index)) => match index.parse::<i64>() {
                Ok(index) => index,
                Err(_) => return fwd("a question index too large"),
            },
            Some(_) => return fwd("a question index that isn't a whole number"),
        };
        found.push((index, a.id.clone()));
    }
    found.sort_by_key(|(index, _)| *index);
    let states = crate::resumption::status::full_states(
        rec,
        found.iter().map(|(_, id)| id.clone()).collect(),
    )?;
    let mut questions = Vec::new();
    for (index, id) in found {
        let Some(state) = states.get(&id) else {
            return fwd("a form question without a state");
        };
        questions.push(Drawn {
            expectation: id,
            index,
            of: state.expected_of.clone(),
            open: !state.response_present,
            complete: state
                .presentation_fields
                .as_ref()
                .is_some_and(|f| f.presentation_status.state == "complete"),
        });
    }
    let post = match act.turn.clone().filter(|t| !t.is_empty()) {
        Some(turn) => Some(turn),
        None => rec
            .children(form)?
            .into_iter()
            .filter(|a| a.is(DECISION_FORM_ATTACHED))
            .find_map(|a| a.turn.filter(|t| !t.is_empty())),
    };
    Ok(Some(View {
        act,
        post,
        questions,
    }))
}

/// `check_questions`: every question the owner's, asked for this request's requester; and each
/// one named there, with a complete presentation.
fn check_questions(
    rec: &mut Rec<'_, '_>,
    form: &View,
    owner: Option<&str>,
    requested_by: Option<&str>,
    named: Option<&[Py]>,
) -> R<Option<Invalid>> {
    let mismatch = || Some(Invalid::at("approval.form", "owner_requester_mismatch"));
    if form.questions.is_empty() {
        return Ok(mismatch());
    }
    for q in &form.questions {
        let requester = match rec.act(Some(&q.expectation))? {
            Some(a) => match a.detail_get("requester")? {
                None | Some(Py::None) => None,
                Some(Py::Str(who)) => Some(who.clone()),
                Some(_) => return Ok(mismatch()),
            },
            None => return fwd("a form question the record doesn't hold"),
        };
        if q.of.as_deref() != owner || requester.as_deref() != requested_by {
            return Ok(mismatch());
        }
    }
    for (i, id) in named.unwrap_or_default().iter().enumerate() {
        let path = || format!("approval.questions[{i}]");
        match form
            .questions
            .iter()
            .find(|q| Some(q.expectation.as_str()) == id.as_str())
        {
            None => return Ok(Some(Invalid::at(path(), "not_in_named_form"))),
            Some(q) if !q.complete => {
                return Ok(Some(Invalid::at(path(), "complete_presentation_required")));
            }
            Some(_) => {}
        }
    }
    Ok(None)
}

/// `json.dumps(value, sort_keys=True, ensure_ascii=False, separators=(",", ":"))`'s digest.
fn approval_digest(normalized: &Py) -> String {
    Sha256::digest(crate::mars::managed::canonical(normalized).as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// `decision_approval.bind`: a normalized approval bound to an existing form of the carried
/// request, or asked on the checked result post. Inside the claim's own writer transaction, so
/// the form, its questions and the claim all commit or none do. `Err` is the `InvalidDecision`
/// Python raises, with nothing written here.
pub(crate) fn bind_approval(
    rec: &mut Rec<'_, '_>,
    approval: &Py,
    asking: &Asking<'_>,
    now: f64,
    new_id: &mut dyn FnMut(&str) -> String,
) -> R<Result<Bound, Invalid>> {
    rec.forget();
    let request = asking.request;
    let states = crate::resumption::status::full_states(rec, vec![request.to_owned()])?;
    let Some(state) = states.get(request) else {
        return fwd("an approval for something that isn't a request");
    };
    let requested_by = state.requested_by.clone();
    let named_owner = owner(rec)?;
    let owner = named_owner.clone().or_else(|| requested_by.clone());
    let refuse = |path: &str, code: &str| Ok(Err(Invalid::at(path, code)));
    let Some(Py::List(asked)) = approval.get("questions") else {
        return fwd("an approval without its questions");
    };
    if approval.get("mode").and_then(Py::as_str) == Some("existing") {
        let Some(id) = approval.get("form").and_then(Py::as_str) else {
            return fwd("an existing approval without a form identity");
        };
        let form = form_view(rec, id)?;
        let eligible = match &form {
            Some(f) => {
                f.act.caused_by.as_deref() == Some(request)
                    && !f.act.detail_get("permission")?.is_some_and(Py::truthy)
                    && !f.act.detail_get("from_prose")?.is_some_and(Py::truthy)
            }
            None => false,
        };
        let Some(form) = form.filter(|_| eligible) else {
            return refuse("approval.form", "not_ordinary_form_of_carried_request");
        };
        if let Some(why) = check_questions(
            rec,
            &form,
            owner.as_deref(),
            requested_by.as_deref(),
            Some(asked),
        )? {
            return Ok(Err(why));
        }
        return Ok(Ok(Bound {
            form: Py::str(id),
            questions: Py::List(asked.clone()),
            digest: None,
        }));
    }
    if approval.get("mode").and_then(Py::as_str) != Some("create") {
        return fwd("an approval without a supported mode");
    }
    let digest = approval_digest(approval);
    let execution = asking.execution.filter(|e| !e.is_empty());
    let reply = asking.reply_turn.filter(|t| !t.is_empty());
    // Only authored descriptors take part: a claim of the same reply that asked these is reused.
    if let (Some(execution), Some(reply)) = (execution, reply) {
        for prior in rec.children(request)? {
            if !prior.is("outcome-claimed")
                || prior.execution.as_deref() != Some(execution)
                || prior.detail_get("reply_turn")?.and_then(Py::as_str) != Some(reply)
            {
                continue;
            }
            let Some(held) = prior.detail_get("approval_digest")?.filter(|d| d.truthy()) else {
                continue;
            };
            if held.as_str() != Some(digest.as_str()) {
                return refuse("approval", "conflicting_create_descriptors");
            }
            let (Some(form), Some(questions)) = (
                prior.detail_get("approval")?,
                prior.detail_get("approval_questions")?,
            ) else {
                return fwd("an earlier claim's approval, read incompletely");
            };
            return Ok(Ok(Bound {
                form: form.clone(),
                questions: questions.clone(),
                digest: Some(Py::str(digest)),
            }));
        }
    }
    // Only the record's own word that this execution wrote this result post.
    let Some(reply) = reply else {
        return refuse("approval", "checked_result_post_required");
    };
    let mut checked = false;
    for a in rec.children(request)? {
        if a.turn.as_deref() == Some(reply)
            && a.actor.as_deref() == Some(asking.actor)
            && a.execution.as_deref() == asking.execution
            && (a.is("manual-session-outcome-recorded")
                || (a.is("turn-said")
                    && a.detail_get("answers_request")?.and_then(Py::as_str) == Some(request)))
        {
            checked = true;
            break;
        }
    }
    if !checked {
        return refuse("approval", "checked_result_post_required");
    }
    let mut ordinary = Vec::new();
    if let Some(execution) = execution {
        for a in rec.children(request)? {
            if !a.is(DECISION_FORM)
                || a.execution.as_deref() != Some(execution)
                || a.detail_get("permission")?.is_some_and(Py::truthy)
                || a.detail_get("from_prose")?.is_some_and(Py::truthy)
            {
                continue;
            }
            if !a.detail_get("on")?.is_some_and(Py::truthy)
                || a.detail_get("approval_request")?.and_then(Py::as_str) == Some(request)
            {
                ordinary.push(a.id.clone());
            }
        }
    }
    let mut target = None;
    if !ordinary.is_empty() {
        let [id] = ordinary.as_slice() else {
            return refuse("approval.form", "ambiguous_ordinary_forms");
        };
        let form = form_view(rec, id)?;
        let Some(form) =
            form.filter(|f| f.act.actor.as_deref() == Some(asking.actor) && !f.closed())
        else {
            return refuse("approval.form", "closed_or_ineligible_ordinary_form");
        };
        if form.post.as_deref().is_some_and(|post| post != reply) {
            return refuse("approval.form", "attached_to_other_post");
        }
        if form.post.is_some()
            && form.act.turn.as_deref().is_none_or(str::is_empty)
            && !rec.children(id)?.iter().any(|a| {
                a.is(DECISION_FORM_ATTACHED)
                    && a.turn.as_deref() == Some(reply)
                    && a.execution.as_deref() == asking.execution
            })
        {
            return refuse("approval.form", "attachment_provenance_required");
        }
        for a in rec.children(request)? {
            if !a.is("work-resumed") {
                continue;
            }
            if let Some(event) = a.detail_get("event")?
                && event.get("kind").and_then(Py::as_str) == Some("decision-form-closed")
                && event.get("form").and_then(Py::as_str) == Some(id)
            {
                return refuse("approval.form", "closure_already_consumed");
            }
        }
        if let Some(why) = check_questions(
            rec,
            &form,
            owner.as_deref(),
            requested_by.as_deref(),
            None,
        )? {
            return Ok(Err(why));
        }
        if form.questions.len() + asked.len() > QUESTIONS_MAX {
            return refuse("approval.questions", "form_limit_20");
        }
        target = Some(form);
    }
    // `_write_decision_form` on the reply (its own post, so within the work's thread).
    let Some(on_conversation) = crate::thread_placement::conversation_of(rec, reply)? else {
        return fwd("a result post in no Conversation");
    };
    if rec.presented(reply)?.is_none_or(|now| now.deleted) {
        return fwd("a deleted result post, whose refusal is Python's");
    }
    let mut found = Vec::new();
    for q in asked {
        found.push(unheld(rec, q)?);
    }
    let asked_by = Py::opt_str(requested_by.as_deref());
    let of = named_owner.or_else(|| requested_by.clone());
    let run_execution = asking.execution.map(str::to_owned);
    let run_runtime = asking.runtime.map(str::to_owned);
    let run = Some((&run_execution, &run_runtime));
    let (form, conversation, start, on) = match &target {
        Some(target) => {
            let Some(conversation) = target.act.conversation.clone() else {
                return fwd("a waiting form in no Conversation");
            };
            let start = target
                .questions
                .iter()
                .map(|q| q.index)
                .max()
                .map_or(0, |index| index.saturating_add(1));
            (target.act.id.clone(), conversation, start, None)
        }
        None => {
            let form = act_at(
                rec,
                now,
                new_id,
                asking.actor,
                DECISION_FORM,
                Some(&on_conversation),
                Some(reply),
                run,
                Py::str(FORM_BECAUSE),
                Some(request),
                Vec::new(),
                pyjson::dict([
                    ("questions", Py::int(asked.len())),
                    ("on", Py::str(reply)),
                    ("requester", asked_by.clone()),
                    ("approval_request", Py::str(request)),
                ]),
            )?;
            (form, on_conversation, 0, Some(reply))
        }
    };
    let mut ids = Vec::new();
    for (i, (q, found)) in asked.iter().zip(&found).enumerate() {
        let index = i64::try_from(i).map_or(start, |i| start.saturating_add(i));
        let because = q
            .get("because")
            .and_then(Py::as_str)
            .filter(|b| !b.is_empty())
            .unwrap_or(OWED_BECAUSE)
            .to_owned();
        let mut detail = Py::Dict(Vec::new());
        if let Some(options) = q.get("options").filter(|o| o.truthy()) {
            detail.set("options", options.clone());
        }
        detail.set("form", Py::str(&form));
        detail.set("index", Py::int(index));
        detail.set("question", q.get("question").cloned().unwrap_or(Py::None));
        if let Some(presentation) = q.get("presentation") {
            detail.set("presentation", presentation.clone());
        }
        if !found.is_empty() {
            detail.set("unheld", Py::List(found.iter().map(Py::str).collect()));
        }
        detail.set("requester", asked_by.clone());
        detail.set("expects", Py::str("decision"));
        ids.push(act_at(
            rec,
            now,
            new_id,
            asking.actor,
            EXPECTATION,
            Some(&conversation),
            on,
            None,
            Py::str(because),
            Some(request),
            of.iter().map(Py::str).collect(),
            detail,
        )?);
    }
    let mut about: Vec<Py> = ids.iter().map(Py::str).collect();
    about.push(Py::str(&form));
    let mut asked_detail = pyjson::dict([("form", Py::str(&form))]);
    if target.is_some() {
        asked_detail.set("added", Py::Bool(true));
    }
    act_at(
        rec,
        now,
        new_id,
        asking.actor,
        DECISION_REQUESTED,
        Some(&conversation),
        on,
        run,
        Py::None,
        Some(request),
        about,
        asked_detail,
    )?;
    rec.forget();
    Ok(Ok(Bound {
        form: Py::str(form),
        questions: Py::List(ids.iter().map(Py::str).collect()),
        digest: Some(Py::str(digest)),
    }))
}

/// `unheld(question, holds)`.
fn unheld(rec: &mut Rec<'_, '_>, q: &Py) -> R<Vec<String>> {
    let empty = Py::Dict(Vec::new());
    let meta = q
        .get("presentation")
        .filter(|m| m.is_dict())
        .unwrap_or(&empty);
    let mut out: Vec<String> = Vec::new();
    let mut refs: Vec<&Py> = vec![meta.get("primary").unwrap_or(&Py::None)];
    if let Some(s) = meta.get("supporting").filter(|s| s.truthy()) {
        match s {
            Py::List(items) => refs.extend(items),
            _ => return fwd("supporting this can't read"),
        }
    }
    for r in refs {
        if !r.is_dict() {
            continue;
        }
        match r.get("kind").and_then(Py::as_str) {
            Some("commit") => {
                let (Some(repo), Some(sha)) = (
                    r.get("repository").and_then(Py::as_str),
                    r.get("sha").and_then(Py::as_str),
                ) else {
                    return fwd("a commit reference str() would spell");
                };
                out.push(format!(
                    "{repo} commit {}",
                    sha.chars().take(12).collect::<String>()
                ));
            }
            Some("record") => {
                if let Some(id) = r.get("id").and_then(Py::as_str) {
                    let held = if id.starts_with("opr-") {
                        rec.act(Some(id))?.is_some()
                    } else {
                        rec.entry(id)?.is_some()
                    };
                    if !held {
                        out.push(id.to_owned());
                    }
                }
            }
            _ => {}
        }
    }
    let mut words: Vec<&Py> = vec![
        q.get("question").unwrap_or(&Py::None),
        q.get("because").unwrap_or(&Py::None),
        meta.get("scope").unwrap_or(&Py::None),
    ];
    if let Some(s) = meta.get("steps").filter(|s| s.truthy()) {
        match s {
            Py::List(items) => words.extend(items),
            _ => return fwd("steps this can't read"),
        }
    }
    if let Some(Py::List(opts)) = q.get("options") {
        for o in opts {
            if o.is_dict() {
                words.push(o.get("consequence").unwrap_or(&Py::None));
            }
        }
    }
    for w in words {
        if let Py::Str(s) = w {
            out.extend(local_paths(s));
        }
    }
    let mut seen: Vec<String> = Vec::new();
    for x in out {
        if !seen.contains(&x) {
            seen.push(x);
        }
    }
    Ok(seen
        .into_iter()
        .map(|x| x.chars().take(200).collect())
        .take(UNHELD_MAX)
        .collect())
}

/// `decision_presentation.fields(detail, because)["presentation_status"]` for a question this job
/// just asked (it carries a version 1 presentation, so it is validated as stored).
fn presentation_status(detail: &Py, because: &str) -> R<Py> {
    let mut d = detail.clone();
    d.set("because", Py::str(because));
    let (state, problems) = match validate_question(&d, None, "question", false)? {
        Ok(_) => ("complete", Vec::new()),
        Err(p) => ("incomplete", p),
    };
    Ok(pyjson::dict([
        ("state", Py::str(state)),
        (
            "problems",
            Py::List(
                problems
                    .into_iter()
                    .map(|p| {
                        let path = p
                            .path
                            .strip_prefix("question.")
                            .unwrap_or(&p.path)
                            .to_owned();
                        pyjson::dict([("path", Py::str(path)), ("code", Py::str(p.code))])
                    })
                    .collect(),
            ),
        ),
    ]))
}

/// A run's decision form still on no post, and its questions as the answer draws them.
struct Folded {
    form: String,
    conversation: String,
    drawn: Vec<Py>,
    /// The index the next question takes.
    next: i64,
}

/// `_pending_form_of_run`: the latest form this run asked with no `on` that is on no post yet and
/// not closed (never a permission question). A question anything has been recorded under may be
/// answered or closed, which Python reads: that forwards.
fn pending_form_of_run(
    rec: &mut Rec<'_, '_>,
    parent: &str,
    execution: &str,
) -> R<Option<Folded>> {
    let asked = rec.of_execution(execution)?;
    for a in asked.iter().rev() {
        if !a.is(DECISION_FORM) || a.caused_by.as_deref() != Some(parent) {
            continue;
        }
        if a.turn.as_deref().is_some_and(|t| !t.is_empty())
            || a.detail_get("permission")?.is_some_and(Py::truthy)
        {
            continue;
        }
        let attached = rec.children(&a.id)?.into_iter().any(|c| {
            c.is(DECISION_FORM_ATTACHED) && c.turn.as_deref().is_some_and(|t| !t.is_empty())
        });
        if attached {
            continue;
        }
        if a.detail_get("approval_artifacts")?.is_some_and(Py::truthy) {
            return fwd("a waiting approval form, whose questions Python draws");
        }
        let mut found: Vec<(i64, Act)> = Vec::new();
        for child in rec.children(parent)? {
            if !child.is(EXPECTATION)
                || child.detail_get("form")?.and_then(Py::as_str) != Some(&a.id)
            {
                continue;
            }
            let Some(Py::Int(index)) = child.detail_get("index")? else {
                return fwd("a form question without a whole-number index");
            };
            let Ok(index) = index.parse::<i64>() else {
                return fwd("a form question without a whole-number index");
            };
            found.push((index, child));
        }
        found.sort_by_key(|(index, _)| *index);
        let mut drawn = Vec::new();
        for (_, question) in &found {
            if !rec.children(&question.id)?.is_empty() {
                return fwd("a waiting form whose questions have a later word");
            }
            let Some(because) = question.because.clone() else {
                return fwd("a form question with no `because`");
            };
            let detail = &question.detail;
            let field = |key: &str| detail.get(key).cloned().unwrap_or(Py::None);
            let mut one = pyjson::dict([
                ("expectation", Py::str(&question.id)),
                ("index", field("index")),
                ("question", field("question")),
                ("options", field("options")),
                ("because", Py::str(&because)),
                ("presentation_status", presentation_status(detail, &because)?),
            ]);
            for key in ["unheld", "presentation"] {
                if let Some(value) = detail.get(key) {
                    one.set(key, value.clone());
                }
            }
            drawn.push(one);
        }
        let Some(conversation) = a.conversation.clone() else {
            return fwd("a waiting form in no Conversation");
        };
        let next = found.last().map_or(0, |(index, _)| index.saturating_add(1));
        return Ok(Some(Folded {
            form: a.id.clone(),
            conversation,
            drawn,
            next,
        }));
    }
    Ok(None)
}

const NO_REQUEST: &str =
    "this execution carries no expectation, so a decision has nothing to be owed under";
const NOWHERE: &str = "this execution has no Conversation, so a decision form with no `on` has \
     nowhere to go: name the post with `on`";
const OWED_BECAUSE: &str = "a decision only the owner can make";
const FORM_BECAUSE: &str = "decisions only the owner can make";
const NOTE_ON_NO_POST: &str = "; one decision form, on no post yet: it goes on your answer post \
     when that is written, and until then is shown only in Needs You";
const NOTE_TAIL: &str = "; each question is answered on its own, in one of its options or the \
     owner's own words; it is not an answer and obliges nobody to agree";

/// The `request_decision` branch: `validate_batch`, then `_write_decision_form` for a form on no
/// post yet.
pub(crate) fn request_decision(
    rec: &mut Rec<'_, '_>,
    grant: &Grant,
    args: &Py,
    world: &mut World<'_>,
) -> R<Answer> {
    let w = who(grant)?;
    if let Some(refused) = under_refused(args, "request_decision")? {
        return Ok(refused);
    }
    let asked = match validate_batch(args)? {
        Ok(q) => q,
        Err(problems) => return Ok(plain_refusal(invalid_words(&problems))),
    };
    let Some(parent) = w.parent.clone() else {
        return Ok(plain_refusal(NO_REQUEST.into()));
    };
    // `on`: `str(args.get("on") or "").strip() or None`.
    let on: Option<String> = match args.get("on") {
        Some(v) if v.truthy() => match v {
            Py::Str(s) => Some(s.trim_matches(is_py_space).to_owned()).filter(|s| !s.is_empty()),
            _ => return fwd("an `on` `str()` would spell"),
        },
        _ => None,
    };
    let here = match &on {
        // The form goes on a post: in its Conversation, within the carried work's thread, and
        // only where this execution may act.
        Some(on) => {
            let post = rec.entry(on)?.filter(|e| {
                e.family.as_deref() == Some("entry") && e.def_name.as_deref() == Some(CONTRIBUTION)
            });
            let conversation = match post {
                Some(_) => crate::thread_placement::conversation_of(rec, on)?,
                None => None,
            };
            let Some(conversation) = conversation.filter(|c| !c.is_empty()) else {
                return Ok(plain_refusal(format!(
                    "{} is not a post in a Conversation, so a decision form cannot be put on it",
                    repr(on)?
                )));
            };
            if rec.presented(on)?.is_none_or(|now| now.deleted) {
                return fwd("a deleted post, whose refusal is Python's");
            }
            if let Some(misplaced) = crate::thread_placement::placement_refusal(
                rec,
                &parent,
                on,
                Some(&w.actor),
                "put a decision form there",
            )? {
                return Ok(plain_refusal(misplaced));
            }
            if let Err(refused) = crate::conversation_interactions::check_where(
                rec,
                grant,
                Some(&conversation),
                false,
                &w,
                "request_decision",
            )? {
                return Ok(refused);
            }
            conversation
        }
        None => match w.here.clone() {
            Some(here) => here,
            None => return Ok(plain_refusal(NOWHERE.into())),
        },
    };
    let form_because = match args.get("because") {
        Some(Py::Str(s)) if !s.is_empty() => s.clone(),
        Some(v) if v.truthy() => return fwd("a because that isn't text"),
        _ => FORM_BECAUSE.to_owned(),
    };
    // Each question as `_write_decision_form` keeps it: validated, so `decision_options` and the
    // `because` fallback give it back as it is.
    let mut questions: Vec<(Py, Vec<String>)> = Vec::new();
    for q in asked {
        let found = unheld(rec, &q)?;
        questions.push((q, found));
    }
    let Some(request) = rec.expectation(Some(&parent))? else {
        return fwd("a request that isn't an expectation (expectation_state raises)");
    };
    let asked_by = Py::opt_str(request.actor.as_deref());
    let owner = owner(rec)?;
    let of = owner
        .clone()
        .map(Py::Str)
        .unwrap_or_else(|| asked_by.clone());
    // ONE DECISION FORM PER RUN: a form of this run still waiting for its answer post takes these
    // questions (`_pending_form_of_run`).
    let folded = match grant.execution.as_deref().filter(|e| !e.is_empty() && on.is_none()) {
        Some(execution) => pending_form_of_run(rec, &parent, execution)?,
        None => None,
    };
    if let Some(folded) = &folded
        && folded.drawn.len() + questions.len() > QUESTIONS_MAX
    {
        return Ok(plain_refusal(format!(
            "this run's decision form {} would carry more than {QUESTIONS_MAX} questions; ask \
             fewer",
            folded.form
        )));
    }
    let here = folded
        .as_ref()
        .map_or(here, |folded| folded.conversation.clone());
    let start = folded.as_ref().map_or(0, |folded| folded.next);
    let run = Some((&grant.execution, &grant.runtime));
    let form = match &folded {
        Some(folded) => folded.form.clone(),
        None => act(
        rec,
        world,
        &w.actor,
        DECISION_FORM,
        Some(&here),
        on.as_deref(),
        run,
        Py::str(form_because),
        Some(&parent),
        Vec::new(),
        pyjson::dict([
            ("questions", Py::int(questions.len())),
            ("on", Py::opt_str(on.as_deref())),
            ("requester", asked_by.clone()),
        ]),
        )?,
    };
    let mut exps: Vec<String> = Vec::new();
    let mut drawn: Vec<Py> = Vec::new();
    for (i, (q, found)) in questions.iter().enumerate() {
        let i = i64::try_from(i).map_or(start, |i| start.saturating_add(i));
        let because = q
            .get("because")
            .and_then(Py::as_str)
            .unwrap_or(OWED_BECAUSE)
            .to_owned();
        let options = q.get("options").filter(|o| o.truthy()).cloned();
        let mut detail = Py::Dict(Vec::new());
        if let Some(o) = &options {
            detail.set("options", o.clone());
        }
        detail.set("form", Py::str(&form));
        detail.set("index", Py::int(i));
        detail.set("question", q.get("question").cloned().unwrap_or(Py::None));
        if let Some(m) = q.get("presentation") {
            detail.set("presentation", m.clone());
        }
        if !found.is_empty() {
            detail.set("unheld", Py::List(found.iter().map(Py::str).collect()));
        }
        detail.set("requester", asked_by.clone());
        detail.set("expects", Py::str("decision"));
        let about = if of.truthy() {
            vec![of.clone()]
        } else {
            Vec::new()
        };
        let exp = act(
            rec,
            world,
            &w.actor,
            EXPECTATION,
            Some(&here),
            on.as_deref(),
            None,
            Py::str(&because),
            Some(&parent),
            about,
            detail.clone(),
        )?;
        let mut one = pyjson::dict([
            ("expectation", Py::str(&exp)),
            ("index", Py::int(i)),
            (
                "question",
                detail.get("question").cloned().unwrap_or(Py::None),
            ),
            ("options", options.unwrap_or(Py::None)),
            ("because", Py::str(&because)),
            (
                "presentation_status",
                presentation_status(&detail, &because)?,
            ),
        ]);
        if !found.is_empty() {
            one.set("unheld", Py::List(found.iter().map(Py::str).collect()));
        }
        if let Some(m) = q.get("presentation") {
            one.set("presentation", m.clone());
        }
        drawn.push(one);
        exps.push(exp);
    }
    let mut about: Vec<Py> = exps.iter().map(Py::str).collect();
    about.push(Py::str(&form));
    let mut asked_detail = pyjson::dict([("form", Py::str(&form))]);
    if folded.is_some() {
        asked_detail.set("added", Py::Bool(true));
    }
    act(
        rec,
        world,
        &w.actor,
        DECISION_REQUESTED,
        Some(&here),
        on.as_deref(),
        run,
        Py::None,
        Some(&parent),
        about,
        asked_detail,
    )?;
    let added = folded.is_some();
    let drawn = match folded {
        Some(folded) => folded.drawn.into_iter().chain(drawn).collect(),
        None => drawn,
    };
    let mut body = pyjson::dict([
        ("ok", Py::Bool(true)),
        ("form", Py::str(&form)),
        ("post", Py::opt_str(on.as_deref())),
        ("pending", Py::Bool(on.is_none())),
        ("of", of),
        ("requester", asked_by),
        ("questions", Py::List(drawn)),
        ("expectation", Py::str(&exps[0])),
        (
            "created_questions",
            Py::List(exps.iter().map(Py::str).collect()),
        ),
    ]);
    if added {
        // Added to the form as it was: it says so, between the requester and the questions.
        let Py::Dict(fields) = &mut body else {
            return fwd("a decision answer that isn't an object");
        };
        let at = fields
            .iter()
            .position(|(key, _)| key == "questions")
            .unwrap_or(fields.len());
        fields.insert(at, ("added_to_form".to_owned(), Py::Bool(true)));
    }
    if let [(q, _)] = questions.as_slice()
        && !added
        && let Some(o) = q.get("options").filter(|o| o.truthy())
    {
        body.set("options", o.clone());
    }
    let lead = if owner.is_some() {
        "recorded as owed BY the owner"
    } else {
        "recorded as owed BY the requester, because this record names no owner"
    };
    let placed = match &on {
        Some(on) => format!("; one decision form on post {on}"),
        None => NOTE_ON_NO_POST.to_owned(),
    };
    let note = if added {
        format!(
            "added to this run's decision form {form}, which goes on your answer post when that \
             is written: one form per run. Each question is answered on its own"
        )
    } else {
        format!("{lead}{placed}{NOTE_TAIL}")
    };
    body.set("note", Py::str(note));
    let mut all: Vec<String> = Vec::new();
    for (_, found) in &questions {
        for x in found {
            if !all.contains(x) {
                all.push(x.clone());
            }
        }
    }
    if !all.is_empty() {
        body.set(
            "warnings",
            Py::List(vec![Py::str(format!(
                "not held in Mentis, so the owner cannot open it from the card: {}. Return the \
                 file as an artifact and name its adm- id, or write what the owner needs from it \
                 into the question or presentation.steps",
                all.join("; ")
            ))]),
        );
    }
    Ok(Answer { status: 200, body })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What Python says of one text: `_POINTERS` spans, `_LOCAL` matches, `self_contained`.
    type Said = (Vec<(usize, usize)>, Vec<String>, bool);

    fn ptrs(s: &str) -> Vec<String> {
        let cs: Vec<char> = s.chars().collect();
        find_all(&cs, pointer_at)
            .into_iter()
            .map(|(a, b)| cs[a..b].iter().collect())
            .collect()
    }

    #[test]
    fn pointers_as_re_finds_them() {
        assert_eq!(ptrs("see https://x.y/z now"), ["https://x.y/z"]);
        assert_eq!(ptrs("Answer opr-1234abcd"), ["opr-1234abcd"]);
        assert_eq!(ptrs("x C:\\a\\b c"), ["C:\\a\\b"]);
        assert_eq!(ptrs("open ../a/b."), ["../a/b."]);
        assert_eq!(ptrs("a//"), Vec::<String>::new());
        assert_eq!(ptrs("See SETUP.md"), ["SETUP.md"]);
        assert_eq!(ptrs("at deadbeef1"), ["deadbeef1"]);
        assert_eq!(ptrs("at deadbeef"), Vec::<String>::new());
    }

    #[test]
    fn self_contained_as_python_says() {
        assert!(self_contained("Merge branch X into Y now?"));
        assert!(self_contained("Deploy?"));
        assert!(self_contained("Approve?"));
        assert!(!self_contained("Answer opr-1234abcd"));
        assert!(!self_contained("Approve ent-0123abcd?"));
        assert!(!self_contained("See SETUP.md"));
    }

    /// Generated text through Python's own `_POINTERS`, `_LOCAL` and `self_contained`, when the
    /// oracle is named (`MENTIS_PARITY_PYTHON`, run from the repository root).
    #[test]
    fn the_hand_matchers_agree_with_re() {
        let Some(exe) = std::env::var_os("MENTIS_PARITY_PYTHON") else {
            return;
        };
        let pieces = [
            "a",
            "Z",
            "0",
            "7",
            "f",
            "e",
            "_",
            "-",
            ".",
            "..",
            "/",
            "\\",
            ":",
            "~",
            " ",
            "\t",
            "\"",
            "'",
            "`",
            "<",
            ">",
            "|",
            ")",
            ",",
            ";",
            "?",
            "!",
            "\u{2014}",
            "\u{a0}",
            "http://",
            "https://",
            "HTTP://",
            "ent-",
            "opr-",
            "Adm-",
            "dlv-",
            ".md",
            ".py",
            ".pyc",
            ".html",
            ".jpeg",
            ".yml",
            ".tar",
            "deadbeef1",
            "0123456789abcdef",
            "C:",
            "c:\\",
            "see",
            "the",
            "approve",
            "cache",
            "x",
            "ab",
            "notes",
            "src/",
            "/etc/",
            "docs/a.md",
            "w.txt.",
            // Outside ASCII: `\w`, `\d` and `\s` by Unicode, `re.I`'s folds, `casefold`.
            "\u{e9}",
            "\u{c9}t\u{e9}",
            "\u{17f}",
            "\u{212a}",
            "\u{130}",
            "\u{131}",
            "\u{df}",
            "\u{663}",
            "\u{b2}",
            "\u{216b}",
            "\u{301}",
            "\u{fb01}",
            "\u{3a3}",
            "\u{24b6}",
            "\u{2003}",
            "\u{17f}ee",
            "\u{fb01}le",
            ".\u{17f}h",
            "j\u{17f}on",
            "\u{130}:\\",
            "\u{17f}rc/",
            "\u{4e2d}\u{6587}",
            "ent-\u{663}abc",
            "htt\u{17f}://",
        ];
        let mut seed: u64 = 0x5eed_1234_abcd_0001;
        let mut next = || {
            seed = seed
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (seed >> 33) as usize
        };
        let texts: Vec<String> = (0..20000)
            .map(|_| {
                let n = 1 + next() % 9;
                (0..n).map(|_| pieces[next() % pieces.len()]).collect()
            })
            .collect();
        let script = "from mentis.decision_presentation import _POINTERS, _LOCAL, self_contained\n\
            out = []\n\
            for t in take():\n\
            \x20   out.append([[m.span() for m in _POINTERS.finditer(t)],\n\
            \x20               [m.group(0) for m in _LOCAL.finditer(t)], self_contained(t)])\n\
            give(out)";
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let said: Vec<Said> = crate::oracle::exchange(&exe, Some(&root), script, &texts);
        assert_eq!(said.len(), texts.len(), "Python read every text");
        for (t, (spans, locals, contained)) in texts.iter().zip(said) {
            let cs: Vec<char> = t.chars().collect();
            assert_eq!(find_all(&cs, pointer_at), spans, "_POINTERS of {t:?}");
            assert_eq!(local_paths(t), locals, "_LOCAL of {t:?}");
            assert_eq!(self_contained(t), contained, "self_contained of {t:?}");
        }
    }

    /// Generated text through the oracle's `json.loads`: the same value (as `json.dumps` writes
    /// it), or a `ValueError` where this says Python raises. What this forwards is counted.
    #[test]
    fn json_text_is_json_loads() {
        let Some(exe) = std::env::var_os("MENTIS_PARITY_PYTHON") else {
            return;
        };
        let pieces = [
            "[", "]", "{", "}", "\"", "\"a\"", "\"\u{e9}\"", "\\", "\\u", "d800", "dc00", "0041",
            "\\n", "\\x", ",", ":", " ", "\t", "\n", "\r", "\u{1}", "\u{feff}", "\u{a0}", "1", "-",
            "0", "07", ".", "5", "e", "E", "+", "true", "false", "null", "NaN", "Infinity",
            "-Infinity", "nul", "1e400", "[]", "{}", "\"k\":", "[1,2]",
        ];
        let mut seed: u64 = 0x150_0000_7e57_0001;
        let mut next = || {
            seed = seed
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (seed >> 33) as usize
        };
        let texts: Vec<String> = (0..30000)
            .map(|_| {
                let n = 1 + next() % 8;
                (0..n).map(|_| pieces[next() % pieces.len()]).collect()
            })
            .collect();
        let script = "out = []\n\
            for t in take():\n\
            \x20   try:\n\
            \x20       out.append([json.dumps(json.loads(t))])\n\
            \x20   except ValueError:\n\
            \x20       out.append(None)\n\
            give(out)";
        let said: Vec<Option<(String,)>> = crate::oracle::exchange(&exe, None, script, &texts);
        assert_eq!(said.len(), texts.len());
        let (mut parsed, mut raised, mut forwarded) = (0, 0, 0);
        for (t, want) in texts.iter().zip(said) {
            match json_text(t) {
                Ok(got) => {
                    assert_eq!(got.map(|v| v.dumps()), want.map(|w| w.0), "json.loads({t:?})");
                    if got_is_some(t) { parsed += 1 } else { raised += 1 }
                }
                Err(_) => forwarded += 1,
            }
        }
        assert!(parsed > 1000 && raised > 1000, "{parsed} parsed, {raised} raised, {forwarded} forwarded");
    }

    fn got_is_some(t: &str) -> bool {
        matches!(json_text(t), Ok(Some(_)))
    }

    /// Needs You structure (12-04): one question per decision, choices as options, a recommended
    /// answer among them; the summary, group and recommendation kept stripped.
    fn needs_you_questions() -> Vec<String> {
        let base = r#""presentation":{"version":1,"scope":"s","stages":["other"],"primary":null,"primary_reason":"none""#;
        let choice = format!(r#"{base},"type":"choice""#);
        let free = format!(r#"{base},"type":"free_response""#);
        let opts = r#""options":[{"label":"Establish all","consequence":"x"},{"label":"Some","consequence":"y"}]"#;
        vec![
            format!(r#"{{"question":"Should Mentis hold them?","because":"They are written only in AGENTS.md.",{opts},{choice},"summary":" Hold five requirements ","group":" Standing ","recommended":{{"answer":" establish ALL ","because":" You called them standing. "}}}}}}"#),
            format!(r#"{{"question":"Keep it? Or drop it?","because":"b",{opts},{choice}}}}}"#),
            format!(r#"{{"question":"Keep it?","because":"Is it used? Is it right?",{opts},{choice}}}}}"#),
            format!(r#"{{"question":"Where is the file? https://x.org/a?b=1 now","because":"b",{opts},{choice}}}}}"#),
            format!(r#"{{"question":"Which applies to cleanup","because":"(a) keep (B) drop",{free}}}}}"#),
            format!(r#"{{"question":"Which applies to cleanup","because":"(a) keep (B) drop",{opts},{choice}}}}}"#),
            format!(r#"{{"question":"Which one","because":"b",{opts},{choice},"recommended":{{"answer":"nope","x":1}}}}}}"#),
            format!(r#"{{"question":"Which one","because":"b",{opts},{choice},"recommended":"Some"}}}}"#),
            format!(r#"{{"question":"Which one","because":"b",{opts},{choice},"summary":"","group":"{}"}}}}"#, "g".repeat(121)),
            format!(r#"{{"question":"What should it say","because":"b",{free},"recommended":{{"answer":"Anything","because":"why"}}}}}}"#),
        ]
    }

    fn said_of(q: &str, authoring: bool) -> String {
        let raw = pyjson::loads(q).expect("a question");
        match validate_question(&raw, None, "question", authoring).unwrap_or_else(|_| panic!("forwarded: {q}")) {
            Ok(v) => v.dumps(),
            Err(p) => invalid_words(&p),
        }
    }

    #[test]
    fn one_question_per_decision_and_its_recommendation() {
        let qs = needs_you_questions();
        let first = pyjson::loads(&said_of(&qs[0], true)).unwrap();
        let p = first.get("presentation").unwrap();
        assert_eq!(p.get("summary").and_then(Py::as_str), Some("Hold five requirements"));
        assert_eq!(p.get("group").and_then(Py::as_str), Some("Standing"));
        let rec = p.get("recommended").unwrap();
        assert_eq!(rec.get("answer").and_then(Py::as_str), Some("establish ALL"));
        assert_eq!(rec.get("because").and_then(Py::as_str), Some("You called them standing."));
        assert!(said_of(&qs[1], true).starts_with("question.question: one_question_per_decision ("));
        assert!(said_of(&qs[2], true).starts_with("question.because: one_question_per_decision ("));
        assert!(said_of(&qs[3], true).starts_with("{"), "a ? inside an address is not a question");
        assert!(said_of(&qs[4], true).starts_with("question.options: options_belong_in_options ("));
        assert!(said_of(&qs[5], true).starts_with("{"), "lettered words with options are allowed");
        assert_eq!(
            said_of(&qs[6], true),
            "question.presentation.recommended.x: unknown_key; question.presentation.recommended.because: \
             required; question.presentation.recommended.answer: recommended_not_an_option (presentation.\
             recommended.answer must be the label of one of the question's options)"
        );
        assert_eq!(said_of(&qs[7], true), "question.presentation.recommended: object");
        assert_eq!(
            said_of(&qs[8], true),
            "question.presentation.summary: nonblank_string; question.presentation.group: max_length_120"
        );
        assert!(said_of(&qs[9], true).starts_with("{"), "free text recommends any words");
        // A stored question is read as it was asked: the authoring checks never change its standing.
        assert!(said_of(&qs[1], false).starts_with("{"));
        assert!(said_of(&qs[4], false).starts_with("{"));
    }

    /// The same, through Python's own `validate_question`, when the oracle is named
    /// (`MENTIS_PARITY_PYTHON`): byte for byte, accepted or refused.
    #[test]
    fn needs_you_structure_agrees_with_python() {
        let Some(exe) = std::env::var_os("MENTIS_PARITY_PYTHON") else {
            return;
        };
        let mut texts = Vec::new();
        for q in needs_you_questions() {
            texts.push(format!("1{q}"));
            texts.push(format!("0{q}"));
        }
        let script = "from mentis.decision_presentation import validate_question, InvalidDecision\n\
            out = []\n\
            for t in take():\n\
            \x20   try:\n\
            \x20       out.append([json.dumps(validate_question(json.loads(t[1:]), authoring=t[0] == '1'))])\n\
            \x20   except InvalidDecision as e:\n\
            \x20       out.append([str(e)])\n\
            give(out)";
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let said: Vec<(String,)> = crate::oracle::exchange(&exe, Some(&root), script, &texts);
        assert_eq!(said.len(), texts.len());
        for (t, (want,)) in texts.iter().zip(said) {
            let got = said_of(&t[1..], t.starts_with('1'));
            let want = match pyjson::loads(&want) {
                Some(v) if want.starts_with('{') => v.dumps(),
                _ => want,
            };
            assert_eq!(got, want, "{t}");
        }
    }

    #[test]
    fn local_paths_as_re_finds_them() {
        assert_eq!(local_paths("edit C:\\x\\y.txt."), ["C:\\x\\y.txt"]);
        assert_eq!(local_paths("in /etc/hosts now"), ["/etc/hosts"]);
        assert_eq!(local_paths("docs/rust/M3.md here"), ["docs/rust/M3.md"]);
        assert_eq!(local_paths("read notes.md"), ["notes.md"]);
        assert_eq!(local_paths("a.pyc b.py"), ["b.py"]);
    }
}
