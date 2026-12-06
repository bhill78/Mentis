//! Workspace resolution on the selected execution node.
//!
//! A server must never call `realpath` on a remote node's path. Local paths retain Python's
//! existing absolute-directory check. Remote paths are checked lexically against the linked
//! node's declared flavour and workspace roots; MARS on that node remains the authority on cwd
//! existence and access when it opens the session.

use std::path::{Component, Path, PathBuf};

use super::{LOCAL, NodeOffer, Placement};

pub fn resolve(
    offer: &NodeOffer,
    placement: &Placement,
    declared: Option<&str>,
    local_default: Option<&Path>,
) -> Result<String, String> {
    if offer.node != placement.node || offer.generation != placement.generation {
        return Err("workspace resolution needs the exact selected node generation".into());
    }
    if placement.node == LOCAL {
        let path = declared
            .map(PathBuf::from)
            .or_else(|| local_default.map(Path::to_path_buf))
            .ok_or_else(|| "the local execution node has no workspace".to_owned())?;
        return local(&path, REPOSITORY);
    }
    remote(offer, declared, REPOSITORY)
}

/// What a checked directory is, for the reason a node does not hold it.
pub const REPOSITORY: &str = "repository directory";
/// A directory the request's consent approves (distaccept F9).
pub const CONSENT_WORKSPACE: &str = "consent workspace";

/// Whether `offer`'s node holds the directory `declared` (`what` it is: [`REPOSITORY`] or
/// [`CONSENT_WORKSPACE`]), by the same checks
/// [`resolve`] applies once that node is selected: here, an existing absolute directory; on a
/// linked node, a path within a workspace root the node declared. Selection uses it so a request
/// that declares its repository is placed only on a node that holds it (accept6 D5), never on one
/// where the start is then refused. A consent workspace is checked the same way: the node's MARS
/// refuses a session whose consent names a directory it does not have (distaccept F9).
pub fn holds(offer: &NodeOffer, declared: &str, what: &str) -> Result<(), String> {
    if offer.node == LOCAL {
        local(Path::new(declared), what).map(|_| ())
    } else {
        remote(offer, Some(declared), what).map(|_| ())
    }
}

fn local(path: &Path, what: &str) -> Result<String, String> {
    if !path.is_absolute() || !path.is_dir() {
        return Err(format!(
            "this request declares the {what} {:?}, which is not an existing absolute directory on this machine",
            path.to_string_lossy()
        ));
    }
    Ok(normalize_local(path).to_string_lossy().into_owned())
}

fn remote(offer: &NodeOffer, declared: Option<&str>, what: &str) -> Result<String, String> {
    let facts = offer
        .facts
        .as_ref()
        .and_then(serde_json::Value::as_object)
        .ok_or_else(|| {
            format!(
                "execution node {} has not declared its workspace facts",
                offer.node
            )
        })?;
    let flavour = facts
        .get("flavour")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| {
            format!(
                "execution node {} has not declared its path flavour",
                offer.node
            )
        })?;
    let roots: Vec<&str> = facts
        .get("workspaces")
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(serde_json::Value::as_str)
        .filter(|root| !root.is_empty())
        .collect();
    if roots.is_empty() {
        return Err(format!(
            "execution node {} declares no workspace",
            offer.node
        ));
    }
    let selected = declared.unwrap_or(roots[0]);
    let normalized = normalize(selected, flavour)?;
    let inside = roots
        .iter()
        .any(|root| normalize(root, flavour).is_ok_and(|root| within(&normalized, &root, flavour)));
    if !inside {
        return Err(format!(
            "{what} {selected:?} is outside execution node {}'s declared workspaces",
            offer.node
        ));
    }
    Ok(normalized)
}

fn normalize_local(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                let _ = out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn normalize(path: &str, flavour: &str) -> Result<String, String> {
    match flavour {
        "posix" => {
            if !path.starts_with('/') {
                return Err(format!("{path:?} is not an absolute POSIX path"));
            }
            let mut parts = Vec::new();
            for part in path.split('/') {
                match part {
                    "" | "." => {}
                    ".." => {
                        if parts.pop().is_none() {
                            return Err(format!("{path:?} escapes the POSIX filesystem root"));
                        }
                    }
                    value => parts.push(value),
                }
            }
            Ok(format!("/{}", parts.join("/")))
        }
        "windows" => {
            let bytes = path.as_bytes();
            let absolute = (bytes.len() >= 3
                && bytes[0].is_ascii_alphabetic()
                && bytes[1] == b':'
                && matches!(bytes[2], b'\\' | b'/'))
                || path.starts_with("\\\\");
            if !absolute {
                return Err(format!("{path:?} is not an absolute Windows path"));
            }
            let replaced = path.replace('/', "\\");
            let mut parts = Vec::new();
            for part in replaced.split('\\') {
                match part {
                    "" | "." => {}
                    ".." => {
                        if parts.len() <= 1 {
                            return Err(format!("{path:?} escapes the Windows path root"));
                        }
                        parts.pop();
                    }
                    value => parts.push(value),
                }
            }
            Ok(if path.starts_with("\\\\") {
                format!("\\\\{}", parts.join("\\"))
            } else {
                parts.join("\\")
            })
        }
        other => Err(format!(
            "execution node declared unknown path flavour {other:?}"
        )),
    }
}

fn within(path: &str, root: &str, flavour: &str) -> bool {
    let (path, root) = if flavour == "windows" {
        (path.to_ascii_lowercase(), root.to_ascii_lowercase())
    } else {
        (path.to_owned(), root.to_owned())
    };
    path == root
        || path
            .strip_prefix(&root)
            .is_some_and(|tail| tail.starts_with(if flavour == "windows" { '\\' } else { '/' }))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn remote(flavour: &str, workspaces: &[&str]) -> (NodeOffer, Placement) {
        let node = "node-devbox".to_owned();
        (
            NodeOffer {
                node: node.clone(),
                generation: 7,
                facts: Some(json!({"flavour": flavour, "workspaces": workspaces,
                    "commit": super::super::build_commit()})),
                backends: vec![],
                capacity: json!({}),
                backends_error: None,
                capacity_error: None,
            },
            Placement {
                node,
                runtime: "codex".into(),
                generation: 7,
            },
        )
    }

    #[test]
    fn a_remote_default_and_declared_child_stay_on_the_node() {
        let (offer, placement) = remote("posix", &["/srv/work"]);
        assert_eq!(
            resolve(&offer, &placement, None, None).unwrap(),
            "/srv/work"
        );
        assert_eq!(
            resolve(&offer, &placement, Some("/srv/work/repo/../project"), None).unwrap(),
            "/srv/work/project"
        );
        assert!(
            resolve(&offer, &placement, Some("/etc"), None)
                .unwrap_err()
                .contains("outside")
        );
        assert!(
            resolve(&offer, &placement, Some(r"C:\repo"), None)
                .unwrap_err()
                .contains("POSIX")
        );
    }

    #[test]
    fn a_remote_node_without_workspace_fails_closed() {
        let (offer, placement) = remote("posix", &[]);
        assert!(
            resolve(&offer, &placement, None, None)
                .unwrap_err()
                .contains("no workspace")
        );
    }

    #[test]
    fn a_windows_node_compares_roots_case_insensitively() {
        let (offer, placement) = remote("windows", &[r"C:\Work"]);
        assert_eq!(
            resolve(&offer, &placement, Some(r"c:/work/repo"), None).unwrap(),
            r"c:\work\repo"
        );
        assert!(resolve(&offer, &placement, Some(r"D:\repo"), None).is_err());
    }

    #[test]
    fn local_resolution_requires_an_existing_absolute_directory() {
        let root = std::env::temp_dir();
        let offer = NodeOffer {
            node: LOCAL.into(),
            generation: 1,
            facts: None,
            backends: vec![],
            capacity: json!({}),
            backends_error: None,
            capacity_error: None,
        };
        let placement = Placement {
            node: LOCAL.into(),
            runtime: "codex".into(),
            generation: 1,
        };
        assert_eq!(
            resolve(&offer, &placement, None, Some(&root)).unwrap(),
            normalize_local(&root).to_string_lossy()
        );
        assert!(resolve(&offer, &placement, Some("not-absolute"), None).is_err());
    }
}
