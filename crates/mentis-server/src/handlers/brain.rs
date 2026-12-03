//! `GET /api/brain?identity=1` (`web/__init__.py`, `path == "/api/brain"` with `one("identity")`):
//! which Brain this is, and nothing else. Quiet Chat and Fluid read it on every page load, so a
//! server without Python must answer it.
//!
//! Python's answer is `{"corpus_path": corpus.root, "corpus_id": corpus.corpus_id, **_named(root)}`,
//! `corpus.root` being `abspath(path)` (`spine.seam.open_corpus`), where `_named` reads the manifest
//! `mentis-corpus.json` beside the record (`mentis.corpus.store.Corpus.identity`): `corpus_name` and `corpus_role` as `doc.get(..) or None`,
//! or both `None` and `corpus_name_why_not` when the manifest can't be read.
//!
//! **Only what can't be got wrong.** Answered here: a manifest that reads as a JSON object, a
//! directory with no manifest, and a manifest from a newer Mentis, whose words are Python's own.
//! Forwarded: `/api/brain` without `identity` (the orientation), a manifest that can't be read or
//! isn't a JSON object (Python's words are an exception's text), and a Brain path whose `abspath`
//! might differ from the path as given: the launcher gives both processes one absolute path.

use std::path::Path;

use mentis_record::pyjson::{self, Py};

use super::query::Query;
use super::{Ask, Context, Door, Reply, Route};

pub const ROUTE: Route = Route {
    name: "brain-identity",
    door: Door::Api,
    answer,
};

/// `mentis.corpus.store.MARKER`.
const MARKER: &str = "mentis-corpus.json";
/// `mentis.corpus.store.CORPUS_VERSION`.
const CORPUS_VERSION: &str = "1";

fn answer(context: &Context, ask: &Ask) -> Reply {
    if ask.path != "/api/brain" {
        return Reply::NotOwned;
    }
    let Some(query) = Query::parse(&ask.query) else {
        return Reply::NotOwned;
    };
    if query.first("identity").is_none() {
        return Reply::NotOwned;
    }
    match identity(&context.brain, context.record.corpus_id()) {
        Some(body) => Reply::Answer {
            status: 200,
            content_type: "application/json",
            body: body.into_bytes(),
        },
        None => Reply::NotOwned,
    }
}

/// The body Python sends, or `None` to forward.
pub fn identity(brain: &Path, corpus_id: &str) -> Option<String> {
    // `corpus.root` is `abspath(path)`: answered only where that is the path as given.
    let root = abspath(brain.to_str()?)?;
    let mut fields = vec![
        ("corpus_path".to_owned(), Py::str(root)),
        ("corpus_id".to_owned(), Py::str(corpus_id)),
    ];
    match named(root, brain)? {
        Ok((name, role)) => {
            fields.push(("corpus_name".to_owned(), name));
            fields.push(("corpus_role".to_owned(), role));
        }
        Err(why) => {
            fields.push(("corpus_name".to_owned(), Py::None));
            fields.push(("corpus_role".to_owned(), Py::None));
            fields.push((
                "corpus_name_why_not".to_owned(),
                Py::str(format!("no corpus manifest could be read: {why}")),
            ));
        }
    }
    Some(Py::Dict(fields).dumps())
}

/// `_named(root)`: `Ok((name, role))`, `Err(why)` where Python's words are sure, `None` to forward.
fn named(root: &str, brain: &Path) -> Option<Result<(Py, Py), String>> {
    let marker = brain.join(MARKER);
    if !marker.is_file() {
        // `CorpusInvalid(f"{self.path} is not a Mentis corpus")`, `self.path` being `abspath(root)`.
        return Some(Err(format!("{root} is not a Mentis corpus")));
    }
    let text = std::fs::read_to_string(&marker).ok()?;
    let doc = pyjson::loads(&text)?;
    if !doc.is_dict() {
        return None;
    }
    if let Some(Py::Int(digits)) = doc.get("corpus_version")
        && newer(digits)
    {
        return Some(Err(format!(
            "{root} is corpus_version {digits}; this Mentis knows {CORPUS_VERSION}. It needs a newer Mentis"
        )));
    }
    let or_none = |name: &str| match doc.get(name) {
        Some(value) if value.truthy() => value.clone(),
        _ => Py::None,
    };
    Some(Ok((or_none("name"), or_none("role"))))
}

/// The name and role used by Manage Brain's overview. Its Python route treats every unreadable or
/// invalid manifest as unnamed, while sharing the identity route's one parser and version rule.
pub fn overview_name_role(brain: &Path) -> (Py, Py) {
    let root = brain.to_string_lossy();
    match named(&root, brain) {
        Some(Ok(named)) => named,
        Some(Err(_)) | None => (Py::None, Py::None),
    }
}

/// `v > CORPUS_VERSION` for a JSON integer's digits (no leading zeros, `-` for a negative).
fn newer(digits: &str) -> bool {
    !digits.starts_with('-') && digits != "0" && digits != CORPUS_VERSION
}

/// `os.path.abspath(root)`, only where it is sure to be `root` unchanged; `None` to forward.
fn abspath(root: &str) -> Option<&str> {
    normal(root, cfg!(windows)).then_some(root)
}

/// Whether `abspath` leaves `root` as it is: already absolute, and nothing `normpath` (or Windows'
/// `GetFullPathNameW`) would change. Conservative: anything unusual is not normal.
fn normal(root: &str, windows: bool) -> bool {
    let (separator, rest) = if windows {
        let bytes = root.as_bytes();
        if root.contains('/')
            || bytes.len() < 3
            || !bytes[0].is_ascii_alphabetic()
            || bytes[1] != b':'
            || bytes[2] != b'\\'
        {
            return false;
        }
        ('\\', &root[3..])
    } else {
        match root.strip_prefix('/') {
            Some(rest) => ('/', rest),
            None => return false,
        }
    };
    if rest.is_empty() {
        return true;
    }
    rest.split(separator).all(|part| {
        !part.is_empty()
            && part != "."
            && part != ".."
            && !(windows && (part.ends_with('.') || part.ends_with(' ') || part.contains(':')))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_path_abspath_leaves_alone_is_named_in_python_words() {
        assert!(normal("/srv/brain", false));
        assert!(normal("/", false));
        for odd in [
            "srv/brain",
            "//srv/brain",
            "/srv//brain",
            "/srv/brain/",
            "/srv/./b",
            "/a/../b",
        ] {
            assert!(!normal(odd, false), "{odd}");
        }
        assert!(normal(r"C:\Work\brain", true));
        assert!(normal(r"C:\", true));
        for odd in [
            r"C:/Work/brain",
            r"\\host\share\brain",
            r"C:\Work\\brain",
            r"C:\Work\brain\",
            r"C:\Work\brain.",
            r"C:\Work\brain ",
            r"C:\Work\..\brain",
            r"Work\brain",
        ] {
            assert!(!normal(odd, true), "{odd}");
        }
    }

    #[test]
    fn newer_is_any_positive_integer_past_one() {
        assert!(newer("2"));
        assert!(newer("100000000000000000000000"));
        assert!(!newer("1"));
        assert!(!newer("0"));
        assert!(!newer("-3"));
    }
}
