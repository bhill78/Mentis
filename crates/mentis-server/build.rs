use std::path::{Path, PathBuf};

fn git_dirs(root: &Path) -> Option<(PathBuf, PathBuf)> {
    let dot = root.join(".git");
    let own = if dot.is_dir() {
        dot
    } else {
        let line = std::fs::read_to_string(dot).ok()?;
        root.join(line.trim().strip_prefix("gitdir:")?.trim()).canonicalize().ok()?
    };
    let common = std::fs::read_to_string(own.join("commondir")).ok()
        .map(|p| own.join(p.trim())).and_then(|p| p.canonicalize().ok())
        .unwrap_or_else(|| own.clone());
    Some((own, common))
}

fn commit(root: &Path) -> Option<String> {
    let (own, common) = git_dirs(root)?;
    let head = std::fs::read_to_string(own.join("HEAD")).ok()?;
    // A detached checkout moves by rewriting HEAD itself; without this the embedded id goes stale.
    println!("cargo:rerun-if-changed={}", own.join("HEAD").display());
    let Some(reference) = head.trim().strip_prefix("ref: ") else {
        return Some(head.trim().to_owned());
    };
    for dir in [&own, &common] {
        if let Ok(value) = std::fs::read_to_string(dir.join(reference)) {
            println!("cargo:rerun-if-changed={}", dir.join(reference).display());
            return Some(value.trim().to_owned());
        }
    }
    std::fs::read_to_string(common.join("packed-refs")).ok()?.lines().find_map(|line| {
        let (oid, name) = line.split_once(' ')?;
        (name == reference).then(|| oid.to_owned())
    })
}

/// A builder's own word for the commit, for a tree without `.git` (the release tool builds from
/// `git archive`): 40 hex digits or nothing. A checkout's own HEAD always wins over it.
fn given() -> Option<String> {
    println!("cargo:rerun-if-env-changed=MENTIS_BUILD_COMMIT");
    let value = std::env::var("MENTIS_BUILD_COMMIT").ok()?.trim().to_ascii_lowercase();
    (value.len() == 40 && value.bytes().all(|b| b.is_ascii_hexdigit())).then_some(value)
}

fn main() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let found = match git_dirs(&root) {
        Some(_) => commit(&root),
        None => given(),
    };
    if let Some(commit) = found.filter(|c| c.len() == 40) {
        println!("cargo:rustc-env=MENTIS_BUILD_COMMIT={commit}");
    }
}
