//! `os.path.isabs` and `os.path.normpath` as Python 3.12 answers them on the platform Mentis
//! runs on: `ntpath` on Windows, `posixpath` elsewhere. A directory a request declares is
//! recorded as Python normalizes it, so the two must agree letter for letter.
//!
//! Both flavours are here whatever the platform, so each is tested everywhere: `posixpath`
//! against the oracle, `ntpath` against vectors taken from Python on Windows.

/// `os.path.isabs(path)` on this platform.
pub fn isabs(path: &str) -> bool {
    if cfg!(windows) {
        nt_isabs(path)
    } else {
        posix_isabs(path)
    }
}

/// `os.path.normpath(path)` on this platform.
pub fn normpath(path: &str) -> String {
    if cfg!(windows) {
        nt_normpath(path)
    } else {
        posix_normpath(path)
    }
}

/// A directory a request declares for work that may run on another node, as Mentis records it:
/// a POSIX-absolute path (one leading `/`, not `//`, no `\`) is a Linux or macOS node's and is
/// `posixpath.normpath`ed whatever this server runs on, so a Windows server does not turn
/// `/home/dev/repo` into `\home\dev\repo`, which that node refuses. Anything else is this
/// platform's [`normpath`]. Python's `posting.declared_normpath` says the same.
pub fn declared_normpath(path: &str) -> String {
    declared_normpath_on(cfg!(windows), path)
}

/// [`declared_normpath`] for a server on Windows (`nt`) or elsewhere.
pub fn declared_normpath_on(nt: bool, path: &str) -> String {
    let posix = path.starts_with('/') && !path.starts_with("//") && !path.contains('\\');
    if posix || !nt {
        posix_normpath(path)
    } else {
        nt_normpath(path)
    }
}

/// `posixpath.isabs`.
pub fn posix_isabs(path: &str) -> bool {
    path.starts_with('/')
}

/// `posixpath.normpath`.
pub fn posix_normpath(path: &str) -> String {
    if path.is_empty() {
        return ".".into();
    }
    // POSIX allows one or two initial slashes, but treats three or more as a single slash.
    let initial = if !path.starts_with('/') {
        0
    } else if path.starts_with("//") && !path.starts_with("///") {
        2
    } else {
        1
    };
    let mut comps: Vec<&str> = Vec::new();
    for comp in path.split('/') {
        if comp.is_empty() || comp == "." {
            continue;
        }
        if comp != ".." || (initial == 0 && comps.is_empty()) || comps.last() == Some(&"..") {
            comps.push(comp);
        } else if !comps.is_empty() {
            comps.pop();
        }
    }
    let mut out = "/".repeat(initial);
    out.push_str(&comps.join("/"));
    if out.is_empty() { ".".into() } else { out }
}

/// `ntpath.isabs` (3.12): UNC and device paths, and paths with a root, with or without a drive.
pub fn nt_isabs(path: &str) -> bool {
    let head: Vec<char> = path
        .chars()
        .take(3)
        .map(|c| if c == '/' { '\\' } else { c })
        .collect();
    head.first() == Some(&'\\') || (head.get(1) == Some(&':') && head.get(2) == Some(&'\\'))
}

/// `ntpath.splitroot` (3.12): (drive, root, tail) of a path whose separators are `\`.
fn nt_splitroot(p: &[char]) -> (usize, usize) {
    // Answers (the end of the drive, the end of the root); the tail is the rest.
    const SEP: char = '\\';
    let find = |from: usize| p.iter().skip(from).position(|c| *c == SEP).map(|at| at + from);
    if p.first() == Some(&SEP) {
        if p.get(1) == Some(&SEP) {
            // UNC drives (\\server\share, \\?\UNC\server\share) and device drives (\\.\device).
            let prefix: String = p.iter().take(8).collect::<String>().to_uppercase();
            let start = if prefix == "\\\\?\\UNC\\" { 8 } else { 2 };
            let Some(index) = find(start) else {
                return (p.len(), p.len());
            };
            let Some(index2) = find(index + 1) else {
                return (p.len(), p.len());
            };
            (index2, index2 + 1)
        } else {
            // A relative path with a root, e.g. \Windows.
            (0, 1)
        }
    } else if p.get(1) == Some(&':') {
        if p.get(2) == Some(&SEP) {
            (2, 3)
        } else {
            (2, 2)
        }
    } else {
        (0, 0)
    }
}

/// `ntpath.normpath` (3.12).
pub fn nt_normpath(path: &str) -> String {
    let chars: Vec<char> = path
        .chars()
        .map(|c| if c == '/' { '\\' } else { c })
        .collect();
    let (drive_end, root_end) = nt_splitroot(&chars);
    let prefix: String = chars[..root_end].iter().collect();
    let rooted = root_end > drive_end;
    let tail: String = chars[root_end..].iter().collect();
    let mut comps: Vec<&str> = tail.split('\\').collect();
    let mut i = 0;
    while i < comps.len() {
        if comps[i].is_empty() || comps[i] == "." {
            comps.remove(i);
        } else if comps[i] == ".." {
            if i > 0 && comps[i - 1] != ".." {
                comps.drain(i - 1..=i);
                i -= 1;
            } else if i == 0 && rooted {
                comps.remove(i);
            } else {
                i += 1;
            }
        } else {
            i += 1;
        }
    }
    // If the path is now empty, substitute '.'.
    if prefix.is_empty() && comps.is_empty() {
        return ".".into();
    }
    format!("{prefix}{}", comps.join("\\"))
}
