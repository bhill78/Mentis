//! WHAT THE SERVER RUNS, as the kept work items' stage reads it (`stage.deployed_commit()`, which
//! reads `identity._START["code"]`): the commit of the code root Python started from, read ONCE,
//! at the front's start, from the same root (the launcher's `--code`, given to the front as
//! [`crate::launch::CODE_ENV`]). Nothing asks Python and nothing reads it again: Python reads it
//! once at its start, and the launcher starts both from that root.
//!
//! - An installed build (`identity._installed`: `BUILD.json` beside `mentis/` holds something):
//!   its `commit`, else no commit, "an installed build, not a checkout".
//! - A checkout: `git rev-parse HEAD` there, read from its git files (`git_read`, no git process).
//!   Only a commit is said: where git would fail, its words aren't composed here, and the answer
//!   stays unknown -- work that recorded commits is then Python's to word, as with no root named.

use std::path::Path;

use mentis_record::pyjson::{self, Py};

use crate::git_read::{self, Answer};
use crate::work_stage::Deployed;

/// `identity._git`'s answer in an installed build.
const INSTALLED: &str = "an installed build, not a checkout";

/// `stage.deployed_commit()` for the code at `code`; None where it can't be said as Python says it.
pub(crate) fn of_code(code: &Path) -> Option<Deployed> {
    // `json.loads(read_text("utf-8"))`, None on OSError or ValueError (a decode error included)
    let installed = std::fs::read_to_string(code.join("BUILD.json"))
        .ok()
        .and_then(|text| pyjson::loads(&text))
        .filter(Py::truthy);
    match installed {
        Some(Py::Dict(_)) => installed_commit(installed.as_ref()?.get("commit")),
        // a stamp that is no object fails Python's start (`.get` of it)
        Some(_) => None,
        None => match git_read::tip(&code.to_string_lossy(), "HEAD") {
            Answer::Is(sha) => Some((Some(sha), None)),
            Answer::Why(_) | Answer::Unsure(_) => None,
        },
    }
}

/// `(commit, None if commit else why)` with an installed build's `commit`.
fn installed_commit(commit: Option<&Py>) -> Option<Deployed> {
    match commit {
        Some(Py::Str(c)) if !c.is_empty() => Some((Some(c.clone()), None)),
        Some(Py::Str(c)) => Some((Some(c.clone()), Some(INSTALLED.to_owned()))),
        None | Some(Py::None) => Some((None, Some(INSTALLED.to_owned()))),
        // a commit that isn't text is said as it is, which a `Deployed` can't hold
        Some(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn root(name: &str, stamp: Option<&str>) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("deployed-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("mentis")).unwrap();
        if let Some(stamp) = stamp {
            std::fs::write(dir.join("BUILD.json"), stamp).unwrap();
        }
        dir
    }

    #[test]
    fn the_commit_python_started_from_or_why_not() {
        let said = |name: &str, stamp: Option<&str>| {
            let dir = root(name, stamp);
            let got = of_code(&dir);
            let _ = std::fs::remove_dir_all(&dir);
            got
        };
        let why = Some(INSTALLED.to_owned());
        assert_eq!(
            said("full", Some(r#"{"commit": "abc", "built": 1}"#)),
            Some((Some("abc".into()), None))
        );
        assert_eq!(
            said("none", Some(r#"{"built": 1}"#)),
            Some((None, why.clone()))
        );
        assert_eq!(
            said("null", Some(r#"{"commit": null}"#)),
            Some((None, why.clone()))
        );
        assert_eq!(
            said("empty", Some(r#"{"commit": ""}"#)),
            Some((Some(String::new()), why))
        );
        assert_eq!(said("number", Some(r#"{"commit": 7}"#)), None);
        assert_eq!(said("list", Some("[1]")), None);
        // no stamp, an empty one or one that isn't JSON: a checkout, and this folder is none
        assert_eq!(said("bare", None), None);
        assert_eq!(said("falsy", Some("{}")), None);
        assert_eq!(said("broken", Some("{not json")), None);
    }

    #[test]
    fn a_checkout_says_its_head() {
        // this crate's own checkout, wherever its git files are
        let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let repo = repo.canonicalize().unwrap();
        if let Answer::Is(head) = git_read::tip(&repo.to_string_lossy(), "HEAD") {
            assert_eq!(of_code(&repo), Some((Some(head), None)));
        }
    }
}
