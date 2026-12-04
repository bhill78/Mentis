//! `GET /api/sources/folders` (`filesystem.folders`): THE FOLDER CHOOSER. The subfolders of one
//! folder on this machine, or the places to start from. A local read, never recorded; it lists
//! folders only, and shows links, junctions and the folder holding this Brain as refused, never
//! entered.
//!
//! What it says is Python 3.12's `os.path` on the serving machine: `isabs`, `realpath`, `join`,
//! `dirname` and `bindings._inside` (`commonpath` over `normcase`) are said here as `ntpath` or
//! `posixpath` say them, and an `OSError` is named by the class Python raises for its error.
//! Reparse points are `source_bindings`' test (`is_reparse`), the one the binding check makes.

use super::*;

/// The flavour of `os.path` this machine's Python has.
const NT: bool = cfg!(windows);

fn is_sep(c: char) -> bool {
    c == '/' || (NT && c == '\\')
}

fn sep() -> &'static str {
    if NT { "\\" } else { "/" }
}

/// `ntpath.splitroot` (3.12); posix paths are `("", "/" or "", rest)` for what this needs.
fn split_root(path: &str) -> (&str, &str, &str) {
    if !NT {
        return match path.strip_prefix('/') {
            Some(rest) => ("", &path[..1], rest),
            None => ("", "", path),
        };
    }
    let norm: String = path.replace('/', "\\");
    if norm.starts_with('\\') {
        if norm.starts_with("\\\\") {
            // UNC drives (`\\server\share`) and device paths.
            let start = if norm.len() >= 8 && norm[..8].eq_ignore_ascii_case("\\\\?\\UNC\\") {
                8
            } else {
                2
            };
            let Some(index) = norm[start..].find('\\').map(|i| i + start) else {
                return (path, "", "");
            };
            let Some(index2) = norm[index + 1..].find('\\').map(|i| i + index + 1) else {
                return (path, "", "");
            };
            return (&path[..index2], &path[index2..index2 + 1], &path[index2 + 1..]);
        }
        return ("", &path[..1], &path[1..]);
    }
    if norm.get(1..2) == Some(":") {
        if norm.get(2..3) == Some("\\") {
            return (&path[..2], &path[2..3], &path[3..]);
        }
        return (&path[..2], "", &path[2..]);
    }
    ("", "", path)
}

/// `os.path.isabs` (3.12: on Windows a leading separator, or a drive and a separator).
fn is_abs(path: &str) -> bool {
    if !NT {
        return path.starts_with('/');
    }
    let head: String = path.chars().take(3).collect::<String>().replace('/', "\\");
    head.starts_with('\\') || head.get(1..3) == Some(":\\")
}

/// `os.path.normcase`.
fn norm_case(path: &str) -> String {
    if NT {
        path.replace('/', "\\").to_lowercase()
    } else {
        path.to_owned()
    }
}

/// `os.path.commonpath([a, b])`, `None` where Python raises `ValueError`.
fn common_path(a: &str, b: &str) -> Option<String> {
    let parts = |path: &str| -> (String, String, Vec<String>) {
        let lowered = if NT {
            path.replace('/', "\\").to_lowercase()
        } else {
            path.to_owned()
        };
        let (drive, root, rest) = split_root(&lowered);
        let kept = rest
            .split(sep())
            .filter(|c| !c.is_empty() && *c != ".")
            .map(str::to_owned)
            .collect();
        (drive.to_owned(), root.to_owned(), kept)
    };
    let (da, ra, sa) = parts(a);
    let (db, rb, sb) = parts(b);
    if ra != rb || (NT && da != db) {
        return None;
    }
    // The prefix is said in the first path's own spelling.
    let first = if NT { a.replace('/', "\\") } else { a.to_owned() };
    let (drive, root, rest) = split_root(&first);
    let common: Vec<&str> = rest.split(sep()).filter(|c| !c.is_empty() && *c != ".").collect();
    let (s1, s2) = if sa <= sb { (&sa, &sb) } else { (&sb, &sa) };
    let mut keep = s1.len();
    for (i, c) in s1.iter().enumerate() {
        if *c != s2[i] {
            keep = i;
            break;
        }
    }
    let common = &common[..keep.min(common.len())];
    Some(format!("{drive}{root}{}", common.join(sep())))
}

/// `bindings._inside(child, parent)`.
fn inside(child: &str, parent: &str) -> bool {
    let (child, parent) = (norm_case(child), norm_case(parent));
    common_path(&child, &parent).is_some_and(|common| common == parent)
}

/// `os.path.join(real, name)`.
fn join(real: &str, name: &str) -> String {
    if real.ends_with(is_sep) || (NT && real.len() == 2 && real.ends_with(':')) {
        format!("{real}{name}")
    } else {
        format!("{real}{}{name}", sep())
    }
}

/// `os.path.dirname`.
fn dirname(path: &str) -> String {
    if NT {
        let (drive, root, rest) = split_root(path);
        let cut = rest.rfind(is_sep).map_or(0, |i| i + 1);
        let head = rest[..cut].trim_end_matches(is_sep);
        format!("{drive}{root}{head}")
    } else {
        let cut = path.rfind('/').map_or(0, |i| i + 1);
        let head = &path[..cut];
        if !head.is_empty() && head.chars().any(|c| c != '/') {
            head.trim_end_matches('/').to_owned()
        } else {
            head.to_owned()
        }
    }
}

/// `os.path.realpath` of a path that is there: the final path, said without Windows' `\\?\`.
fn real_path(path: &Path) -> Result<String, Forward> {
    let real = std::fs::canonicalize(path).map_err(|_| Forward::Case)?;
    let real = real.into_os_string().into_string().map_err(|_| Forward::Case)?;
    if NT {
        if let Some(unc) = real.strip_prefix("\\\\?\\UNC\\") {
            return Ok(format!("\\\\{unc}"));
        }
        if let Some(plain) = real.strip_prefix("\\\\?\\") {
            return Ok(plain.to_owned());
        }
    }
    Ok(real)
}

/// The class of the `OSError` Python raises for this error (`type(exc).__name__`). On Windows
/// the error is mapped to an errno first, as CPython's `winerror_to_errno` does.
fn error_name(error: &std::io::Error) -> Result<&'static str, Forward> {
    let code = error.raw_os_error().ok_or(Forward::Case)?;
    if NT {
        return Ok(match code {
            2 | 3 | 15 | 18 | 53 | 67 | 161 | 206 => "FileNotFoundError",
            5 | 16 | 19..=36 | 65 | 82 | 83 | 108 | 132 | 158 | 167 => "PermissionError",
            80 | 183 => "FileExistsError",
            267 => "NotADirectoryError",
            128 | 129 => "ChildProcessError",
            89 | 164 | 215 => "BlockingIOError",
            109 => "BrokenPipeError",
            _ => "OSError",
        });
    }
    #[cfg(unix)]
    {
        Ok(match code {
            libc_codes::ENOENT => "FileNotFoundError",
            libc_codes::EACCES | libc_codes::EPERM => "PermissionError",
            libc_codes::ENOTDIR => "NotADirectoryError",
            libc_codes::EISDIR => "IsADirectoryError",
            libc_codes::EEXIST => "FileExistsError",
            libc_codes::EINTR => "InterruptedError",
            libc_codes::EAGAIN | libc_codes::EALREADY | libc_codes::EINPROGRESS => {
                "BlockingIOError"
            }
            libc_codes::ETIMEDOUT => "TimeoutError",
            _ => "OSError",
        })
    }
    #[cfg(not(unix))]
    Ok("OSError")
}

/// The errno values the classes above name (Linux's; macOS differs only in `EAGAIN`'s family).
#[cfg(unix)]
mod libc_codes {
    pub const EPERM: i32 = 1;
    pub const ENOENT: i32 = 2;
    pub const EINTR: i32 = 4;
    pub const EACCES: i32 = 13;
    pub const EEXIST: i32 = 17;
    pub const ENOTDIR: i32 = 20;
    pub const EISDIR: i32 = 21;
    #[cfg(target_os = "linux")]
    pub const EAGAIN: i32 = 11;
    #[cfg(not(target_os = "linux"))]
    pub const EAGAIN: i32 = 35;
    #[cfg(target_os = "linux")]
    pub const EALREADY: i32 = 114;
    #[cfg(not(target_os = "linux"))]
    pub const EALREADY: i32 = 37;
    #[cfg(target_os = "linux")]
    pub const EINPROGRESS: i32 = 115;
    #[cfg(not(target_os = "linux"))]
    pub const EINPROGRESS: i32 = 36;
    #[cfg(target_os = "linux")]
    pub const ETIMEDOUT: i32 = 110;
    #[cfg(not(target_os = "linux"))]
    pub const ETIMEDOUT: i32 = 60;
}

/// `os.path.expanduser("~")`.
fn home() -> Result<String, Forward> {
    let var = |name: &str| std::env::var_os(name).map(|v| v.into_string().map_err(|_| Forward::Case));
    if NT {
        if let Some(profile) = var("USERPROFILE") {
            return profile;
        }
        let Some(path) = var("HOMEPATH") else {
            return Ok("~".to_owned());
        };
        let drive = var("HOMEDRIVE").transpose()?.unwrap_or_default();
        return Ok(if drive.is_empty() { path? } else { join(&drive, &path?) });
    }
    // Without `HOME` Python asks the password database: its to say.
    let home = var("HOME").ok_or(Forward::Case)??;
    let home = home.trim_end_matches('/');
    Ok(if home.is_empty() { "/".to_owned() } else { home.to_owned() })
}

fn place(name: &str, path: &str) -> Object {
    let mut row = Dict::new();
    row.say("name", name);
    row.say("path", path);
    row.0
}

fn refused_row(name: &str, why: &str) -> Object {
    let mut row = Dict::new();
    row.say("name", name);
    row.put("path", Stored::null());
    row.say("refused", why);
    row.0
}

/// `filesystem.folders(corpus, path)`; `brain` is the corpus root.
pub(super) fn folders(brain: &Path, path: Option<&str>) -> Answered {
    let here = real_path(brain)?;
    let Some(path) = path.filter(|path| !path.is_empty()) else {
        let mut starts = Vec::new();
        if NT {
            for letter in 'A'..='Z' {
                let drive = format!("{letter}:\\");
                if Path::new(&drive).is_dir() {
                    starts.push(place(&drive, &drive));
                }
            }
        } else {
            starts.push(place("/", "/"));
        }
        starts.push(place("Home", &home()?));
        let mut out = Dict::new();
        out.put("path", Stored::null());
        out.put("parent", Stored::null());
        out.put("folders", Stored::of(&starts));
        out.put("refused", Stored::null());
        return out.finish();
    };
    // A NUL is Python's `ValueError`, not an `OSError`.
    if path.contains('\0') {
        return Err(Forward::Case);
    }
    if !is_abs(path) {
        return refused("choose a folder by its absolute path");
    }
    let metadata = match std::fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) => {
            return refused(&format!("cannot open that folder ({})", error_name(&error)?));
        }
    };
    if crate::source_bindings::is_reparse(&metadata) || !metadata.is_dir() {
        return refused("that is a link, junction or not a folder");
    }
    let real = real_path(Path::new(path))?;
    let mut entries = Vec::new();
    match std::fs::read_dir(&real) {
        Ok(listing) => {
            for entry in listing {
                let entry = match entry {
                    Ok(entry) => entry,
                    Err(error) => {
                        return refused(&format!(
                            "that folder could not be listed ({})",
                            error_name(&error)?
                        ));
                    }
                };
                let name = entry.file_name().into_string().map_err(|_| Forward::Case)?;
                entries.push(name);
            }
        }
        Err(error) => {
            return refused(&format!(
                "that folder could not be listed ({})",
                error_name(&error)?
            ));
        }
    }
    // `sorted(it, key=lambda e: e.name.lower())`: stable, in the order the folder gave.
    entries.sort_by_cached_key(|name| name.to_lowercase());
    let mut out = Vec::new();
    for name in entries {
        let p = join(&real, &name);
        let Ok(metadata) = std::fs::symlink_metadata(&p) else {
            continue;
        };
        if crate::source_bindings::is_reparse(&metadata) {
            out.push(refused_row(&name, "a link or junction; not followed"));
            continue;
        }
        if !metadata.is_dir() {
            continue;
        }
        if inside(&here, &p) || inside(&p, &here) {
            out.push(refused_row(&name, "holds this Brain's record"));
            continue;
        }
        out.push(place(&name, &p));
    }
    // `real.rstrip("\\/")`, both separators whatever the machine.
    let trimmed = real.trim_end_matches(['\\', '/']);
    let mut parent = Some(dirname(trimmed)).filter(|parent| !parent.is_empty());
    if parent
        .as_deref()
        .is_some_and(|parent| parent == real || norm_case(parent) == norm_case(&real))
    {
        parent = None;
    }
    let mut answer = Dict::new();
    answer.say("path", &real);
    answer.put(
        "parent",
        parent.map_or_else(Stored::null, |parent| Stored::of(&parent)),
    );
    answer.put("folders", Stored::of(&out));
    if inside(&here, &real) || inside(&real, &here) {
        answer.say(
            "refused",
            "this folder holds or lies inside this Brain's record",
        );
    } else {
        answer.put("refused", Stored::null());
    }
    answer.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn python_s_path_rules() {
        if NT {
            assert_eq!(split_root("C:\\Work"), ("C:", "\\", "Work"));
            assert_eq!(split_root("\\\\srv\\share\\x"), ("\\\\srv\\share", "\\", "x"));
            assert!(is_abs("\\x") && is_abs("C:/x") && !is_abs("C:x") && !is_abs("x"));
            assert_eq!(dirname("C:"), "C:");
            assert_eq!(dirname("C:\\Work"), "C:\\");
            assert_eq!(dirname("C:\\Work\\a"), "C:\\Work");
            assert!(inside("C:\\Work\\Brain", "c:\\work"));
            assert!(inside("c:\\x", "C:\\"));
            assert!(!inside("C:\\Workshop", "C:\\Work"));
            assert!(!inside("D:\\Work", "C:\\Work"));
            assert_eq!(join("C:\\", "x"), "C:\\x");
            assert_eq!(join("C:\\a", "x"), "C:\\a\\x");
        } else {
            assert!(is_abs("/x") && !is_abs("x"));
            assert_eq!(dirname(""), "");
            assert_eq!(dirname("/a"), "/");
            assert_eq!(dirname("/a/b"), "/a");
            assert!(inside("/a/b", "/a") && inside("/a", "/") && !inside("/ab", "/a"));
            assert!(!inside("/A/b", "/a"));
            assert_eq!(join("/", "x"), "/x");
            assert_eq!(join("/a", "x"), "/a/x");
        }
    }
}
