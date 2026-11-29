//! `os.path` as the host's Python answers it, for what consent reads of paths (`operations.inside`,
//! `consent._workspaces`, `consent._declared`): `posixpath` (Python 3.13) on Unix, `ntpath` (Python
//! 3.12, the host's) on Windows. The filesystem is asked the same questions Python asks it (`isdir`
//! is a `stat`, `realpath` an `lstat` and `readlink` a component on Unix, the final path name on
//! Windows), so a workspace that exists for one exists for the other.
//!
//! Both flavours compile everywhere; [`host`] picks one. The string functions of each are held to
//! Python's own module by `tests/consent_paths.rs` on any OS (`ntpath` imports on Linux too).
//!
//! **A relative path is Python's.** Python resolves it against its own working directory, which
//! is not this process's: [`inside`] says so rather than guess.

use crate::OpError;
use crate::stored::python_says;

/// Which `os.path` this is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Flavour {
    Posix,
    Nt,
}

/// The host's.
pub fn host() -> Flavour {
    if cfg!(windows) {
        Flavour::Nt
    } else {
        Flavour::Posix
    }
}

impl Flavour {
    pub fn sep(self) -> char {
        match self {
            Flavour::Posix => '/',
            Flavour::Nt => '\\',
        }
    }

    /// `os.path.splitroot(p)`.
    pub fn splitroot(self, p: &str) -> (String, String, String) {
        match self {
            Flavour::Posix => posix_splitroot(p),
            Flavour::Nt => nt_splitroot(p),
        }
    }

    /// `os.path.splitdrive(p)`.
    pub fn splitdrive(self, p: &str) -> (String, String) {
        let (drive, root, tail) = self.splitroot(p);
        (drive, root + &tail)
    }

    /// `os.path.normpath(p)`.
    pub fn normpath(self, p: &str) -> String {
        match self {
            Flavour::Posix => posix_normpath(p),
            Flavour::Nt => nt_normpath(p),
        }
    }

    /// `os.path.isabs(p)`.
    pub fn isabs(self, p: &str) -> bool {
        match self {
            Flavour::Posix => p.starts_with('/'),
            Flavour::Nt => {
                let head: String = p
                    .chars()
                    .take(3)
                    .map(|c| if c == '/' { '\\' } else { c })
                    .collect();
                head.starts_with('\\')
                    || head.chars().skip(1).collect::<String>().starts_with(":\\")
            }
        }
    }

    /// `os.path.normcase(p)`.
    pub fn normcase(self, p: &str) -> String {
        match self {
            Flavour::Posix => p.to_owned(),
            // `LCMapStringEx(LOCALE_NAME_INVARIANT, LCMAP_LOWERCASE)`: one character for one
            Flavour::Nt => p
                .chars()
                .map(|c| {
                    let c = if c == '/' { '\\' } else { c };
                    let mut lower = c.to_lowercase();
                    match (lower.next(), lower.next()) {
                        (Some(one), None) => one,
                        _ => c,
                    }
                })
                .collect(),
        }
    }

    /// `os.path.commonpath([a, b])`, or `None` where it raises `ValueError`.
    pub fn commonpath(self, a: &str, b: &str) -> Option<String> {
        match self {
            Flavour::Posix => {
                if a.starts_with('/') != b.starts_with('/') {
                    return None;
                }
                let parts = |p: &str| -> Vec<String> {
                    p.split('/')
                        .filter(|c| !c.is_empty() && *c != ".")
                        .map(str::to_owned)
                        .collect()
                };
                let common = common_prefix(&parts(a), &parts(b));
                let prefix = if a.starts_with('/') { "/" } else { "" };
                Some(format!("{prefix}{}", common.join("/")))
            }
            Flavour::Nt => {
                let lowered = |p: &str| nt_splitroot(&p.replace('/', "\\").to_lowercase());
                let (da, ra, pa) = lowered(a);
                let (db, rb, pb) = lowered(b);
                if ra != rb || da != db {
                    return None;
                }
                let (drive, root, path) = nt_splitroot(&a.replace('/', "\\"));
                let keep = |p: &str| -> Vec<String> {
                    p.split('\\')
                        .filter(|c| !c.is_empty() && *c != ".")
                        .map(str::to_owned)
                        .collect()
                };
                let n = common_prefix(&keep(&pa), &keep(&pb)).len();
                let common: Vec<String> = keep(&path).into_iter().take(n).collect();
                Some(format!("{drive}{root}{}", common.join("\\")))
            }
        }
    }

    /// Whether Python would resolve `p` without its working directory.
    fn rooted(self, p: &str) -> bool {
        match self {
            Flavour::Posix => p.starts_with('/'),
            Flavour::Nt => {
                let (drive, root, _) = nt_splitroot(p);
                !drive.is_empty()
                    && (!root.is_empty() || drive.starts_with("\\\\") || drive.starts_with("//"))
            }
        }
    }

    /// `os.path.realpath(p)` (not strict). `as_built` takes the Windows cases not yet verified on a
    /// Windows host ([`WINDOWS_UNVERIFIED_FORWARD`]) as this file reads them, for the tests that
    /// verify them there.
    fn realpath(self, p: &str, as_built: bool) -> Result<String, OpError> {
        if p.contains('\0') {
            return Err(python_says("a path with a NUL in it"));
        }
        if !self.rooted(p) {
            return Err(python_says(
                "a relative path, which Python resolves where it runs",
            ));
        }
        match self {
            Flavour::Posix => posix_realpath(p),
            Flavour::Nt => {
                if !as_built && WINDOWS_UNVERIFIED_FORWARD && !p.is_ascii() {
                    return Err(python_says(
                        "a non-ASCII Windows path, whose case LCMapStringEx folds (not verified)",
                    ));
                }
                nt_realpath(p, as_built)
            }
        }
    }
}

/// **Forwarded until verified on a Windows host** (`tests/windows_paths.rs`, run there): a Windows
/// path the OS can't resolve to its end, which Python goes on to read by hand (`_readlink_deep`),
/// and a non-ASCII one, whose case `LCMapStringEx` folds. Verified on the Windows fixture host
/// (2026-11-28, `cargo test -p mentis-ops --test windows_paths -- --ignored`), so answered here.
pub const WINDOWS_UNVERIFIED_FORWARD: bool = false;

fn common_prefix(a: &[String], b: &[String]) -> Vec<String> {
    a.iter()
        .zip(b)
        .take_while(|(x, y)| x == y)
        .map(|(x, _)| x.clone())
        .collect()
}

fn posix_splitroot(p: &str) -> (String, String, String) {
    let b = p.as_bytes();
    if b.first() != Some(&b'/') {
        (String::new(), String::new(), p.to_owned())
    } else if b.get(1) != Some(&b'/') || b.get(2) == Some(&b'/') {
        (String::new(), "/".to_owned(), p[1..].to_owned())
    } else {
        (String::new(), "//".to_owned(), p[2..].to_owned())
    }
}

fn posix_normpath(p: &str) -> String {
    if p.is_empty() {
        return ".".to_owned();
    }
    let (_, initial, rest) = posix_splitroot(p);
    let mut comps: Vec<&str> = Vec::new();
    for comp in rest.split('/') {
        if comp.is_empty() || comp == "." {
            continue;
        }
        if comp != ".." || (initial.is_empty() && comps.is_empty()) || comps.last() == Some(&"..") {
            comps.push(comp);
        } else if !comps.is_empty() {
            comps.pop();
        }
    }
    let out = format!("{initial}{}", comps.join("/"));
    if out.is_empty() { ".".to_owned() } else { out }
}

/// `ntpath.splitroot`.
fn nt_splitroot(p: &str) -> (String, String, String) {
    let normp: Vec<char> = p.chars().map(|c| if c == '/' { '\\' } else { c }).collect();
    let chars: Vec<char> = p.chars().collect();
    let s = |from: usize, to: usize| -> String {
        chars[from.min(chars.len())..to.min(chars.len())]
            .iter()
            .collect()
    };
    let at = |i: usize| normp.get(i).copied();
    if at(0) == Some('\\') {
        if at(1) == Some('\\') {
            let head: String = normp.iter().take(8).collect::<String>().to_uppercase();
            let start = if head == "\\\\?\\UNC\\" { 8 } else { 2 };
            let find = |from: usize| (from..normp.len()).find(|&i| normp[i] == '\\');
            let Some(index) = find(start) else {
                return (p.to_owned(), String::new(), String::new());
            };
            let Some(index2) = find(index + 1) else {
                return (p.to_owned(), String::new(), String::new());
            };
            return (
                s(0, index2),
                s(index2, index2 + 1),
                s(index2 + 1, chars.len()),
            );
        }
        return (String::new(), s(0, 1), s(1, chars.len()));
    }
    if at(1) == Some(':') {
        if at(2) == Some('\\') {
            return (s(0, 2), s(2, 3), s(3, chars.len()));
        }
        return (s(0, 2), String::new(), s(2, chars.len()));
    }
    (String::new(), String::new(), p.to_owned())
}

fn nt_normpath(p: &str) -> String {
    let p = p.replace('/', "\\");
    let (drive, root, rest) = nt_splitroot(&p);
    let prefix = format!("{drive}{root}");
    let mut comps: Vec<String> = rest.split('\\').map(str::to_owned).collect();
    let mut i = 0;
    while i < comps.len() {
        if comps[i].is_empty() || comps[i] == "." {
            comps.remove(i);
        } else if comps[i] == ".." {
            if i > 0 && comps[i - 1] != ".." {
                comps.drain(i - 1..=i);
                i -= 1;
            } else if i == 0 && !root.is_empty() {
                comps.remove(i);
            } else {
                i += 1;
            }
        } else {
            i += 1;
        }
    }
    if prefix.is_empty() && comps.is_empty() {
        comps.push(".".to_owned());
    }
    format!("{prefix}{}", comps.join("\\"))
}

fn os_text(path: &std::path::Path) -> Result<String, OpError> {
    path.to_str()
        .map(str::to_owned)
        .ok_or_else(|| python_says("a path that isn't Unicode"))
}

/// `posixpath.realpath(p)` of an absolute `p`, as Python 3.13 walks it.
fn posix_realpath(filename: &str) -> Result<String, OpError> {
    use std::collections::HashMap;
    // `None` is the marker that a symlink's target has been resolved
    let mut rest: Vec<Option<String>> = filename
        .split('/')
        .rev()
        .map(|s| Some(s.to_owned()))
        .collect();
    let mut part_count = rest.len();
    let mut path = "/".to_owned();
    let mut seen: HashMap<String, Option<String>> = HashMap::new();
    let mut links = 0;
    while part_count > 0 {
        let Some(name) = rest.pop().expect("part_count counts what is left") else {
            if let Some(Some(link)) = rest.pop() {
                seen.insert(link, Some(path.clone()));
            }
            continue;
        };
        part_count -= 1;
        if name.is_empty() || name == "." {
            continue;
        }
        if name == ".." {
            let cut = &path[..path.rfind('/').unwrap_or(0)];
            path = if cut.is_empty() {
                "/".to_owned()
            } else {
                cut.to_owned()
            };
            continue;
        }
        let newpath = if path == "/" {
            format!("/{name}")
        } else {
            format!("{path}/{name}")
        };
        let Ok(meta) = std::fs::symlink_metadata(&newpath) else {
            path = newpath;
            continue;
        };
        if !meta.file_type().is_symlink() {
            path = newpath;
            continue;
        }
        if let Some(held) = seen.get(&newpath) {
            match held {
                Some(resolved) => path = resolved.clone(),
                None => path = newpath,
            }
            continue;
        }
        let Ok(target) = std::fs::read_link(&newpath) else {
            path = newpath;
            continue;
        };
        links += 1;
        if links > 4096 {
            return Err(python_says("a path through too many links"));
        }
        let target = os_text(&target)?;
        if target.starts_with('/') {
            path = "/".to_owned();
        }
        seen.insert(newpath.clone(), None);
        rest.push(Some(newpath));
        rest.push(None);
        let parts: Vec<Option<String>> = target
            .split('/')
            .rev()
            .map(|s| Some(s.to_owned()))
            .collect();
        part_count += parts.len();
        rest.extend(parts);
    }
    Ok(path)
}

/// `ntpath.split(p)`.
fn nt_split(p: &str) -> (String, String) {
    let (drive, root, tail) = nt_splitroot(p);
    let cut = tail.rfind(['/', '\\']).map_or(0, |i| i + 1);
    let (head, name) = tail.split_at(cut);
    let head = head.trim_end_matches(['/', '\\']);
    (format!("{drive}{root}{head}"), name.to_owned())
}

/// `ntpath.join(a, b)` of a relative `b` with no drive.
fn nt_join(a: &str, b: &str) -> String {
    if a.is_empty() || a.ends_with(['/', '\\']) || a.ends_with(':') {
        format!("{a}{b}")
    } else {
        format!("{a}\\{b}")
    }
}

/// `_getfinalpathname`, and the Windows error it failed with.
fn final_path(p: &str) -> Result<String, Option<i32>> {
    match std::fs::canonicalize(p) {
        Ok(found) => found.to_str().map(str::to_owned).ok_or(None),
        Err(error) => Err(error.raw_os_error()),
    }
}

/// `ntpath.realpath(p)` (Python 3.12) of a rooted `p`. Links a final path name can't resolve are
/// not read again by hand (`_readlink_deep`): the path is kept as far as it resolves.
fn nt_realpath(p: &str, as_built: bool) -> Result<String, OpError> {
    const PREFIX: &str = "\\\\?\\";
    const UNC: &str = "\\\\?\\UNC\\";
    const ALLOWED: [i32; 15] = [1, 2, 3, 5, 21, 32, 50, 53, 65, 67, 87, 123, 161, 1920, 1921];
    let path = nt_normpath(p);
    if Flavour::Nt.normcase(&path) == "nul" {
        return Ok("\\\\.\\NUL".to_owned());
    }
    let had_prefix = path.starts_with(PREFIX);
    let (mut path, initial) = match final_path(&path) {
        Ok(found) => (found, Some(0)),
        Err(code) => {
            if !as_built && WINDOWS_UNVERIFIED_FORWARD {
                return Err(python_says(
                    "a Windows path that doesn't resolve to its end (`_readlink_deep`, not verified)",
                ));
            }
            if !code.is_some_and(|code| ALLOWED.contains(&code)) {
                return Err(python_says("a path Windows refuses to resolve"));
            }
            let mut rest = path.clone();
            let mut tail = String::new();
            let resolved = loop {
                if rest.is_empty() {
                    break tail.clone();
                }
                match final_path(&rest) {
                    Ok(found) => {
                        break if tail.is_empty() {
                            found
                        } else {
                            nt_join(&found, &tail)
                        };
                    }
                    Err(code) if code.is_some_and(|code| ALLOWED.contains(&code)) => {}
                    Err(_) => return Err(python_says("a path Windows refuses to resolve")),
                }
                let (head, name) = nt_split(&rest);
                if !head.is_empty() && name.is_empty() {
                    break format!("{head}{tail}");
                }
                tail = if tail.is_empty() {
                    name
                } else {
                    nt_join(&name, &tail)
                };
                rest = head;
            };
            (resolved, code)
        }
    };
    if !had_prefix && path.starts_with(PREFIX) {
        let spath = match path.strip_prefix(UNC) {
            Some(share) => format!("\\\\{share}"),
            None => path[PREFIX.len()..].to_owned(),
        };
        match final_path(&spath) {
            Ok(again) if again == path => path = spath,
            Err(code) if code == initial => path = spath,
            _ => {}
        }
    }
    Ok(path)
}

/// `operations.norm(path)`: `normcase(realpath(path))`.
pub fn norm(flavour: Flavour, path: &str) -> Result<String, OpError> {
    Ok(flavour.normcase(&flavour.realpath(path, false)?))
}

/// [`norm`] without the forwards kept until a Windows host verifies them: for those tests only.
pub fn norm_as_built(flavour: Flavour, path: &str) -> Result<String, OpError> {
    Ok(flavour.normcase(&flavour.realpath(path, true)?))
}

/// `operations.inside(path, root)`.
pub fn inside(flavour: Flavour, path: &str, root: &str) -> Result<bool, OpError> {
    let (p, r) = (norm(flavour, path)?, norm(flavour, root)?);
    Ok(flavour.commonpath(&p, &r).is_some_and(|common| common == r))
}

/// `os.path.isdir(p)`: a `stat` that follows links, and anything it can't say is `False`.
pub fn isdir(p: &str) -> bool {
    !p.contains('\0') && std::fs::metadata(p).is_ok_and(|meta| meta.is_dir())
}

/// `normcase(normpath(expanduser("~")))`, or Python's to say where the environment doesn't.
pub fn home(flavour: Flavour) -> Result<String, OpError> {
    let raw = match flavour {
        Flavour::Posix => {
            let home = std::env::var("HOME").map_err(|_| python_says("no HOME to read"))?;
            let home = home.trim_end_matches('/');
            if home.is_empty() {
                "/".to_owned()
            } else {
                home.to_owned()
            }
        }
        Flavour::Nt => {
            std::env::var("USERPROFILE").map_err(|_| python_says("no USERPROFILE to read"))?
        }
    };
    Ok(flavour.normcase(&flavour.normpath(&raw)))
}
