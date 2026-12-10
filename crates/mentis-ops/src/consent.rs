//! `operational.consent.of_run` / `of_request` (M1), as `/api/working` presents it on a run's line:
//! which of the run's operations proceed without asking, read from the record by the request's
//! lineage and the acts each level caused. **A presentation, never the decision**: the permission
//! policy decides on the record at the current position, and nothing here is consulted by it.
//!
//! The lineage, the owner and the acts each request caused are read once by [`crate::asked`] and
//! handed in ([`Kids`]). A workspace's existence is asked of the filesystem exactly as Python asks
//! it, on every OS ([`crate::hostpath`]).

use std::collections::HashMap;

use mentis_record::ReadScope;

use crate::OpError;
use crate::acts::Act;
use crate::asked::{body_of, detail_of, get, has, or_dict, py_eq};
use crate::hostpath::{self, Flavour};
use crate::pyjson::{Py, dict};
use crate::stored::python_says;
use crate::working::{act_by_id, children};

pub const ASK: &str = "ask";
const TASK: &str = "task";
const DENY: &str = "deny";
const ALL: &str = "all";
const MODES: [&str; 4] = [ASK, TASK, DENY, ALL];
const SET: &str = "consent-set";
pub const DEFAULT_CATEGORIES: [&str; 6] = ["read", "edit", "test", "build", "run", "git"];
const OPTIONAL_CATEGORIES: [&str; 4] = ["delete", "git-remote", "network", "install"];

fn label(mode: &str) -> &'static str {
    match mode {
        ASK => "Recorded preference: ask (historical; Mentis does not approve individual runtime commands)",
        TASK => "Recorded preference: task (historical; Mentis does not approve individual runtime commands)",
        DENY => "Recorded preference: deny (historical; Mentis does not approve individual runtime commands)",
        _ => "Recorded preference: all (historical; Mentis does not approve individual runtime commands)",
    }
}

/// The acts each act caused, read once per answer: `_children`, which `_recall` keeps for a reading.
#[derive(Default)]
pub struct Kids(HashMap<String, Vec<Act>>);

impl Kids {
    pub fn of(&mut self, scope: &mut dyn ReadScope, parent: &str) -> Result<&[Act], OpError> {
        if !self.0.contains_key(parent) {
            let found = children(scope, parent)?;
            self.0.insert(parent.to_owned(), found);
        }
        Ok(&self.0[parent])
    }
}

/// `{mode, workspaces, categories}`.
#[derive(Clone, Debug, PartialEq)]
struct Consent {
    mode: &'static str,
    workspaces: Vec<String>,
    categories: Vec<Py>,
}

fn defaults() -> Vec<Py> {
    DEFAULT_CATEGORIES.iter().map(|c| Py::str(*c)).collect()
}

impl Consent {
    fn ask() -> Self {
        Consent {
            mode: ASK,
            workspaces: Vec::new(),
            categories: defaults(),
        }
    }

    fn fields(&self) -> [(&'static str, Py); 3] {
        [
            ("mode", Py::str(self.mode)),
            (
                "workspaces",
                Py::List(
                    self.workspaces
                        .iter()
                        .map(|w| Py::str(w.as_str()))
                        .collect(),
                ),
            ),
            ("categories", Py::List(self.categories.clone())),
        ]
    }
}

fn mode_of(value: &Py) -> Option<&'static str> {
    MODES.into_iter().find(|mode| value.as_str() == Some(*mode))
}

/// `str.strip()`'s whitespace.
fn is_space(c: char) -> bool {
    c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c)
}

/// `str.splitlines()`.
fn splitlines(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut line = String::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                out.push(std::mem::take(&mut line));
            }
            '\n' | '\u{b}' | '\u{c}' | '\u{1c}' | '\u{1d}' | '\u{1e}' | '\u{85}' | '\u{2028}'
            | '\u{2029}' => out.push(std::mem::take(&mut line)),
            _ => line.push(c),
        }
    }
    if !line.is_empty() {
        out.push(line);
    }
    out
}

/// A text character matching an ASCII letter of a pattern, as `re.IGNORECASE` matches it: its
/// case, and the four characters Python folds to one of them.
fn ci(c: char, letter: char) -> bool {
    if c.is_ascii() {
        return c.to_ascii_lowercase() == letter;
    }
    matches!(
        (letter, c),
        ('i', '\u{130}') | ('i', '\u{131}') | ('k', '\u{212a}') | ('s', '\u{17f}')
    )
}

/// One pattern character against one text character: `\u{0}` stands for `[- ]`.
fn char_matches(c: char, pattern: char) -> bool {
    match pattern {
        '\u{0}' => c == '-' || c == ' ',
        p if p.is_ascii_lowercase() => ci(c, p),
        p => c == p,
    }
}

/// Whether `text` (as characters) holds `pattern` at `at`; the characters it took.
fn literal_at(text: &[char], at: usize, pattern: &str) -> Option<usize> {
    let mut n = 0;
    for p in pattern.chars() {
        if !char_matches(*text.get(at + n)?, p) {
            return None;
        }
        n += 1;
    }
    Some(n)
}

/// `\w` of one character, where this can be sure Python's agrees: ASCII exactly, and what isn't a
/// letter or number at all. A non-ASCII letter beside a match is Python's to judge.
fn word(c: Option<&char>) -> Result<bool, OpError> {
    match c {
        None => Ok(false),
        Some(c) if c.is_ascii() => Ok(c.is_ascii_alphanumeric() || *c == '_'),
        Some(c) if !c.is_alphanumeric() => Ok(false),
        Some(_) => Err(python_says("a non-ASCII letter beside research words")),
    }
}

/// `RESEARCH_ASKED`'s alternatives, each spelled out in the order Python's backtracking tries them.
const RESEARCH: &[&str] = &[
    "researching",
    "research",
    "cite",
    "citations",
    "citation",
    "search the web",
    "search the internet",
    "search the online",
    "search web",
    "search internet",
    "search online",
    "web search",
    "web research",
    "look it up online",
    "look this up online",
    "look them up online",
    "look that up online",
    "look up online",
    "browse the web",
    "your sources",
    "the sources",
    "with sources",
    "cite sources",
    "list sources",
    "include sources",
    "give me sources",
    "and sources",
    "their sources",
    "latest",
    "up\u{0}to\u{0}date",
    "current prices",
    "current price",
    "current information",
    "current news",
    "current reviews",
    "current review",
    "current models",
    "current model",
];

/// `RESEARCH_ASKED.search(words)`: the words that matched, the leftmost and first that does.
pub fn research_asked(words: &str) -> Result<Option<String>, OpError> {
    research_asked_with(words, false)
}

/// [`research_asked`], reading a non-ASCII letter beside a match by Rust's `is_alphanumeric`
/// instead of forwarding: for the test that checks that reading against Python's, which is kept
/// forwarding until it agrees (`tests/windows_paths.rs`).
pub fn research_asked_as_built(words: &str) -> Option<String> {
    research_asked_with(words, true).expect("as built, nothing forwards")
}

fn research_asked_with(words: &str, as_built: bool) -> Result<Option<String>, OpError> {
    let text: Vec<char> = words.chars().collect();
    for at in 0..text.len() {
        for pattern in RESEARCH {
            let Some(n) = literal_at(&text, at, pattern) else {
                continue;
            };
            // every alternative begins and ends with a letter: `\b` is a non-word on the outside
            let before = if at == 0 { None } else { text.get(at - 1) };
            let word = |c: Option<&char>| match c {
                Some(c) if as_built && !c.is_ascii() => Ok(c.is_alphanumeric()),
                c => word(c),
            };
            if word(before)? || word(text.get(at + n))? {
                continue;
            }
            return Ok(Some(text[at..at + n].iter().collect()));
        }
    }
    Ok(None)
}

/// A whole string against a pattern of letters and punctuation, as `re.I` matches it.
fn eq_ci(text: &[char], pattern: &str) -> bool {
    text.len() == pattern.chars().count() && literal_at(text, 0, pattern).is_some()
}

fn ends_ci(text: &[char], pattern: &str) -> bool {
    let n = pattern.chars().count();
    text.len() >= n && literal_at(text, text.len() - n, pattern).is_some()
}

fn starts_ci(text: &[char], pattern: &str) -> bool {
    literal_at(text, 0, pattern).is_some()
}

/// `_SECRET_NAMES` of a path's last component, without the one newline `$` lets end it.
fn secret_name(name: &[char]) -> bool {
    eq_ci(name, ".env")
        || starts_ci(name, ".env.")
        || eq_ci(name, "auth.json")
        || eq_ci(name, "credentials")
        || starts_ci(name, "credentials.")
        || ["rsa", "ed25519", "ecdsa", "dsa"]
            .iter()
            .any(|key| eq_ci(name, &format!("id_{key}")) || eq_ci(name, &format!("id_{key}.pub")))
        || [".pem", ".pfx", ".key"]
            .iter()
            .any(|end| ends_ci(name, end))
}

/// `operations.is_protected(path, [])`: a name that holds secrets.
pub fn is_secret(path: &str) -> bool {
    let last: Vec<char> = path
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or_default()
        .chars()
        .collect();
    secret_name(&last) || (last.last() == Some(&'\n') && secret_name(&last[..last.len() - 1]))
}

/// What `consent_value` says: a consent, the default, or `ValueError`.
enum Said {
    Valid(Option<Consent>),
    /// `ValueError`, in Python's words.
    Invalid(String),
}

/// `consent._workspaces(raw, roots=[])`.
fn workspaces(
    flavour: Flavour,
    raw: &Py,
    owner_roots: bool,
) -> Result<Result<Vec<String>, String>, OpError> {
    let items: Vec<Py> = match raw {
        Py::None => return Ok(Ok(Vec::new())),
        Py::Str(text) if text.is_empty() => return Ok(Ok(Vec::new())),
        Py::Str(text) => splitlines(&text.replace(';', "\n"))
            .into_iter()
            .map(Py::Str)
            .collect(),
        Py::List(items) => items.clone(),
        _ => {
            return Ok(Err(
                "consent workspaces is a list of absolute directories".to_owned()
            ));
        }
    };
    let roots = if owner_roots {
        protected_roots(flavour)?
    } else {
        Vec::new()
    };
    let mut out: Vec<String> = Vec::new();
    for item in items {
        let Py::Str(p) = item else { continue };
        let stripped = p.trim_matches(is_space);
        if stripped.is_empty() {
            continue;
        }
        let p = flavour.normpath(stripped.trim_matches('"'));
        if !flavour.isabs(&p) || !hostpath::isdir(&p) {
            return Ok(Err(format!(
                "a workspace is an existing absolute directory: {}",
                crate::governance::records::repr_of(&Py::str(p.as_str()))
            )));
        }
        let mut held = is_secret(&p);
        for root in &roots {
            held = held || hostpath::inside(flavour, &p, root)? || hostpath::inside(flavour, root, &p)?;
        }
        if held {
            return Ok(Err(format!(
                "{} holds a Brain, MARS's data or credentials, so it cannot be a workspace",
                crate::governance::records::repr_of(&Py::str(p.as_str()))
            )));
        }
        let (_, rest) = flavour.splitdrive(&p);
        let whole = rest.is_empty() || rest == "/" || rest == flavour.sep().to_string();
        if whole {
            return Ok(Err(not_a_workspace(&p)));
        }
        if flavour == Flavour::Nt && hostpath::WINDOWS_UNVERIFIED_FORWARD && !p.is_ascii() {
            return Err(python_says(
                "a non-ASCII Windows workspace, whose case LCMapStringEx folds (not verified)",
            ));
        }
        if flavour.normcase(&p) == hostpath::home(flavour)? {
            return Ok(Err(not_a_workspace(&p)));
        }
        if !out.contains(&p) {
            out.push(p);
        }
    }
    Ok(Ok(out))
}

fn not_a_workspace(p: &str) -> String {
    format!(
        "{} is a whole drive or the home directory, not a workspace",
        crate::governance::records::repr_of(&Py::str(p))
    )
}

/// `consent_value(raw, roots=[])` (`owner_roots` false) or `consent_value(raw)` (true: the
/// workspaces are also refused where they hold or lie in a protected root).
fn consent_value(flavour: Flavour, raw: &Py, owner_roots: bool) -> Result<Said, OpError> {
    let repr = crate::governance::records::repr_of;
    let raw = match raw {
        Py::None => return Ok(Said::Valid(None)),
        Py::Str(mode) if mode == ASK => return Ok(Said::Valid(None)),
        Py::Str(mode) => dict([("mode", Py::str(mode.as_str()))]),
        Py::Dict(_) => raw.clone(),
        _ => {
            return Ok(Said::Invalid(
                "consent is {\"mode\": \"ask\"|\"task\"|\"deny\"|\"all\", \"workspaces\": [...], \"categories\": [...]}"
                    .to_owned(),
            ));
        }
    };
    let mode = match raw.get("mode") {
        None => TASK,
        Some(said) => match mode_of(said) {
            Some(mode) => mode,
            None => {
                return Ok(Said::Invalid(format!(
                    "consent mode is \"ask\", \"task\", \"deny\" or \"all\", not {}",
                    repr(said)
                )));
            }
        },
    };
    let workspaces = match workspaces(flavour, get(&raw, "workspaces"), owner_roots)? {
        Ok(workspaces) => workspaces,
        Err(said) => return Ok(Said::Invalid(said)),
    };
    let categories = match get(&raw, "categories") {
        Py::None => defaults(),
        Py::List(cats) => {
            if !cats.iter().all(|cat| matches!(cat, Py::Str(_))) {
                return Ok(Said::Invalid("consent categories is a list of names".to_owned()));
            }
            let bad: Vec<Py> = cats
                .iter()
                .filter(|cat| {
                    let name = cat.as_str().unwrap_or_default();
                    !DEFAULT_CATEGORIES.contains(&name) && !OPTIONAL_CATEGORIES.contains(&name)
                })
                .cloned()
                .collect();
            if !bad.is_empty() {
                let all: Vec<&str> = DEFAULT_CATEGORIES
                    .iter()
                    .chain(OPTIONAL_CATEGORIES.iter())
                    .copied()
                    .collect();
                return Ok(Said::Invalid(format!(
                    "unknown consent categories {}; they are {}",
                    repr(&Py::List(bad)),
                    all.join(", ")
                )));
            }
            let mut out: Vec<Py> = Vec::new();
            for cat in cats {
                if !out.contains(cat) {
                    out.push(cat.clone());
                }
            }
            out
        }
        _ => {
            return Ok(Said::Invalid("consent categories is a list of names".to_owned()));
        }
    };
    if mode == ASK && workspaces.is_empty() && categories == defaults() {
        return Ok(Said::Valid(None));
    }
    Ok(Said::Valid(Some(Consent {
        mode,
        workspaces,
        categories,
    })))
}

/// What the owner's consent is as a run's route records it, `consent_value(raw)` with the
/// protected roots: the fields, `None` for the default (nothing is stored), or the `ValueError`.
pub fn owner_value(raw: &Py) -> Result<Result<Option<Py>, String>, OpError> {
    Ok(match consent_value(hostpath::host(), raw, true)? {
        Said::Valid(None) => Ok(None),
        Said::Valid(Some(said)) => Ok(Some(dict(said.fields()))),
        Said::Invalid(why) => Err(why),
    })
}

/// `operations.protected_roots()`: Brains, MARS's data and credential stores, as named.
fn protected_roots(flavour: Flavour) -> Result<Vec<String>, OpError> {
    let named = |name: &str| std::env::var(name).ok().filter(|v| !v.is_empty());
    let home = match flavour {
        Flavour::Posix => named("HOME"),
        Flavour::Nt => named("USERPROFILE"),
    }
    .ok_or_else(|| python_says("no home directory to read"))?;
    let sep = flavour.sep();
    let join = |base: &str, tail: &str| format!("{}{sep}{tail}", base.trim_end_matches(sep));
    let local = named("LOCALAPPDATA").unwrap_or_else(|| join(&join(&home, "AppData"), "Local"));
    let mut roots = vec![join(&local, "Mentis"), join(&local, "mars")];
    roots.extend(named("MARS_DATA_DIR"));
    roots.extend(
        [
            ".ssh",
            ".codex",
            ".claude",
            ".gemini",
            ".kimi",
            ".aws",
            ".azure",
            ".gnupg",
            ".docker",
            ".kube",
            ".config\\gh",
            ".config/gh",
            ".git-credentials",
            ".npmrc",
            ".pypirc",
            ".netrc",
            "_netrc",
            ".mentis-ambient-backup",
        ]
        .iter()
        .map(|name| join(&home, name)),
    );
    if let Some(extra) = named("MENTIS_PROTECTED_PATHS") {
        let between = match flavour {
            Flavour::Posix => ':',
            Flavour::Nt => ';',
        };
        roots.extend(
            extra
                .split(between)
                .filter(|p| !p.is_empty())
                .map(str::to_owned),
        );
    }
    Ok(roots)
}

/// What a request records for the consent its author states (`posting`: `consent_value(raw)`,
/// `{"mode": "ask"}` said and kept for the default). `None` where Python words a refusal: an
/// unknown mode or category, or a workspace that isn't an existing directory a task may have.
pub fn stated(raw: &Py) -> Result<Option<Py>, OpError> {
    let flavour = hostpath::host();
    let said = match consent_value(flavour, raw, false)? {
        Said::Invalid(_) => return Ok(None),
        Said::Valid(None) => return Ok(Some(dict([("mode", Py::str(ASK))]))),
        Said::Valid(Some(said)) => said,
    };
    if !said.workspaces.is_empty() {
        let roots = protected_roots(flavour)?;
        for workspace in &said.workspaces {
            for root in &roots {
                if hostpath::inside(flavour, workspace, root)?
                    || hostpath::inside(flavour, root, workspace)?
                {
                    return Ok(None);
                }
            }
        }
    }
    Ok(Some(dict(said.fields())))
}

/// `said or {"mode": "ask"}`, of a consent the owner handed on.
fn handed(flavour: Flavour, raw: &Py) -> Result<Consent, OpError> {
    Ok(match consent_value(flavour, raw, false)? {
        Said::Valid(Some(said)) => said,
        _ => Consent::ask(),
    })
}

/// `_narrow(outer, inner)`.
fn narrow(flavour: Flavour, outer: &Consent, inner: &Consent) -> Result<Consent, OpError> {
    let rank = |mode: &str| match mode {
        DENY => 0,
        ASK => 1,
        TASK => 2,
        _ => 3,
    };
    let mode = if rank(inner.mode) < rank(outer.mode) {
        inner.mode
    } else {
        outer.mode
    };
    let mut ws = Vec::new();
    for w in &inner.workspaces {
        let mut within = false;
        for o in &outer.workspaces {
            if hostpath::inside(flavour, w, o)? {
                within = true;
                break;
            }
        }
        if within {
            ws.push(w.clone());
        }
    }
    if ws.is_empty() {
        ws = outer.workspaces.clone();
    }
    let inner_cats = if inner.categories.is_empty() {
        defaults()
    } else {
        inner.categories.clone()
    };
    let categories = inner_cats
        .into_iter()
        .filter(|c| outer.categories.iter().any(|o| py_eq(c, o)))
        .collect();
    Ok(Consent {
        mode,
        workspaces: ws,
        categories,
    })
}

/// A consent as a change left it (`last.get(...)` with its defaults); not validated, so what can't
/// be read as one is Python's.
fn changed_to(value: &Py) -> Result<Consent, OpError> {
    let last = or_dict(value)?;
    let mode = match last.get("mode") {
        None => ASK,
        Some(said) => mode_of(said).ok_or_else(|| python_says("a consent mode that isn't one"))?,
    };
    let workspaces = match get(last, "workspaces") {
        v if !v.truthy() => Vec::new(),
        Py::List(items) => items
            .iter()
            .map(|w| {
                w.as_str()
                    .map(str::to_owned)
                    .ok_or_else(|| python_says("a workspace that isn't text"))
            })
            .collect::<Result<_, _>>()?,
        _ => return Err(python_says("workspaces that aren't a list")),
    };
    let categories = match get(last, "categories") {
        v if !v.truthy() => defaults(),
        Py::List(items) => items.clone(),
        _ => return Err(python_says("categories that aren't a list")),
    };
    Ok(Consent {
        mode,
        workspaces,
        categories,
    })
}

/// The owner's `consent-set` acts of one scope among `acts`, in write order (`_owner_sets`).
fn owner_sets<'a>(
    acts: &'a [Act],
    owner: &str,
    scope: &str,
) -> Result<Vec<(&'a Act, Py)>, OpError> {
    let mut out = Vec::new();
    for act in acts {
        if !act.is(SET) || act.actor.as_deref() != Some(owner) {
            continue;
        }
        let detail = detail_of(act)?;
        let d = or_dict(&detail)?;
        let said = get(d, "scope");
        let said = if said.truthy() {
            said.clone()
        } else {
            Py::str(TASK)
        };
        if py_eq(&said, &Py::str(scope)) {
            out.push((act, d.clone()));
        }
    }
    Ok(out)
}

/// One change of a request's consent, in write order: the owner's own (as recorded) or one they
/// handed on (as `consent_value` read it).
enum Change {
    Set(Py),
    Handed(Consent),
}

/// `_declared(cv, act)`: the repository a request declared, where it is an existing directory.
fn declared(flavour: Flavour, detail: &Py) -> Result<Option<String>, OpError> {
    let decl = get(detail, "repository");
    let at = match decl {
        Py::Str(_) => decl,
        Py::Dict(_) => get(decl, "path"),
        _ => return Ok(None),
    };
    match at {
        v if !v.truthy() => Ok(None),
        Py::Str(at) => Ok((flavour.isabs(at) && hostpath::isdir(at)).then(|| flavour.normpath(at))),
        _ => Err(python_says("a repository path that isn't text")),
    }
}

/// `_words_of(cv, level)`: the words of the post a request was asked on.
fn words_of(scope: &mut dyn ReadScope, level: &Act) -> Result<String, OpError> {
    let Some(turn) = level.turn.as_deref().filter(|turn| !turn.is_empty()) else {
        return Ok(String::new());
    };
    let Some(body) = body_of(scope, turn)? else {
        return Ok(String::new());
    };
    let parts = get(or_dict(&body)?, "parts");
    let parts: &[Py] = match parts {
        Py::List(items) => items,
        v if !v.truthy() => &[],
        Py::Str(_) | Py::Dict(_) => &[],
        _ => return Err(python_says("parts that aren't a list")),
    };
    let mut words = Vec::new();
    for part in parts.iter().filter(|part| part.is_dict()) {
        match get(part, "text") {
            Py::Str(text) => words.push(text.clone()),
            v if !v.truthy() => words.push(String::new()),
            _ => return Err(python_says("a part's text that isn't text")),
        }
    }
    Ok(words.join(" "))
}

/// `research_of(cv, expectation)` over the lineage (origin last).
fn research_of(
    scope: &mut dyn ReadScope,
    kids: &mut Kids,
    lineage: &[Act],
    owner: Option<&str>,
) -> Result<Py, OpError> {
    let mut out = dict([
        ("authorized", Py::Bool(false)),
        ("because", Py::None),
        ("source", Py::None),
        ("at", Py::None),
    ]);
    for level in lineage.iter().rev() {
        let changed = match owner {
            Some(owner) => owner_sets(kids.of(scope, &level.id)?, owner, TASK)?
                .into_iter()
                .filter(|(_, d)| has(d, "research"))
                .map(|(_, d)| d)
                .collect(),
            None => Vec::new(),
        };
        if let Some(last) = changed.last() {
            let on = get(last, "research").truthy();
            out = dict([
                ("authorized", Py::Bool(on)),
                (
                    "because",
                    if on {
                        Py::str("you changed it")
                    } else {
                        Py::None
                    },
                ),
                ("source", Py::str("owner-changed")),
                ("at", Py::str(level.id.as_str())),
            ]);
        } else if matches!(get(&out, "source"), Py::None)
            && owner.is_some()
            && level.actor.as_deref() == owner
            && let Some(asked) = research_asked(&words_of(scope, level)?)?
        {
            out = dict([
                ("authorized", Py::Bool(true)),
                ("because", Py::Str(asked)),
                ("source", Py::str("request")),
                ("at", Py::str(level.id.as_str())),
            ]);
        }
    }
    Ok(out)
}

fn label_of(mode: &str, research: &Py) -> String {
    let mut out = label(mode).to_owned();
    if get(research, "authorized").truthy() {
        out.push_str("; public web research for this task proceeds");
    }
    out
}

/// `of_request(cv, expectation)` over its lineage (origin last).
fn of_request(
    scope: &mut dyn ReadScope,
    kids: &mut Kids,
    lineage: &[Act],
    owner: Option<&str>,
    flavour: Flavour,
) -> Result<(Consent, &'static str, Option<String>, Py), OpError> {
    let mut eff: Option<Consent> = None;
    let mut source = "none";
    let mut granted_at: Option<String> = None;
    for level in lineage.iter().rev() {
        let detail = detail_of(level)?;
        let detail = or_dict(&detail)?.clone();
        let raw = get(&detail, "consent");
        let mut here = match raw {
            Py::None => None,
            raw => match consent_value(flavour, raw, false)? {
                Said::Valid(said) => said,
                Said::Invalid(_) => None,
            },
        };
        if here.is_none() && !matches!(raw, Py::None) && eff.is_some() {
            let asks = raw.as_str() == Some(ASK)
                || (raw.is_dict() && py_eq(get(raw, "mode"), &Py::str(ASK)));
            if asks {
                here = Some(Consent::ask());
            }
        }
        let mut changed: Vec<Change> = Vec::new();
        if let Some(owner) = owner {
            let acts = kids.of(scope, &level.id)?.to_vec();
            for act in &acts {
                if act.is(SET) && act.actor.as_deref() == Some(owner) {
                    let sets = owner_sets(std::slice::from_ref(act), owner, TASK)?;
                    if let Some((_, d)) = sets.first()
                        && has(d, "consent")
                    {
                        changed.push(Change::Set(get(d, "consent").clone()));
                    }
                } else if act.is("expectation-recorded") && act.actor.as_deref() == Some(owner) {
                    let cd = detail_of(act)?;
                    let said = get(or_dict(&cd)?, "consent");
                    if !matches!(said, Py::None) {
                        changed.push(Change::Handed(handed(flavour, said)?));
                    }
                } else if act.is("follow-up-attached") {
                    let ad = detail_of(act)?;
                    let req = match get(or_dict(&ad)?, "request") {
                        Py::Str(id) if !id.is_empty() => act_by_id(scope, id)?,
                        v if !v.truthy() => None,
                        _ => return Err(python_says("a follow-up's request that isn't text")),
                    };
                    let Some(req) = req.filter(|req| req.actor.as_deref() == Some(owner)) else {
                        continue;
                    };
                    let rd = detail_of(&req)?;
                    let said = get(or_dict(&rd)?, "consent");
                    if !matches!(said, Py::None) {
                        changed.push(Change::Handed(handed(flavour, said)?));
                    }
                }
            }
        }
        // no change is recorded as a narrowing (`narrows`), so every change replaces
        if let Some(last) = changed.last() {
            eff = Some(match last {
                Change::Set(value) => changed_to(value)?,
                // `list(last.get("categories") or DEFAULT_CATEGORIES)`
                Change::Handed(said) => Consent {
                    categories: if said.categories.is_empty() {
                        defaults()
                    } else {
                        said.categories.clone()
                    },
                    ..said.clone()
                },
            });
            source = "owner-changed";
            granted_at = Some(level.id.clone());
        } else if let Some(here) = here
            .as_ref()
            .filter(|_| owner.is_some() && level.actor.as_deref() == owner)
        {
            eff = Some(here.clone());
            source = "request";
            granted_at = Some(level.id.clone());
        } else if let (Some(here), Some(outer)) = (&here, &eff) {
            eff = Some(narrow(flavour, outer, here)?);
            source = "narrowed";
        } else if eff.is_some() {
            source = "inherited";
        }
        if let Some(eff) = eff.as_mut()
            && granted_at.as_deref() == Some(level.id.as_str())
            && let Some(repo) = declared(flavour, &detail)?
            && !eff.workspaces.contains(&repo)
        {
            eff.workspaces.push(repo);
        }
    }
    let research = research_of(scope, kids, lineage, owner)?;
    Ok(match eff {
        Some(eff) => (eff, source, granted_at, research),
        None => (Consent::ask(), "none", None, research),
    })
}

/// `of_request(cv, expectation)` as Python answers it, over its lineage (origin last).
pub(crate) fn of_request_dict(
    scope: &mut dyn ReadScope,
    kids: &mut Kids,
    lineage: &[Act],
    owner: Option<&str>,
) -> Result<Py, OpError> {
    let (got, source, granted_at, research) =
        of_request(scope, kids, lineage, owner, hostpath::host())?;
    let [mode, workspaces, categories] = got.fields();
    Ok(dict([
        mode,
        workspaces,
        categories,
        ("source", Py::str(source)),
        ("granted_at", Py::opt_str(granted_at.as_deref())),
        ("label", Py::Str(label_of(got.mode, &research))),
        ("research", research),
    ]))
}

/// `of_run(cv, run)`: the consent in force for one run, as `asked_with` presents it. `lineage` is
/// its request's (origin last).
pub fn of_run(
    scope: &mut dyn ReadScope,
    kids: &mut Kids,
    start: &Act,
    lineage: &[Act],
    owner: Option<&str>,
) -> Result<Py, OpError> {
    let flavour = hostpath::host();
    let sd = detail_of(start)?;
    let workspace = get(or_dict(&sd)?, "workspace").clone();
    let (got, source, granted_at, research) = of_request(scope, kids, lineage, owner, flavour)?;
    let mut ws = got.workspaces.clone();
    match &workspace {
        w if !w.truthy() => {}
        Py::Str(w) => {
            // `got["granted_at"] == exp`, of the start's own `caused_by`
            let mut counts =
                granted_at.as_deref() == start.caused_by.as_deref() || source == "none";
            if !counts {
                for held in &ws {
                    if hostpath::inside(flavour, w, held)? {
                        counts = true;
                        break;
                    }
                }
            }
            if counts && !ws.contains(w) {
                ws.insert(0, w.clone());
            }
        }
        _ => return Err(python_says("a run's workspace that isn't text")),
    }
    let mut tools: Vec<Py> = Vec::new();
    let acts = kids.of(scope, &start.id)?.to_vec();
    if let Some(owner) = owner {
        for (_, d) in owner_sets(&acts, owner, "run")? {
            let list = |name: &str| -> Result<Vec<Py>, OpError> {
                match get(&d, name) {
                    v if !v.truthy() => Ok(Vec::new()),
                    Py::List(items) => Ok(items.clone()),
                    _ => Err(python_says("tools that aren't a list")),
                }
            };
            for t in list("allow_tools")? {
                if !tools.iter().any(|held| py_eq(held, &t)) {
                    tools.push(t);
                }
            }
            for t in list("revoke_tools")? {
                if let Some(at) = tools.iter().position(|held| py_eq(held, &t)) {
                    tools.remove(at);
                }
            }
        }
    }
    let end = acts
        .iter()
        .find(|act| crate::working_views::RUN_ENDS.iter().any(|end| act.is(end)));
    let applied = match end {
        Some(end) => {
            let ed = detail_of(end)?;
            let evidence = get(or_dict(&ed)?, "runtime_evidence");
            get(or_dict(evidence)?, "consent_applied").clone()
        }
        None => Py::None,
    };
    let [mode, _, categories] = got.fields();
    Ok(dict([
        mode,
        (
            "workspaces",
            Py::List(ws.into_iter().map(Py::Str).collect()),
        ),
        categories,
        ("source", Py::str(source)),
        ("granted_at", Py::opt_str(granted_at.as_deref())),
        ("label", Py::Str(label_of(got.mode, &research))),
        ("research", research),
        ("tools", Py::List(tools)),
        ("run", Py::str(start.id.as_str())),
        ("applied", applied),
    ]))
}
