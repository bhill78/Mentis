//! `GET /api/server` without Python (`web.identity.identity`, field for field): which code this
//! running server is, observed, and which Brain it serves. A native installation is an installed
//! build, never a checkout: its commit and version come from the stamp beside the program
//! (`BUILD.json`, else the package's `MENTIS-PACKAGE.json`). Nothing here claims deployed,
//! integrated or reviewed.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use mentis_record::pyjson::{self, Py};

pub(super) const HANDLER: &str = "server";

/// `identity._git`'s answer in an installed build.
const INSTALLED: &str = "an installed build, not a checkout";
const STAMPS: [&str; 2] = ["BUILD.json", "MENTIS-PACKAGE.json"];
const NOT_CLAIMED: &str = "nothing here says deployed, integrated or reviewed; git remains the \
authority for where a commit is";
const AT_START: &str = "at process start. It names what this process had imported by then, not \
everything that runs: see `checkout_now`";
const NOW: &str = "now, from disk. It is NOT a record of what anything read: code loaded after \
start, and each worker, read the disk as it was at the moment they loaded, which this does not \
keep. A checkout that changed and changed back looks unchanged here";

/// What was read once, at the front's start.
pub(super) struct Identity {
    root: Option<PathBuf>,
    started_at: f64,
    build: Option<Py>,
    stamps: Option<String>,
}

/// The folder a packaged program runs from: `<root>/bin/mentis-server`.
fn application_root() -> Option<PathBuf> {
    if let Some(named) = std::env::var_os(crate::launch::CODE_ENV) {
        return Some(named.into());
    }
    let program = std::env::current_exe().ok()?;
    Some(program.parent()?.parent()?.to_path_buf())
}

fn object(path: &Path) -> Option<Py> {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|text| pyjson::loads(&text))
        .filter(Py::is_dict)
}

/// The build stamp: the installer's own, else what the package says of itself.
fn build(root: &Path) -> Option<Py> {
    if let Some(stamp) = object(&root.join(STAMPS[0])) {
        return Some(stamp);
    }
    let version = object(&root.join(STAMPS[1]))?.get("version")?.clone();
    Some(pyjson::dict([("version", version), ("commit", Py::None)]))
}

/// A digest of the stamps, by content: what says whether another build was put in place.
fn fingerprint(root: &Path) -> Option<String> {
    let mut held = Vec::new();
    for name in STAMPS {
        if let Ok(bytes) = std::fs::read(root.join(name)) {
            held.extend_from_slice(name.as_bytes());
            held.push(0);
            held.extend(bytes);
            held.push(0);
        }
    }
    (!held.is_empty()).then(|| mentis_record::sha256_hex(&held))
}

fn commit_of(build: Option<&Py>) -> Py {
    build
        .and_then(|build| build.get("commit"))
        .filter(|commit| commit.truthy())
        .cloned()
        .unwrap_or(Py::None)
}

/// `identity._tree()` of an installed build.
fn tree(build: Option<&Py>) -> Vec<(String, Py)> {
    let commit = commit_of(build);
    let why = if commit == Py::None {
        Py::str(INSTALLED)
    } else {
        Py::None
    };
    [
        ("commit", commit),
        ("commit_why_not", why),
        ("dirty", Py::None),
        ("dirty_why_not", Py::str(INSTALLED)),
        ("untracked", Py::None),
    ]
    .into_iter()
    .map(|(name, value)| (name.to_owned(), value))
    .collect()
}

fn extend(mut fields: Vec<(String, Py)>, more: Vec<(&str, Py)>) -> Py {
    fields.extend(
        more.into_iter()
            .map(|(name, value)| (name.to_owned(), value)),
    );
    Py::Dict(fields)
}

/// Where this server answers, as Python reads its own URL (`answers_at`).
fn host_and_port(answers_at: &str) -> (Py, Py) {
    let after = answers_at
        .rsplit_once("//")
        .map_or(answers_at, |(_, after)| after);
    let (host, port) = after.split_once(':').unwrap_or((after, ""));
    (
        if host.is_empty() {
            Py::None
        } else {
            Py::str(host)
        },
        if !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()) {
            Py::int(port)
        } else {
            Py::None
        },
    )
}

/// What changes between two requests.
pub(super) struct Now<'a> {
    pub answers_at: &'a str,
    pub workspace: &'a Path,
    pub brain: &'a Path,
    pub corpus_id: &'a str,
    pub draining: Py,
}

impl Identity {
    pub(super) fn at_start() -> Self {
        Self::of(application_root())
    }

    fn of(root: Option<PathBuf>) -> Self {
        Self {
            started_at: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0.0, |since| since.as_secs_f64()),
            build: root.as_deref().and_then(build),
            stamps: root.as_deref().and_then(fingerprint),
            root,
        }
    }

    /// When this server process started (seconds since the epoch).
    pub(super) fn started_at(&self) -> f64 {
        self.started_at
    }

    fn release(&self) -> Py {
        match (&self.build, &self.root) {
            (Some(build), Some(root)) => {
                let mut release = build.clone();
                release.set("path", Py::str(root.display().to_string()));
                release
            }
            _ => Py::None,
        }
    }

    /// An exposed server's answer to a caller with no owner session: which release and commit it
    /// runs and whether it is draining, and nothing else.
    pub(super) fn probe(&self, draining: Py) -> Py {
        let build = self.build.as_ref();
        let release = build
            .and_then(|build| build.get("release"))
            .cloned()
            .unwrap_or(Py::None);
        let commit = build
            .and_then(|build| build.get("commit"))
            .cloned()
            .unwrap_or(Py::None);
        pyjson::dict([
            (
                "release",
                pyjson::dict([("release", release), ("commit", commit)]),
            ),
            ("code", pyjson::dict([("commit", commit_of(build))])),
            ("draining", draining),
            ("owner_session_required", Py::Bool(true)),
        ])
    }

    pub(super) fn answer(&self, now: Now<'_>) -> Py {
        let (host, port) = host_and_port(now.answers_at);
        let root = Py::opt_str(
            self.root
                .as_deref()
                .map(|root| root.display().to_string())
                .as_deref(),
        );
        let build = self.build.as_ref();
        let current = self.root.as_deref().and_then(|root| self::build(root));
        let stamps = self.root.as_deref().and_then(fingerprint);
        let (changed, why_not) = match (&self.stamps, &stamps) {
            (Some(start), Some(now)) => (Py::Bool(start != now), Py::None),
            _ => (Py::None, Py::str("there is no build stamp to compare")),
        };
        let (start, here) = (commit_of(build), commit_of(current.as_ref()));
        let differs = if start == Py::None || here == Py::None {
            Py::None
        } else {
            Py::Bool(start != here)
        };
        let code = extend(
            tree(build),
            vec![
                ("subject", Py::None),
                ("branch_at_start", Py::None),
                ("root", root.clone()),
                ("repository", root),
                ("observed", Py::str(AT_START)),
            ],
        );
        let checkout = extend(
            tree(current.as_ref()),
            vec![
                ("differs_from_start", differs),
                ("code_scope", Py::str(STAMPS.join(", "))),
                ("code_changed_since_start", changed),
                ("code_changed_why_not", why_not),
                // A compiled program loads none of its code after it starts.
                ("loaded_after_start", Py::List(Vec::new())),
                ("loaded_after_start_why_not", Py::None),
                ("observed", Py::str(NOW)),
            ],
        );
        pyjson::dict([
            (
                "process",
                pyjson::dict([
                    ("pid", Py::int(std::process::id())),
                    ("started_at", Py::Float(self.started_at)),
                    // No Python runs in this server.
                    ("python", Py::None),
                    ("host", host),
                    ("port", port),
                ]),
            ),
            ("code", code),
            ("checkout_now", checkout),
            ("release", self.release()),
            ("release_why_not", Py::None),
            ("workspace", Py::str(now.workspace.display().to_string())),
            ("corpus", Py::str(now.brain.display().to_string())),
            ("not_claimed", Py::str(NOT_CLAIMED)),
            ("corpus_id", Py::str(now.corpus_id)),
            ("draining", now.draining),
        ])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(name: &str, stamps: &[(&str, &str)]) -> PathBuf {
        let root = std::env::temp_dir().join(format!("npcli-server-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        for (file, text) in stamps {
            std::fs::write(root.join(file), text).unwrap();
        }
        root
    }

    fn now(identity: &Identity) -> Py {
        identity.answer(Now {
            answers_at: "http://127.0.0.1:8760",
            workspace: Path::new("w"),
            brain: Path::new("b"),
            corpus_id: "c",
            draining: Py::None,
        })
    }

    #[test]
    fn a_package_says_its_version_and_notices_another_put_in_its_place() {
        let root = at(
            "package",
            &[("MENTIS-PACKAGE.json", r#"{"format":1,"version":"1.0"}"#)],
        );
        let identity = Identity::of(Some(root.clone()));
        let said = now(&identity);
        let release = said.get("release").unwrap();
        assert_eq!(release.get("version"), Some(&Py::str("1.0")));
        assert_eq!(release.get("commit"), Some(&Py::None));
        assert_eq!(
            said.get("code").unwrap().get("commit_why_not"),
            Some(&Py::str(INSTALLED))
        );
        assert_eq!(
            said.get("process").unwrap().get("port"),
            Some(&Py::int(8760))
        );
        let changed = |said: &Py| {
            said.get("checkout_now")
                .unwrap()
                .get("code_changed_since_start")
                .cloned()
        };
        assert_eq!(changed(&said), Some(Py::Bool(false)));
        std::fs::write(
            root.join("MENTIS-PACKAGE.json"),
            r#"{"format":1,"version":"1.1"}"#,
        )
        .unwrap();
        assert_eq!(changed(&now(&identity)), Some(Py::Bool(true)));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_stamped_build_says_its_commit_and_a_probe_says_only_that() {
        let root = at(
            "stamped",
            &[("BUILD.json", r#"{"commit":"abc","release":"r1"}"#)],
        );
        let identity = Identity::of(Some(root.clone()));
        let said = now(&identity);
        assert_eq!(
            said.get("code").unwrap().get("commit"),
            Some(&Py::str("abc"))
        );
        assert_eq!(
            said.get("checkout_now").unwrap().get("differs_from_start"),
            Some(&Py::Bool(false))
        );
        assert_eq!(
            identity.probe(Py::None).dumps(),
            r#"{"release": {"release": "r1", "commit": "abc"}, "code": {"commit": "abc"}, "draining": null, "owner_session_required": true}"#
        );
        std::fs::remove_dir_all(root).unwrap();
    }
}
