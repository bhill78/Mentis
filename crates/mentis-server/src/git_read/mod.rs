//! WHAT STAGE DERIVATION ASKS GIT, READ FROM THE REPOSITORY'S FILES (`operational/stage.py`'s
//! `read_ref`, `Git.tip` and `Git.contains`), with no git process and no git installed.
//!
//! - [`tip`]: the sha a branch points at -- `read_ref` exactly (a loose ref in the checkout's git
//!   dir, then the common one, then `packed-refs`), else what `git rev-parse --verify --quiet
//!   <ref>^{commit}` resolves: git's own ref rules (`<ref>`, `refs/<ref>`, `refs/tags/<ref>`,
//!   `refs/heads/<ref>`, `refs/remotes/<ref>`, `refs/remotes/<ref>/HEAD`), symbolic refs
//!   followed, tags peeled to their commit, abbreviated shas, reflogs (`@{N}`), parent/ancestor
//!   expressions (`~N`, `^N`, `^{commit}`, `@`), bare repositories and subdirectories.
//! - [`contains`]: whether a commit is reachable from a tip (`git rev-list <tip>`, or the bit
//!   test of Python's whole-repository graph, which answers the same), commit parents read from
//!   loose objects, packs, and alternates ([`objects`]), honoring `.git/shallow`,
//!   `.git/info/grafts`, and `refs/replace/`.
//!
//! Every answer is git's, word for word where git words a failure.

pub mod objects;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use mentis_ops::current_work::items::{GitAsked, GitQuestion};
use mentis_record::pyunicode::isspace;

use objects::{
    HistoryMods, Kind, Miss, Oid, Store, commit_tree, hex, parse_hex, parse_hex_any, tag_target,
};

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

/// What git answers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Answer<T> {
    Is(T),
    /// Git's failure, as `stage._git` words it (the first line of what git printed).
    Why(String),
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
    let common = common_of(&own);
    Some((own, common))
}

fn common_of(own: &Path) -> PathBuf {
    match read_text(&own.join("commondir")) {
        Some(c) if !strip(&c).is_empty() => resolve(&own.join(strip(&c))),
        _ => own.to_path_buf(),
    }
}

fn is_bare_git_dir(dir: &Path) -> bool {
    dir.join("HEAD").is_file() && dir.join("objects").is_dir() && dir.join("refs").is_dir()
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
    tip_in(&mut HashMap::new(), repo, r)
}

fn tip_in(mods_cache: &mut ModsCache, repo: &str, r: &str) -> Answer<String> {
    let path = Path::new(repo);
    if let Some(got) = read_ref(path, r) {
        return Answer::Is(got);
    }
    rev_parse_commit(mods_cache, path, repo, r)
}

/// `git -C <repo>` where the folder is missing: git's own words.
fn no_folder(repo: &str) -> String {
    format!("fatal: cannot change to '{repo}': No such file or directory")
}

/// `git -C <repo>` where the path is not a directory: git's own words.
fn not_a_dir(repo: &str) -> String {
    #[cfg(windows)]
    {
        format!("fatal: cannot change to '{repo}': Invalid argument")
    }
    #[cfg(not(windows))]
    {
        format!("fatal: cannot change to '{repo}': Not a directory")
    }
}

/// Parse a boolean environment variable the way git's `git_env_bool` / `git_parse_maybe_bool` does.
#[cfg_attr(not(unix), allow(dead_code))]
fn parse_git_env_bool(val: &str) -> bool {
    let v = val.trim();
    if v.is_empty()
        || v.eq_ignore_ascii_case("false")
        || v.eq_ignore_ascii_case("no")
        || v.eq_ignore_ascii_case("off")
    {
        return false;
    }
    if v.eq_ignore_ascii_case("true")
        || v.eq_ignore_ascii_case("yes")
        || v.eq_ignore_ascii_case("on")
    {
        return true;
    }
    v.parse::<i64>().is_ok_and(|n| n != 0)
}

#[cfg(unix)]
fn discovery_across_filesystem() -> bool {
    std::env::var("GIT_DISCOVERY_ACROSS_FILESYSTEM")
        .ok()
        .is_some_and(|v| parse_git_env_bool(&v))
}

/// Discover `(own_git_dir, common_git_dir)` as `git -C <repo>` does: checks `<path>/.git`, bare
/// repository layout, and walks up parent directories (stopping at a filesystem boundary on Unix
/// unless `GIT_DISCOVERY_ACROSS_FILESYSTEM` is set, matching git's `setup.c`).
fn open(path: &Path, repo: &str) -> Result<(PathBuf, PathBuf), String> {
    let meta = match std::fs::metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(no_folder(repo)),
        Err(e) => return Err(format!("fatal: cannot change to '{repo}': {e}")),
    };
    if !meta.is_dir() {
        return Err(not_a_dir(repo));
    }
    let mut cur = resolve(path);
    #[cfg(unix)]
    let start_dev = {
        use std::os::unix::fs::MetadataExt;
        (!discovery_across_filesystem()).then(|| {
            std::fs::metadata(&cur)
                .ok()
                .map(|m| m.dev())
                .unwrap_or_else(|| meta.dev())
        })
    };
    loop {
        let dot = cur.join(".git");
        if dot.is_dir() {
            let common = common_of(&dot);
            return Ok((dot, common));
        }
        if dot.is_file() {
            let Some(text) = read_text(&dot) else {
                let display = dot.to_string_lossy().replace('\\', "/");
                return Err(format!("fatal: invalid gitfile format: {display}"));
            };
            let line = strip(&text);
            let Some(rest) = line.strip_prefix("gitdir:") else {
                let display = dot.to_string_lossy().replace('\\', "/");
                return Err(format!("fatal: invalid gitfile format: {display}"));
            };
            let raw_target = strip(rest);
            let mut own = PathBuf::from(raw_target);
            if !own.is_absolute() {
                own = resolve(&cur.join(&own));
            }
            if !own.is_dir() {
                return Err(format!("fatal: not a git repository: {raw_target}"));
            }
            let common = common_of(&own);
            return Ok((own, common));
        }
        if is_bare_git_dir(&cur) {
            let common = common_of(&cur);
            return Ok((cur, common));
        }
        let Some(parent) = cur.parent() else {
            break;
        };
        if parent == cur {
            break;
        }
        #[cfg(unix)]
        if let Some(dev) = start_dev
            && let Ok(pm) = std::fs::metadata(parent)
        {
            use std::os::unix::fs::MetadataExt;
            if pm.dev() != dev {
                return Err(format!(
                    "fatal: not a git repository (or any parent up to mount point {})",
                    parent.display()
                ));
            }
        }
        cur = parent.to_path_buf();
    }
    Err("fatal: not a git repository (or any of the parent directories): .git".into())
}

/// Reject non-SHA-1 object formats (e.g. `objectformat = sha256`) cleanly.
fn unsupported_format(common: &Path) -> Option<String> {
    let cfg = read_text(&common.join("config"))?;
    for line in cfg.lines() {
        let line = line.split(['#', ';']).next().unwrap_or("").trim();
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        if k.trim().eq_ignore_ascii_case("objectformat") {
            let fmt = v.trim();
            if !fmt.is_empty() && !fmt.eq_ignore_ascii_case("sha1") {
                return Some(format!("unsupported git object format ({fmt})"));
            }
        }
    }
    None
}

/// Per-`Git` cached repository history overrides (`shallow`, `info/grafts`, `refs/replace`,
/// `objects/info/alternates`) and format check.
type ModsCache = HashMap<PathBuf, Result<HistoryMods, String>>;

fn mods_for<'a>(cache: &'a mut ModsCache, common: &Path) -> Result<&'a HistoryMods, String> {
    let entry = cache.entry(common.to_path_buf()).or_insert_with(|| {
        if let Some(why) = unsupported_format(common) {
            return Err(why);
        }
        Ok(read_history_mods(common))
    });
    match entry {
        Ok(m) => Ok(m),
        Err(w) => Err(w.clone()),
    }
}

fn read_history_mods(common: &Path) -> HistoryMods {
    let mut grafts: HashMap<Oid, Vec<Oid>> = HashMap::new();
    if let Some(text) = read_text(&common.join("info").join("grafts")) {
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let mut toks = line.split_ascii_whitespace();
            let Some(first) = toks.next().and_then(parse_hex) else {
                continue;
            };
            let mut parents = Vec::new();
            let mut ok = true;
            for tok in toks {
                match parse_hex(tok) {
                    Some(p) => parents.push(p),
                    None => {
                        ok = false;
                        break;
                    }
                }
            }
            if ok {
                grafts.insert(first, parents);
            }
        }
    }
    if let Some(text) = read_text(&common.join("shallow")) {
        for line in text.lines() {
            let line = line.trim();
            if let Some(oid) = parse_hex(line) {
                grafts.insert(oid, Vec::new());
            }
        }
    }

    let mut replace: HashMap<Oid, Oid> = HashMap::new();
    if let Some(packed) = read_text(&common.join("packed-refs")) {
        for line in packed.lines() {
            if line.starts_with('#') || line.starts_with('^') {
                continue;
            }
            if let Some((sha, name)) = line.split_once(' ')
                && let Some(orig_hex) = name.trim().strip_prefix("refs/replace/")
                && let (Some(orig), Some(repl)) = (parse_hex(orig_hex), parse_hex(sha))
            {
                replace.insert(orig, repl);
            }
        }
    }
    let replace_dir = common.join("refs").join("replace");
    if let Ok(rd) = std::fs::read_dir(&replace_dir) {
        for entry in rd.flatten() {
            let name = entry.file_name();
            let Some(orig_hex) = name.to_str() else {
                continue;
            };
            let Some(orig) = parse_hex(orig_hex) else {
                continue;
            };
            if let Some(text) = read_text(&entry.path())
                && let Some(repl) = parse_hex(strip(&text))
            {
                replace.insert(orig, repl);
            }
        }
    }

    let mut alternates = Vec::new();
    let primary_objects = resolve(&common.join("objects"));
    let mut visited = HashSet::from([primary_objects.clone()]);
    collect_alternates(&primary_objects, 0, &mut visited, &mut alternates);

    HistoryMods {
        grafts,
        replace,
        alternates,
    }
}

fn collect_alternates(
    objects_dir: &Path,
    depth: usize,
    visited: &mut HashSet<PathBuf>,
    out: &mut Vec<PathBuf>,
) {
    if depth >= 5 {
        return;
    }
    let Some(text) = read_text(&objects_dir.join("info").join("alternates")) else {
        return;
    };
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let unquoted = if line.len() >= 2 && line.starts_with('"') && line.ends_with('"') {
            &line[1..line.len() - 1]
        } else {
            line
        };
        let candidate = PathBuf::from(unquoted);
        let resolved = if candidate.is_absolute() {
            resolve(&candidate)
        } else {
            resolve(&objects_dir.join(candidate))
        };
        if resolved.is_dir() && visited.insert(resolved.clone()) {
            out.push(resolved.clone());
            collect_alternates(&resolved, depth + 1, visited, out);
        }
    }
}

enum RevErr {
    NotFound,
    BadObject,
    WrongType {
        expr: String,
        expected: &'static str,
        actual: &'static str,
    },
    Bad(String),
}

/// `git rev-parse --verify --quiet <r>^{commit}`.
fn rev_parse_commit(mods_cache: &mut ModsCache, path: &Path, repo: &str, r: &str) -> Answer<String> {
    let (own, common) = match open(path, repo) {
        Ok(d) => d,
        Err(w) => return Answer::Why(w),
    };
    if r.is_empty() || r.starts_with('-') {
        return Answer::Why("git failed".into());
    }
    let mods = match mods_for(mods_cache, &common) {
        Ok(m) => m.clone(),
        Err(w) => return Answer::Why(w),
    };
    let store = match store(&common, &mods) {
        Ok(s) => s,
        Err(w) => return Answer::Why(w),
    };
    let refs = Refs { own, common };
    let mut s = store.lock().unwrap_or_else(|e| e.into_inner());
    if let Err(w) = s.sync_mods(&mods) {
        return Answer::Why(miss_msg(w));
    }
    let oid = match eval_rev(&refs, &mut s, r) {
        Ok(oid) => oid,
        Err(RevErr::NotFound | RevErr::BadObject) => return Answer::Why("git failed".into()),
        Err(RevErr::WrongType {
            expr,
            expected,
            actual,
        }) => {
            return Answer::Why(format!(
                "error: {expr}: expected {expected} type, but the object dereferences to {actual} type"
            ));
        }
        Err(RevErr::Bad(w)) => return Answer::Why(w),
    };
    let peel_expr = format!("{r}^{{commit}}");
    match peel_to_commit(&mut s, oid, &peel_expr) {
        Ok(commit) => Answer::Is(hex(&commit)),
        Err(RevErr::NotFound | RevErr::BadObject) => Answer::Why("git failed".into()),
        Err(RevErr::WrongType {
            expr,
            expected,
            actual,
        }) => Answer::Why(format!(
            "error: {expr}: expected {expected} type, but the object dereferences to {actual} type"
        )),
        Err(RevErr::Bad(w)) => Answer::Why(w),
    }
}

fn miss_msg(m: Miss) -> String {
    match m {
        Miss::Absent => "git failed".into(),
        Miss::Bad(w) => w,
    }
}

/// Evaluate a git revision expression `<base><suffix>*` to an object ID.
fn eval_rev(refs: &Refs, s: &mut Store, expr: &str) -> Result<Oid, RevErr> {
    if expr.is_empty()
        || expr.contains("..")
        || expr.chars().any(|c| c.is_control() || " ?*[\\:".contains(c))
    {
        return Err(RevErr::NotFound);
    }
    let bytes = expr.as_bytes();
    let mut base_end = bytes.len();
    for i in 0..bytes.len() {
        let b = bytes[i];
        if b == b'~' || b == b'^' || (b == b'@' && bytes.get(i + 1) == Some(&b'{')) {
            base_end = i;
            break;
        }
    }
    let base = &expr[..base_end];
    let mut pos = base_end;

    let mut cur = if expr[pos..].starts_with("@{") {
        let close = expr[pos + 2..].find('}').ok_or(RevErr::NotFound)?;
        let spec = &expr[pos + 2..pos + 2 + close];
        pos += 2 + close + 1;
        let idx: usize = spec.parse().map_err(|_| RevErr::NotFound)?;
        let target_ref = if base.is_empty() || base == "@" {
            "HEAD"
        } else {
            base
        };
        resolve_reflog(refs, s, target_ref, idx)?
    } else if base.is_empty() {
        return Err(RevErr::NotFound);
    } else {
        resolve_base(refs, s, base)?
    };

    while pos < bytes.len() {
        match bytes[pos] {
            b'~' => {
                pos += 1;
                let num_start = pos;
                while pos < bytes.len() && bytes[pos].is_ascii_digit() {
                    pos += 1;
                }
                let n: usize = if pos == num_start {
                    1
                } else {
                    expr[num_start..pos].parse().map_err(|_| RevErr::NotFound)?
                };
                cur = peel_commit_quiet(s, cur)?;
                for _ in 0..n {
                    let ps = match s.parents(&cur) {
                        Ok(ps) => ps,
                        Err(Miss::Absent) => return Err(RevErr::NotFound),
                        Err(Miss::Bad(w)) => return Err(RevErr::Bad(w)),
                    };
                    cur = *ps.first().ok_or(RevErr::NotFound)?;
                }
            }
            b'^' if bytes.get(pos + 1) == Some(&b'{') => {
                let close = expr[pos + 2..].find('}').ok_or(RevErr::NotFound)?;
                let kind_spec = &expr[pos + 2..pos + 2 + close];
                pos += 2 + close + 1;
                let prefix = &expr[..pos];
                cur = match kind_spec {
                    "" => peel_tags_only(s, cur)?,
                    "commit" => peel_to_commit(s, cur, prefix)?,
                    "tree" => peel_to_tree(s, cur, prefix)?,
                    "blob" => peel_to_blob(s, cur, prefix)?,
                    "tag" => peel_to_tag(s, cur, prefix)?,
                    _ => return Err(RevErr::NotFound),
                };
            }
            b'^' => {
                pos += 1;
                let num_start = pos;
                while pos < bytes.len() && bytes[pos].is_ascii_digit() {
                    pos += 1;
                }
                let n: usize = if pos == num_start {
                    1
                } else {
                    expr[num_start..pos].parse().map_err(|_| RevErr::NotFound)?
                };
                cur = peel_commit_quiet(s, cur)?;
                if n > 0 {
                    let ps = match s.parents(&cur) {
                        Ok(ps) => ps,
                        Err(Miss::Absent) => return Err(RevErr::NotFound),
                        Err(Miss::Bad(w)) => return Err(RevErr::Bad(w)),
                    };
                    cur = *ps.get(n - 1).ok_or(RevErr::NotFound)?;
                }
            }
            _ => return Err(RevErr::NotFound),
        }
    }

    Ok(cur)
}

fn resolve_base(refs: &Refs, s: &mut Store, base: &str) -> Result<Oid, RevErr> {
    if base == "@" {
        return match refs.resolve("HEAD", 0) {
            Ok(Some(oid)) => Ok(oid),
            Ok(None) => Err(RevErr::NotFound),
            Err(w) => Err(RevErr::Bad(w)),
        };
    }
    // Check refs first (git's lookup order).
    if let Some(oid) = resolve_ref_rules(refs, base)? {
        return Ok(oid);
    }
    // Full 40-char hex (any case): if absent from store, git reports `bad object`.
    if let Some(oid) = parse_hex_any(base) {
        if s.peeled(&oid).is_some() {
            return Ok(oid);
        }
        return match s.read(&oid) {
            Ok(_) => Ok(oid),
            Err(Miss::Absent) => Err(RevErr::BadObject),
            Err(Miss::Bad(w)) => Err(RevErr::Bad(w)),
        };
    }
    // Abbreviated hex SHA (4..39 hex chars).
    if base.len() >= 4 && base.len() < 40 && base.bytes().all(|b| b.is_ascii_hexdigit()) {
        let lower = base.to_ascii_lowercase();
        let found = s.resolve_prefix(&lower).map_err(|m| match m {
            Miss::Absent => RevErr::NotFound,
            Miss::Bad(w) => RevErr::Bad(w),
        })?;
        if found.len() == 1 {
            return Ok(found[0]);
        }
        if found.len() > 1 {
            // Disambiguate to commits if unique commit exists.
            let mut commits = Vec::new();
            for oid in found {
                if matches!(s.read(&oid), Ok((Kind::Commit, _))) {
                    commits.push(oid);
                }
            }
            if commits.len() == 1 {
                return Ok(commits[0]);
            }
        }
        return Err(RevErr::NotFound);
    }
    Err(RevErr::NotFound)
}

fn ref_rules(name: &str) -> [String; 6] {
    [
        name.to_owned(),
        format!("refs/{name}"),
        format!("refs/tags/{name}"),
        format!("refs/heads/{name}"),
        format!("refs/remotes/{name}"),
        format!("refs/remotes/{name}/HEAD"),
    ]
}

fn valid_ref_fragment(r: &str) -> bool {
    !r.is_empty()
        && !r.starts_with('-')
        && !r.starts_with('/')
        && !r.ends_with('/')
        && !r.ends_with(".lock")
        && !r.contains("..")
        && !r.contains("//")
        && !r.contains('{')
        && !r.contains('}')
}

fn resolve_ref_rules(refs: &Refs, r: &str) -> Result<Option<Oid>, RevErr> {
    if !valid_ref_fragment(r) {
        return Ok(None);
    }
    let rules = ref_rules(r);
    for (i, full) in rules.iter().enumerate() {
        if i == 0 && !full.starts_with("refs/") {
            let root = full.chars().all(|c| c.is_ascii_uppercase() || c == '_');
            if !root && !refs.own.join(full).is_file() && !refs.common.join(full).is_file() {
                continue;
            }
        }
        match refs.resolve(full, 0) {
            Ok(Some(oid)) => return Ok(Some(oid)),
            Ok(None) => continue,
            Err(w) => return Err(RevErr::Bad(w)),
        }
    }
    Ok(None)
}

fn resolve_reflog(refs: &Refs, s: &mut Store, name: &str, index: usize) -> Result<Oid, RevErr> {
    if !valid_ref_fragment(name) {
        return Err(RevErr::NotFound);
    }
    let rules = ref_rules(name);
    for (i, full) in rules.iter().enumerate() {
        if i == 0 && !full.starts_with("refs/") {
            let root = full.chars().all(|c| c.is_ascii_uppercase() || c == '_');
            if !root && !refs.own.join(full).is_file() && !refs.common.join(full).is_file() {
                continue;
            }
        }
        let log_dir = if Refs::per_worktree(full) {
            &refs.own
        } else {
            &refs.common
        };
        let log_path = log_dir.join("logs").join(full);
        if let Some(text) = read_text(&log_path) {
            let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
            if index >= lines.len() {
                return Err(RevErr::NotFound);
            }
            let entry = lines[lines.len() - 1 - index];
            let mut parts = entry.split_ascii_whitespace();
            let _old = parts.next().ok_or(RevErr::NotFound)?;
            let new_hex = parts.next().ok_or(RevErr::NotFound)?;
            let oid = parse_hex(new_hex).ok_or(RevErr::NotFound)?;
            if s.peeled(&oid).is_none() {
                match s.read(&oid) {
                    Ok(_) => {}
                    Err(Miss::Absent) => return Err(RevErr::BadObject),
                    Err(Miss::Bad(w)) => return Err(RevErr::Bad(w)),
                }
            }
            return Ok(oid);
        }
        if index == 0
            && let Ok(Some(oid)) = refs.resolve(full, 0)
        {
            return Ok(oid);
        }
    }
    Err(RevErr::NotFound)
}

/// Peel tags to a commit, recording the peeled result in `s` and reporting git's `WrongType` when
/// the object dereferences to a non-commit.
fn peel_to_commit(s: &mut Store, oid: Oid, expr: &str) -> Result<Oid, RevErr> {
    if let Some(commit) = s.peeled(&oid) {
        return Ok(commit);
    }
    let mut at = oid;
    let mut seen = HashSet::new();
    while seen.insert(at) {
        match s.read(&at) {
            Ok((Kind::Commit, _)) => {
                s.keep_peeled(oid, at);
                return Ok(at);
            }
            Ok((Kind::Tag, body)) => match tag_target(&body) {
                Some((next, _)) => at = next,
                None => return Err(RevErr::Bad("a tag this reader cannot read".into())),
            },
            Ok((other, _)) => {
                return Err(RevErr::WrongType {
                    expr: expr.to_owned(),
                    expected: "commit",
                    actual: other.as_str(),
                });
            }
            Err(Miss::Absent) => return Err(RevErr::BadObject),
            Err(Miss::Bad(w)) => return Err(RevErr::Bad(w)),
        }
    }
    Err(RevErr::NotFound)
}

/// Peel tags to a commit for `~` / `^` navigation (`NotFound` on non-commit).
fn peel_commit_quiet(s: &mut Store, oid: Oid) -> Result<Oid, RevErr> {
    if let Some(commit) = s.peeled(&oid) {
        return Ok(commit);
    }
    let mut at = oid;
    let mut seen = HashSet::new();
    while seen.insert(at) {
        match s.read(&at) {
            Ok((Kind::Commit, _)) => {
                s.keep_peeled(oid, at);
                return Ok(at);
            }
            Ok((Kind::Tag, body)) => match tag_target(&body) {
                Some((next, _)) => at = next,
                None => return Err(RevErr::Bad("a tag this reader cannot read".into())),
            },
            Ok(_) => return Err(RevErr::NotFound),
            Err(Miss::Absent) => return Err(RevErr::BadObject),
            Err(Miss::Bad(w)) => return Err(RevErr::Bad(w)),
        }
    }
    Err(RevErr::NotFound)
}

/// Peel tags until a non-tag object (`^{}`).
fn peel_tags_only(s: &mut Store, oid: Oid) -> Result<Oid, RevErr> {
    let mut at = oid;
    let mut seen = HashSet::new();
    while seen.insert(at) {
        match s.read(&at) {
            Ok((Kind::Tag, body)) => match tag_target(&body) {
                Some((next, _)) => at = next,
                None => return Err(RevErr::Bad("a tag this reader cannot read".into())),
            },
            Ok(_) => return Ok(at),
            Err(Miss::Absent) => return Err(RevErr::BadObject),
            Err(Miss::Bad(w)) => return Err(RevErr::Bad(w)),
        }
    }
    Err(RevErr::NotFound)
}

fn peel_to_tree(s: &mut Store, oid: Oid, expr: &str) -> Result<Oid, RevErr> {
    let mut at = oid;
    let mut seen = HashSet::new();
    while seen.insert(at) {
        match s.read(&at) {
            Ok((Kind::Tree, _)) => return Ok(at),
            Ok((Kind::Commit, body)) => {
                return commit_tree(&body)
                    .ok_or_else(|| RevErr::Bad(format!("{}: an unreadable commit", hex(&at))));
            }
            Ok((Kind::Tag, body)) => match tag_target(&body) {
                Some((next, _)) => at = next,
                None => return Err(RevErr::Bad("a tag this reader cannot read".into())),
            },
            Ok((other, _)) => {
                return Err(RevErr::WrongType {
                    expr: expr.to_owned(),
                    expected: "tree",
                    actual: other.as_str(),
                });
            }
            Err(Miss::Absent) => return Err(RevErr::BadObject),
            Err(Miss::Bad(w)) => return Err(RevErr::Bad(w)),
        }
    }
    Err(RevErr::NotFound)
}

fn peel_to_blob(s: &mut Store, oid: Oid, expr: &str) -> Result<Oid, RevErr> {
    let mut at = oid;
    let mut seen = HashSet::new();
    while seen.insert(at) {
        match s.read(&at) {
            Ok((Kind::Blob, _)) => return Ok(at),
            Ok((Kind::Tag, body)) => match tag_target(&body) {
                Some((next, _)) => at = next,
                None => return Err(RevErr::Bad("a tag this reader cannot read".into())),
            },
            Ok((Kind::Commit | Kind::Tree, _)) => {
                return Err(RevErr::WrongType {
                    expr: expr.to_owned(),
                    expected: "blob",
                    actual: "tree",
                });
            }
            Err(Miss::Absent) => return Err(RevErr::BadObject),
            Err(Miss::Bad(w)) => return Err(RevErr::Bad(w)),
        }
    }
    Err(RevErr::NotFound)
}

fn peel_to_tag(s: &mut Store, oid: Oid, expr: &str) -> Result<Oid, RevErr> {
    match s.read(&oid) {
        Ok((Kind::Tag, _)) => Ok(oid),
        Ok((Kind::Commit | Kind::Tree, _)) => Err(RevErr::WrongType {
            expr: expr.to_owned(),
            expected: "tag",
            actual: "tree",
        }),
        Ok((Kind::Blob, _)) => Err(RevErr::WrongType {
            expr: expr.to_owned(),
            expected: "tag",
            actual: "blob",
        }),
        Err(Miss::Absent) => Err(RevErr::BadObject),
        Err(Miss::Bad(w)) => Err(RevErr::Bad(w)),
    }
}

/// Peel tags for `git rev-list <tip>`: returns `Ok(Some(commit))` for a commit (or tag to commit),
/// `Ok(None)` for a tree or blob (empty rev-list), or an error for missing/corrupt objects.
fn peel_for_rev_list(s: &mut Store, oid: Oid) -> Result<Option<Oid>, Miss> {
    if let Some(commit) = s.peeled(&oid) {
        return Ok(Some(commit));
    }
    let mut at = oid;
    let mut seen = HashSet::new();
    while seen.insert(at) {
        match s.read(&at)? {
            (Kind::Commit, _) => {
                s.keep_peeled(oid, at);
                return Ok(Some(at));
            }
            (Kind::Tag, body) => match tag_target(&body) {
                Some((next, _)) => at = next,
                None => return Err(Miss::Bad("a tag this reader cannot read".into())),
            },
            (Kind::Tree | Kind::Blob, _) => return Ok(None),
        }
    }
    Err(Miss::Bad("a circular chain of tags".into()))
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

    /// A ref's object: `Ok(None)` when no such ref exists (a symbolic ref to nothing included).
    fn resolve(&self, name: &str, depth: usize) -> Result<Option<Oid>, String> {
        if depth > 5 {
            return Err("symbolic refs nested too deep".into());
        }
        let dir = if Self::per_worktree(name) {
            &self.own
        } else {
            &self.common
        };
        let p = dir.join(name);
        if p.is_file() {
            let Some(text) = read_text(&p) else {
                return Err(format!("{} cannot be read", p.display()));
            };
            let text = text.trim_end_matches(['\n', ' ', '\t']);
            if let Some(oid) = parse_hex(text) {
                return Ok(Some(oid));
            }
            if let Some(target) = text.strip_prefix("ref:") {
                return self.resolve(target.trim(), depth + 1);
            }
            return Err(format!("{} holds what this reader does not read", p.display()));
        }
        if Self::per_worktree(name) {
            return Ok(None);
        }
        let Some(packed) = read_text(&self.common.join("packed-refs")) else {
            return Ok(None);
        };
        for line in packed.lines() {
            if line.starts_with('#') || line.starts_with('^') {
                continue;
            }
            if let Some((sha, n)) = line.split_once(' ')
                && n == name
            {
                return match parse_hex(sha) {
                    Some(oid) => Ok(Some(oid)),
                    None => Err("packed-refs holds what this reader does not read".into()),
                };
            }
        }
        Ok(None)
    }
}

/// `Git.contains`: whether `commit` is `tip` or one of its ancestors.
pub fn contains(repo: &str, tip: &str, commit: &str) -> Answer<bool> {
    contains_in(&mut HashMap::new(), repo, tip, commit)
}

fn contains_in(mods_cache: &mut ModsCache, repo: &str, tip: &str, commit: &str) -> Answer<bool> {
    if tip.is_empty() {
        return Answer::Why("no commit to look in".into());
    }
    let path = Path::new(repo);
    let (own, common) = match open(path, repo) {
        Ok(d) => d,
        Err(w) => return Answer::Why(w),
    };
    if tip.starts_with('-') {
        return Answer::Why("usage: git rev-list [<options>] <commit>... [--] [<path>...]".into());
    }
    let mods = match mods_for(mods_cache, &common) {
        Ok(m) => m.clone(),
        Err(w) => return Answer::Why(w),
    };
    let store = match store(&common, &mods) {
        Ok(s) => s,
        Err(w) => return Answer::Why(w),
    };
    let mut s = store.lock().unwrap_or_else(|e| e.into_inner());
    if let Err(w) = s.sync_mods(&mods) {
        return Answer::Why(miss_msg(w));
    }
    let oid = if let Some(oid) = parse_hex_any(tip) {
        oid
    } else {
        let refs = Refs { own, common };
        match eval_rev(&refs, &mut s, tip) {
            Ok(oid) => oid,
            Err(RevErr::BadObject) => return Answer::Why(format!("fatal: bad object {tip}")),
            Err(RevErr::NotFound) => {
                return Answer::Why(format!(
                    "fatal: ambiguous argument '{tip}': unknown revision or path not in the working tree."
                ));
            }
            Err(RevErr::WrongType {
                expr,
                expected,
                actual,
            }) => {
                return Answer::Why(format!(
                    "error: {expr}: expected {expected} type, but the object dereferences to {actual} type"
                ));
            }
            Err(RevErr::Bad(w)) => return Answer::Why(w),
        }
    };
    let from = match peel_for_rev_list(&mut s, oid) {
        Ok(Some(c)) => c,
        Ok(None) => return Answer::Is(false),
        Err(Miss::Absent) => return Answer::Why(format!("fatal: bad object {tip}")),
        Err(Miss::Bad(w)) => return Answer::Why(w),
    };
    let want = parse_hex(commit);
    match s.reaches(from, want) {
        Ok(held) => Answer::Is(held),
        Err((c, Miss::Absent)) => Answer::Why(format!("error: Could not read {}", hex(&c))),
        Err((_, Miss::Bad(w))) => Answer::Why(w),
    }
}

/// How many repositories' stores are held at once (`stage.GRAPHS_HELD`).
const STORES_HELD: usize = 8;

type Stores = Mutex<Vec<(PathBuf, Arc<Mutex<Store>>)>>;

fn store(common: &Path, mods: &HistoryMods) -> Result<Arc<Mutex<Store>>, String> {
    static STORES: OnceLock<Stores> = OnceLock::new();
    let all = STORES.get_or_init(|| Mutex::new(Vec::new()));
    let mut all = all.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(i) = all.iter().position(|(p, _)| p == common) {
        let held = all.remove(i);
        let s = held.1.clone();
        all.push(held);
        return Ok(s);
    }
    let s = Arc::new(Mutex::new(
        Store::open(&common.join("objects"), mods.clone()).map_err(|m| match m {
            Miss::Absent => "no object store".to_owned(),
            Miss::Bad(w) => w,
        })?,
    ));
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
    mods: ModsCache,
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
        let got = timed(|| tip_in(&mut self.mods, repo, r));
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
        let got = timed(|| contains_in(&mut self.mods, repo, tip, commit));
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

#[cfg(test)]
mod tests {
    use super::parse_git_env_bool;

    #[test]
    fn git_env_bool_matches_git_rules() {
        for falsy in ["", "0", "00", "false", "FALSE", "no", "No", "off", "OFF", "  false  "] {
            assert!(!parse_git_env_bool(falsy), "expected false for {falsy:?}");
        }
        for truthy in ["1", "2", "-1", "true", "TRUE", "yes", "Yes", "on", "ON", " 1 "] {
            assert!(parse_git_env_bool(truthy), "expected true for {truthy:?}");
        }
    }
}
