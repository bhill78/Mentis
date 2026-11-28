//! **Run on the Windows host at TEST verification** (ignored elsewhere and by default):
//!
//! ```text
//! cargo test -p mentis-ops --test windows_paths -- --ignored
//! ```
//!
//! What `hostpath` and `consent` keep forwarding until the Windows test passes there
//! (`hostpath::WINDOWS_UNVERIFIED_FORWARD`): a path the OS can't resolve to its end, which Python
//! goes on to read by hand (`_readlink_deep`), and a non-ASCII path, whose case `LCMapStringEx`
//! folds. It compares what this build would say with the forward off ([`norm_as_built`]) with the
//! host's own Python (`operations.norm`). When it passes on Windows, set the flag to `false` in the
//! same change. The research-word forward is checked on every OS by the second test, and stays.

#[path = "../../mentis-rules/tests/support/mod.rs"]
mod support;

use serde_json::Value as Json;

fn python(script: &str, args: &[String]) -> Json {
    let done = support::python()
        .arg("-c")
        .arg(script)
        .args(args)
        .output()
        .expect("Python starts");
    assert!(
        done.status.success(),
        "{}",
        String::from_utf8_lossy(&done.stderr)
    );
    serde_json::from_slice(&done.stdout).unwrap()
}

#[cfg(windows)]
#[test]
#[ignore = "Windows host, at TEST verification"]
fn windows_norm_is_python_s_for_unresolved_links_and_non_ascii_paths() {
    use mentis_ops::hostpath::{Flavour, norm_as_built};
    let root = std::env::temp_dir().join(format!("windows-paths-{}", std::process::id()));
    let real = root.join("Real Dir");
    let wide = root.join("Ünïcode İ ſ Ω");
    std::fs::create_dir_all(&real).unwrap();
    std::fs::create_dir_all(&wide).unwrap();
    // a directory link, where the account may make one; a dangling one after its target goes
    let link = root.join("link");
    let dangling = root.join("dangling");
    let gone = root.join("gone");
    std::fs::create_dir_all(&gone).unwrap();
    let linked = std::os::windows::fs::symlink_dir(&real, &link).is_ok()
        && std::os::windows::fs::symlink_dir(&gone, &dangling).is_ok();
    std::fs::remove_dir(&gone).unwrap();
    let mut paths: Vec<String> = vec![
        real.display().to_string(),
        real.display().to_string().replace('\\', "/").to_uppercase(),
        real.join("not").join("there").display().to_string(),
        wide.display().to_string(),
        wide.join("Not There ÄÖ").display().to_string(),
        "C:\\".to_owned(),
        "c:/Windows/../Windows/System32".to_owned(),
    ];
    if linked {
        paths.push(link.join("below").display().to_string());
        paths.push(dangling.display().to_string());
        paths.push(dangling.join("below").display().to_string());
    } else {
        eprintln!("no symlink privilege here: the link cases are not checked");
    }
    let theirs = python(
        "import json, sys\nfrom mentis.operations import norm\n\
         print(json.dumps([norm(p) for p in json.loads(sys.argv[1])]))",
        &[serde_json::to_string(&paths).unwrap()],
    );
    for (i, p) in paths.iter().enumerate() {
        let ours = norm_as_built(Flavour::Nt, p).unwrap_or_else(|e| panic!("{p}: {e:?}"));
        assert_eq!(Json::String(ours), theirs[i], "{p}");
    }
    let _ = std::fs::remove_dir_all(&root);
}

/// Not Windows-specific, and run everywhere: Rust's `is_alphanumeric` is not Python's `\w` (a
/// combining mark such as U+0345 is a letter to one and not the other), so the forward beside a
/// non-ASCII letter stays. Every case where the unguarded reading disagrees with Python is one the
/// guarded reading forwards.
#[test]
fn research_words_beside_non_ascii_letters_forward_where_rust_would_disagree() {
    use mentis_ops::consent::{research_asked, research_asked_as_built};
    let mut words: Vec<String> = Vec::new();
    for c in [
        'é', 'Ω', 'ß', 'ı', 'ſ', '中', '٣', 'Ⅻ', '\u{345}', '\u{301}', '\u{24b6}', '\u{2160}',
        '\u{a0}', '—', '’', 'ǅ', 'ª',
    ] {
        words.push(format!("{c}research"));
        words.push(format!("research{c}"));
        words.push(format!("x {c}latest{c} y"));
    }
    let theirs = python(
        "import json, sys\nfrom mentis.operational.consent import RESEARCH_ASKED\n\
         print(json.dumps([(lambda m: m.group(0) if m else None)(RESEARCH_ASKED.search(w))\n\
                           for w in json.loads(sys.argv[1])]))",
        &[serde_json::to_string(&words).unwrap()],
    );
    let mut disagreed = 0;
    for (i, w) in words.iter().enumerate() {
        let guarded = research_asked(w);
        if serde_json::json!(research_asked_as_built(w)) != theirs[i] {
            disagreed += 1;
            assert!(
                guarded.is_err(),
                "{w:?}: Rust would disagree and does not forward"
            );
        }
        if let Ok(said) = guarded {
            assert_eq!(serde_json::json!(said), theirs[i], "{w:?}");
        }
    }
    assert!(disagreed > 0, "U+0345 is a case they disagree on");
}
