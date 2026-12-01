//! WHAT STAGE DERIVATION ASKS GIT, READ FROM THE REPOSITORY'S FILES (`operational/stage.py`'s
//! `read_ref`, `Git.tip` and `Git.contains`), with no git process and no git installed.
//!
//! - [`tip`]: the sha a branch points at -- `read_ref` exactly (a loose ref in the checkout's git
//!   dir, then the common one, then `packed-refs`), else what `git rev-parse --verify --quiet
//!   <ref>^{commit}` resolves: git's own ref rules (`<ref>`, `refs/<ref>`, `refs/tags/<ref>`,
//!   `refs/heads/<ref>`, `refs/remotes/<ref>`, `refs/remotes/<ref>/HEAD`), symbolic refs
//!   followed, tags peeled to their commit.
//! - [`contains`]: whether a commit is reachable from a tip (`git rev-list <tip>`, or the bit
//!   test of Python's whole-repository graph, which answers the same), commit parents read from
//!   loose objects and packs ([`objects`]).
//!
//! Every answer is git's, word for word where git words a failure. What this reader cannot be
//! sure git would answer the same way (a revision expression, an abbreviated sha, a shallow or
//! grafted history, replace refs, alternates, an object it cannot read, a folder that is no
//! repository but may sit inside one) is [`Answer::Unsure`]: the caller forwards the question
//! to Python, which asks git.

pub mod objects;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use mentis_ops::current_work::items::{GitAsked, GitQuestion};
use mentis_record::pyunicode::isspace;

use objects::{Kind, Miss, Oid, Store, hex, parse_hex, tag_target};

/// What reading repositories has cost this process: ref files read, objects read from a store
/// (loose or packed, a delta's bases included), pack indexes opened, and the time [`Git`]'s
/// questions took.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Counts {
    pub files: u64,
    pub objects: u64,
    pub indexes: u64,
    pub asking_us: u64,
}

static FILES: AtomicU64 = AtomicU64::new(0);
static ASKING_US: AtomicU64 = AtomicU64::new(0);

fn timed<T>(ask: impl FnOnce() -> T) -> T {
    let started = std::time::Instant::now();
    let got = ask();
    ASKING_US.fetch_add(started.elapsed().as_micros() as u64, Ordering::Relaxed);
    got
}

pub fn counts() -> Counts {
    Counts {
        files: FILES.load(Ordering::Relaxed),
        objects: objects::OBJECTS.load(Ordering::Relaxed),
        indexes: objects::INDEXES.load(Ordering::Relaxed),
        asking_us: ASKING_US.load(Ordering::Relaxed),
    }
}

/// What git would answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Answer<T> {
    Is(T),
    /// Git's failure, as `stage._git` words it (the first line of what git printed).
    Why(String),
    /// Not read here: ask git.
    Unsure(String),
}

/// `(this checkout's git dir, the common git dir)` (`stage._git_dirs`).
pub fn dirs(repo: &Path) -> Option<(PathBuf, PathBuf)> {
    let dot = repo.join(".git");
    if dot.is_dir() {
        return Some((dot.clone(), dot));
    }
    let line = read_text(&dot)?;
    let line = strip(&line);
    let rest = line.strip_prefix("gitdir:")?;
    let mut own = PathBuf::from(strip(rest));
    if !own.is_absolute() {
        own = resolve(&repo.join(own));
    }
    let common = match read_text(&own.join("commondir")) {
        Some(c) => resolve(&own.join(strip(&c))),
        None => own.clone(),
    };
    Some((own, common))
}

/// `pathlib.Path.resolve()`, as far as it matters here: the canonical path when it exists, else
/// the path with `.` and `..` folded.
fn resolve(p: &Path) -> PathBuf {
    match std::fs::canonicalize(p) {
        Ok(c) => plain(c),
        Err(_) => {
            let mut out = PathBuf::new();
            for part in p.components() {
                match part {
                    std::path::Component::ParentDir => {
                        out.pop();
                    }
                    std::path::Component::CurDir => {}
                    other => out.push(other),
                }
            }
            out
        }
    }
}

/// Windows' canonical form starts `\\?\`; `pathlib` does not show it.
fn plain(p: PathBuf) -> PathBuf {
    let s = p.to_string_lossy();
    match s.strip_prefix(r"\\?\") {
        Some(rest) if !rest.starts_with("UNC\\") => PathBuf::from(rest),
        _ => p,
    }
}

/// `Path.read_text(encoding="utf-8")`: None where Python raises `OSError`. Text that is not
/// UTF-8 makes Python raise something else; it reads as None here too and only a ref that
/// could not be read follows from it, so the caller is never told less than git would.
fn read_text(p: &Path) -> Option<String> {
    FILES.fetch_add(1, Ordering::Relaxed);
    let bytes = std::fs::read(p).ok()?;
    let text = String::from_utf8(bytes).ok()?;
    // text mode: universal newlines
    Some(text.replace("\r\n", "\n").replace('\r', "\n"))
}

fn strip(s: &str) -> &str {
    s.trim_matches(isspace)
}

fn is_sha(s: &str) -> bool {
    parse_hex(s).is_some()
}

/// `stage.read_ref`: from the ref files only; None when it cannot be read that way.
pub fn read_ref(repo: &Path, r: &str) -> Option<String> {
    if is_sha(r) {
        return Some(r.to_owned());
    }
    let (own, common) = dirs(repo)?;
    let name = if r.starts_with("refs/") {
        r.to_owned()
    } else {
        format!("refs/heads/{r}")
    };
    let mut places = vec![own.clone()];
    if common != own {
        places.push(common.clone());
    }
    for d in places {
        let Some(got) = read_text(&d.join(&name)) else {
            continue;
        };
        let got = strip(&got);
        return is_sha(got).then(|| got.to_owned());
    }
    let packed = read_text(&common.join("packed-refs"))?;
    for line in mentis_ops::current_work::text::splitlines(&packed) {
        if let Some((sha, n)) = line.split_once(' ')
            && strip(n) == name
            && is_sha(sha)
        {
            return Some(sha.to_owned());
        }
    }
    None
}

/// `Git.tip`: where `r` points in `repo`.
pub fn tip(repo: &str, r: &str) -> Answer<String> {
    let path = Path::new(repo);
    if let Some(got) = read_ref(path, r) {
        return Answer::Is(got);
    }
    rev_parse_commit(path, repo, r)
}

/// `git -C <repo>` where the folder is missing: git's own words.
fn no_folder(repo: &str) -> String {
    format!("fatal: cannot change to '{repo}': No such file or directory")
}

/// The repository's git dirs, or what git says when it cannot be asked there.
fn open(path: &Path, repo: &str) -> Result<(PathBuf, PathBuf), Answer<()>> {
    if let Some(d) = dirs(path) {
        return Ok(d);
    }
    if !path.exists() {
        return Err(Answer::Why(no_folder(repo)));
    }
    Err(Answer::Unsure(format!("{repo} holds no .git this reader can follow")))
}

fn unsure<T>(why: impl Into<String>) -> Answer<T> {
    Answer::Unsure(why.into())
}

fn recast<T>(a: Answer<()>) -> Answer<T> {
    match a {
        Answer::Is(()) => unreachable!(),
        Answer::Why(w) => Answer::Why(w),
        Answer::Unsure(w) => Answer::Unsure(w),
    }
}

/// `git rev-parse --verify --quiet <r>^{commit}`, for a plain ref name.
fn rev_parse_commit(path: &Path, repo: &str, r: &str) -> Answer<String> {
    let (own, common) = match open(path, repo) {
        Ok(d) => d,
        Err(a) => return recast(a),
    };
    let plain_name = !r.is_empty()
        && !r.starts_with('-')
        && !r.starts_with('/')
        && !r.ends_with('/')
        && !r.ends_with(".lock")
        && !r.contains("..")
        && !r.contains("//")
        && !r.contains("@{")
        && r != "@"
        && !r
            .chars()
            .any(|c| c.is_control() || " ~^:?*[\\{}".contains(c) || !c.is_ascii());
    // A name of hex digits may be read by git as an abbreviated object name.
    let hexish = r.len() >= 4 && r.chars().all(|c| c.is_ascii_hexdigit());
    if !plain_name || hexish {
        return unsure(format!("{r:?} is not a plain ref name"));
    }
    let refs = Refs { own, common };
    let rules = [
        r.to_owned(),
        format!("refs/{r}"),
        format!("refs/tags/{r}"),
        format!("refs/heads/{r}"),
        format!("refs/remotes/{r}"),
        format!("refs/remotes/{r}/HEAD"),
    ];
    for (i, full) in rules.iter().enumerate() {
        if i == 0 && !full.starts_with("refs/") {
            let root = full.chars().all(|c| c.is_ascii_uppercase() || c == '_');
            if !root {
                // older git also reads `$GIT_DIR/<name>` for any name
                if refs.own.join(full).exists() || refs.common.join(full).exists() {
                    return unsure(format!("{full} sits in the git dir"));
                }
                continue;
            }
        }
        match refs.resolve(full, 0) {
            Answer::Is(Some(oid)) => return peel(&refs.common, oid),
            Answer::Is(None) => continue,
            Answer::Why(w) => return Answer::Why(w),
            Answer::Unsure(w) => return Answer::Unsure(w),
        }
    }
    Answer::Why("git failed".into())
}

/// An object peeled to the commit it names (`^{commit}`).
fn peel(common: &Path, oid: Oid) -> Answer<String> {
    let store = match store(common) {
        Ok(s) => s,
        Err(w) => return Answer::Unsure(w),
    };
    let mut s = store.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(commit) = s.peeled(&oid) {
        return Answer::Is(hex(&commit));
    }
    let mut at = oid;
    for _ in 0..8 {
        match s.read(&at) {
            Ok((Kind::Commit, _)) => {
                s.keep_peeled(oid, at);
                return Answer::Is(hex(&at));
            }
            Ok((Kind::Tag, body)) => match tag_target(&body) {
                Some((next, _)) => at = next,
                None => return unsure("a tag this reader cannot read"),
            },
            Ok(_) => return unsure("a ref to no commit"),
            Err(Miss::Absent) => return unsure("a ref to an object the store does not hold"),
            Err(Miss::Unsure(w)) => return Answer::Unsure(w),
        }
    }
    unsure("a chain of tags")
}

struct Refs {
    own: PathBuf,
    common: PathBuf,
}

impl Refs {
    fn per_worktree(name: &str) -> bool {
        !name.starts_with("refs/")
            || ["refs/bisect/", "refs/worktree/", "refs/rewritten/"]
                .iter()
                .any(|p| name.starts_with(p))
    }

    /// A ref's object: `Is(None)` when no such ref exists (a symbolic ref to nothing included).
    fn resolve(&self, name: &str, depth: usize) -> Answer<Option<Oid>> {
        if depth > 5 {
            return unsure("symbolic refs nested too deep");
        }
        let dir = if Self::per_worktree(name) {
            &self.own
        } else {
            &self.common
        };
        let p = dir.join(name);
        if p.is_file() {
            let Some(text) = read_text(&p) else {
                return unsure(format!("{} cannot be read", p.display()));
            };
            let text = text.trim_end_matches(['\n', ' ', '\t']);
            if let Some(oid) = parse_hex(text) {
                return Answer::Is(Some(oid));
            }
            if let Some(target) = text.strip_prefix("ref:") {
                return self.resolve(target.trim(), depth + 1);
            }
            return unsure(format!("{} holds what this reader does not read", p.display()));
        }
        if Self::per_worktree(name) {
            return Answer::Is(None);
        }
        let Some(packed) = read_text(&self.common.join("packed-refs")) else {
            return Answer::Is(None);
        };
        for line in packed.lines() {
            if line.starts_with('#') || line.starts_with('^') {
                continue;
            }
            if let Some((sha, n)) = line.split_once(' ')
                && n == name
            {
                return match parse_hex(sha) {
                    Some(oid) => Answer::Is(Some(oid)),
                    None => unsure("packed-refs holds what this reader does not read"),
                };
            }
        }
        Answer::Is(None)
    }
}

/// `Git.contains`: whether `commit` is `tip` or one of its ancestors.
pub fn contains(repo: &str, tip: &str, commit: &str) -> Answer<bool> {
    contains_in(&mut HashMap::new(), repo, tip, commit)
}

/// What alters each repository's history, looked at once for a [`Git`].
type Altered = HashMap<PathBuf, Option<String>>;

fn contains_in(altered: &mut Altered, repo: &str, tip: &str, commit: &str) -> Answer<bool> {
    if tip.is_empty() {
        return Answer::Why("no commit to look in".into());
    }
    let Some(from) = parse_hex(tip) else {
        return unsure(format!("{tip:?} is not a full sha"));
    };
    let path = Path::new(repo);
    let (_, common) = match open(path, repo) {
        Ok(d) => d,
        Err(a) => return recast(a),
    };
    if let Some(why) = altered
        .entry(common.clone())
        .or_insert_with(|| history_altered(&common))
    {
        return Answer::Unsure(why.clone());
    }
    let store = match store(&common) {
        Ok(s) => s,
        Err(w) => return Answer::Unsure(w),
    };
    let want = parse_hex(commit);
    let mut s = store.lock().unwrap_or_else(|e| e.into_inner());
    match s.parents(&from) {
        Ok(_) => {}
        Err(Miss::Absent) => return Answer::Why(format!("fatal: bad object {tip}")),
        Err(Miss::Unsure(w)) => return Answer::Unsure(w),
    }
    let Some(want) = want else {
        return Answer::Is(false);
    };
    match s.reaches(from, want) {
        Ok(held) => Answer::Is(held),
        Err((c, Miss::Absent)) => unsure(format!("{} is missing from the store", hex(&c))),
        Err((_, Miss::Unsure(w))) => Answer::Unsure(w),
    }
}

/// What makes git's history differ from the commits' own parents: a shallow clone, grafts,
/// replace refs.
fn history_altered(common: &Path) -> Option<String> {
    if common.join("shallow").exists() {
        return Some("a shallow repository".into());
    }
    if common.join("info").join("grafts").exists() {
        return Some("a repository with grafts".into());
    }
    let replace = common.join("refs").join("replace");
    if std::fs::read_dir(&replace).is_ok_and(|mut d| d.next().is_some()) {
        return Some("a repository with replace refs".into());
    }
    if read_text(&common.join("packed-refs")).is_some_and(|t| t.contains(" refs/replace/")) {
        return Some("a repository with replace refs".into());
    }
    if read_text(&common.join("config")).is_some_and(|t| t.contains("objectformat")) {
        return Some("a repository whose object format this reader does not read".into());
    }
    None
}

/// How many repositories' stores are held at once (`stage.GRAPHS_HELD`).
const STORES_HELD: usize = 8;

type Stores = Mutex<Vec<(PathBuf, Arc<Mutex<Store>>)>>;

fn store(common: &Path) -> Result<Arc<Mutex<Store>>, String> {
    static STORES: OnceLock<Stores> = OnceLock::new();
    let all = STORES.get_or_init(|| Mutex::new(Vec::new()));
    let mut all = all.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(i) = all.iter().position(|(p, _)| p == common) {
        let held = all.remove(i);
        let s = held.1.clone();
        all.push(held);
        return Ok(s);
    }
    let s = Arc::new(Mutex::new(Store::open(&common.join("objects")).map_err(|m| match m {
        Miss::Absent => "no object store".to_owned(),
        Miss::Unsure(w) => w,
    })?));
    all.push((common.to_path_buf(), s.clone()));
    while all.len() > STORES_HELD {
        all.remove(0);
    }
    Ok(s)
}

/// One read's questions (`stage.Git`): each asked once, kept in the order first asked with what
/// was said, so that the same questions can be put again later ([`Git::still`]).
#[derive(Default)]
pub struct Git {
    tips: HashMap<(String, String), Answer<String>>,
    held: HashMap<(String, String, String), Answer<bool>>,
    altered: Altered,
    asked: Vec<GitQuestion>,
}

/// An answer as kept to compare.
fn said<T: std::fmt::Debug>(a: &Answer<T>) -> Box<str> {
    format!("{a:?}").into_boxed_str()
}

impl Git {
    pub fn tip(&mut self, repo: &str, r: &str) -> Answer<String> {
        let key = (repo.to_owned(), r.to_owned());
        if let Some(got) = self.tips.get(&key) {
            return got.clone();
        }
        let got = timed(|| tip(repo, r));
        self.asked.push(GitQuestion::Tip {
            repo: key.0.clone(),
            rev: key.1.clone(),
        });
        self.tips.insert(key, got.clone());
        got
    }

    pub fn contains(&mut self, repo: &str, tip: &str, commit: &str) -> Answer<bool> {
        let key = (repo.to_owned(), tip.to_owned(), commit.to_owned());
        if let Some(got) = self.held.get(&key) {
            return got.clone();
        }
        let got = timed(|| contains_in(&mut self.altered, repo, tip, commit));
        self.asked.push(GitQuestion::Contains {
            repo: key.0.clone(),
            tip: key.1.clone(),
            commit: key.2.clone(),
        });
        self.held.insert(key, got.clone());
        got
    }

    /// Every question asked since the last take, each once, with what was said.
    pub fn take_asked(&mut self) -> Vec<GitAsked> {
        std::mem::take(&mut self.asked)
            .into_iter()
            .filter_map(|question| {
                let said = match &question {
                    GitQuestion::Tip { repo, rev } => {
                        said(self.tips.get(&(repo.clone(), rev.clone()))?)
                    }
                    GitQuestion::Contains { repo, tip, commit } => said(self.held.get(&(
                        repo.clone(),
                        tip.clone(),
                        commit.clone(),
                    ))?),
                };
                Some(GitAsked { question, said })
            })
            .collect()
    }

    /// Whether git answers this question as it did.
    pub fn still(&mut self, asked: &GitAsked) -> bool {
        if asked.said.is_empty() {
            return false;
        }
        let now = match &asked.question {
            GitQuestion::Tip { repo, rev } => said(&self.tip(repo, rev)),
            GitQuestion::Contains { repo, tip, commit } => said(&self.contains(repo, tip, commit)),
        };
        now == asked.said
    }
}
