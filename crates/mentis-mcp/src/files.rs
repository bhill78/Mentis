//! The two operations that carry bytes, handled on the worker's side of the wire, as
//! `worker._read_for_return` and `worker._materialise` do: what crosses to the owner is bytes and a
//! digest, never a path to be followed, and what arrives is written under a name Mentis chose.

use std::fs;
use std::path::{Component, Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::pyjson::{self, V};
use crate::wire::Failure;

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    hex(Sha256::digest(bytes).as_slice())
}

fn refused(words: String) -> Failure {
    Failure::NotPermitted {
        said: words,
        fields: None,
    }
}

/// `os.path.realpath`: links resolved where the path exists, the rest normalised onto it.
pub fn realpath(path: &Path) -> PathBuf {
    if let Ok(found) = fs::canonicalize(path) {
        return plain(found);
    }
    let mut parts = path.components();
    let Some(last) = parts.next_back() else {
        return path.to_path_buf();
    };
    let parent = parts.as_path();
    if parent.as_os_str().is_empty() {
        return path.to_path_buf();
    }
    let base = realpath(parent);
    match last {
        Component::ParentDir => base.parent().map_or(base.clone(), Path::to_path_buf),
        Component::CurDir => base,
        other => base.join(other.as_os_str()),
    }
}

/// `canonicalize` gives Windows' verbatim form, which `realpath` does not.
fn plain(found: PathBuf) -> PathBuf {
    let text = found.to_string_lossy();
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        return PathBuf::from(format!(r"\\{rest}"));
    }
    if let Some(rest) = text.strip_prefix(r"\\?\") {
        return PathBuf::from(rest);
    }
    found
}

/// `os.path.commonpath([real, root]) == root`, case-folded on Windows as `normcase` does.
fn under(real: &Path, root: &Path) -> bool {
    let fold = |p: &Path| -> Vec<String> {
        p.components()
            .map(|c| {
                let t = c.as_os_str().to_string_lossy().into_owned();
                if cfg!(windows) {
                    t.to_lowercase().replace('/', "\\")
                } else {
                    t
                }
            })
            .collect()
    };
    let (real, root) = (fold(real), fold(root));
    real.len() >= root.len() && real[..root.len()] == root[..]
}

pub fn text_of(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// `_read_for_return(args, workroot, also, bounded=...)`: the request `return_artifact` sends
/// instead of `args`. A hand-started session's (`bounded` false) is resolved against the directory
/// it started in and must still be one regular file within the cap, but is not held inside that
/// directory: a starting directory is context, not a limit (`docs/execution.md`).
pub fn read_for_return(
    args: &V,
    workroot: &Path,
    also: Option<&Path>,
    max_bytes: u64,
    bounded: bool,
) -> Result<V, Failure> {
    let asked = match args.get("path") {
        Some(v) if v.truthy() => pyjson::py_str(v),
        _ => String::new(),
    };
    if asked.is_empty() {
        return Err(refused("return_artifact needs the path of a file".into()));
    }
    let real = realpath(&workroot.join(&asked));
    let inside = !bounded || under(&real, workroot) || also.is_some_and(|p| under(&real, p));
    let quoted = pyjson::repr(&asked);
    if !inside {
        let project = also.map_or(String::new(), |p| {
            format!(" and the project {}", text_of(p))
        });
        return Err(refused(format!(
            "{quoted} is outside this worker's directory ({}{project}); only files made there can \
             be returned",
            text_of(workroot)
        )));
    }
    if !real.is_file() {
        return Err(refused(format!("{quoted} is not a regular file")));
    }
    let size = fs::metadata(&real).map(|m| m.len()).unwrap_or(0);
    if size > max_bytes {
        return Err(refused(format!(
            "{quoted} is {size} bytes; the cap is {max_bytes}"
        )));
    }
    let data = fs::read(&real).map_err(|e| Failure::Other {
        class: "OSError",
        words: e.to_string(),
    })?;
    let name = real
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let field = |k: &str| args.get(k).cloned().unwrap_or(V::Null);
    let mut sent = vec![
        (u("claimed_path"), pyjson::s(&text_of(&real))),
        (u("claimed_name"), pyjson::s(&name)),
        (u("media_type"), field("media_type")),
        (u("because"), field("because")),
        (u("sha256"), pyjson::s(&sha256_hex(&data))),
        (u("bytes_b64"), pyjson::s(&b64encode(&data))),
    ];
    // The key the bridge gave this write goes with it: a return is a keyed write, and the door
    // refuses one without its key ("a write with no op_key").
    if let Some(key) = args.get("op_key") {
        sent.push((u("op_key"), key.clone()));
    }
    Ok(V::Dict(sent))
}

fn u(text: &str) -> Vec<u16> {
    text.encode_utf16().collect()
}

fn key_error(key: &str) -> Failure {
    Failure::Other {
        class: "KeyError",
        words: pyjson::repr(key),
    }
}

fn need_text(got: &V, key: &str) -> Result<String, Failure> {
    match got.get(key) {
        Some(V::Str(units)) => Ok(String::from_utf16_lossy(units)),
        Some(_) => Err(Failure::Other {
            class: "TypeError",
            words: format!("{key} is not text"),
        }),
        None => Err(key_error(key)),
    }
}

/// `_materialise(got, workroot)`: what to tell the worker, and the bytes.
pub fn materialise(got: &V, workroot: &Path) -> Result<(V, Vec<u8>), Failure> {
    if !got.is_dict() {
        return Err(Failure::Other {
            class: "TypeError",
            words: "the answer to read_artifact is not an object".into(),
        });
    }
    let data = b64decode(&need_text(got, "bytes_b64")?).ok_or_else(|| Failure::Other {
        class: "Error",
        words: "Incorrect padding".into(),
    })?;
    let digest = need_text(got, "digest")?;
    if sha256_hex(&data) != digest {
        return Err(Failure::Other {
            class: "ValueError",
            words: "the bytes that arrived do not match their digest".into(),
        });
    }
    let ext = need_text(got, "ext")?;
    let place = workroot.join(".mentis-artifacts");
    let io = |e: std::io::Error| Failure::Other {
        class: "OSError",
        words: e.to_string(),
    };
    fs::create_dir_all(&place).map_err(io)?;
    let first: String = digest.chars().take(16).collect();
    let path = place.join(format!("{first}{ext}"));
    fs::write(&path, &data).map_err(io)?;
    let mut meta = V::Dict(Vec::new());
    for k in [
        "ref",
        "digest",
        "size",
        "view",
        "served_as",
        "name_metadata",
        "door",
        "note",
    ] {
        meta.set(k, got.get(k).cloned().unwrap_or(V::Null));
    }
    for k in ["collection", "collection_name", "key", "deleted"] {
        if let Some(v) = got.get(k) {
            meta.set(k, v.clone());
        }
    }
    meta.set("path", pyjson::s(&text_of(&path)));
    Ok((meta, data))
}

const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

pub fn b64encode(data: &[u8]) -> String {
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(ALPHABET[((n >> (18 - 6 * i)) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// `base64.b64decode(text)`: characters outside the alphabet are discarded, padding is required.
pub fn b64decode(text: &str) -> Option<Vec<u8>> {
    let kept: Vec<u8> = text
        .bytes()
        .filter(|b| ALPHABET.contains(b) || *b == b'=')
        .collect();
    let body: Vec<u8> = kept.iter().copied().take_while(|b| *b != b'=').collect();
    let pads = kept.len() - body.len();
    if !(body.len() + pads).is_multiple_of(4) && !body.len().is_multiple_of(4) {
        return None;
    }
    if body.len() % 4 == 1 {
        return None;
    }
    let mut out = Vec::with_capacity(body.len() * 3 / 4);
    let mut acc = 0u32;
    let mut bits = 0;
    for b in body {
        let v = ALPHABET.iter().position(|a| *a == b)? as u32;
        acc = (acc << 6) | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_both_ways() {
        for data in [&b""[..], b"f", b"fo", b"foo", b"foob", b"fooba", b"foobar"] {
            assert_eq!(b64decode(&b64encode(data)).unwrap(), data);
        }
        assert_eq!(b64encode(b"foobar"), "Zm9vYmFy");
        assert_eq!(b64encode(b"fo"), "Zm8=");
    }

    /// accept6 D1: the body sent instead of the agent's arguments keeps the write's `op_key`; the
    /// door (`front/door.rs artifact_answer`) refuses a return without one.
    #[test]
    fn a_return_keeps_its_op_key() {
        let work = std::env::temp_dir().join(format!("mentis-mcp-return-{}", std::process::id()));
        let _ = fs::remove_dir_all(&work);
        fs::create_dir_all(&work).unwrap();
        fs::write(work.join("drawing.svg"), b"<svg xmlns='http://www.w3.org/2000/svg'/>").unwrap();
        let work = realpath(&work);
        let args = V::Dict(vec![
            (u("path"), pyjson::s("drawing.svg")),
            (u("media_type"), pyjson::s("image/svg+xml")),
            (u("op_key"), pyjson::s("k-1")),
        ]);
        let sent = read_for_return(&args, &work, None, 1 << 20, true).unwrap();
        assert_eq!(sent.get("op_key").and_then(V::as_text).as_deref(), Some("k-1"));
        assert!(sent.get("path").is_none(), "the path is not sent as a path to follow");
        let unkeyed = V::Dict(vec![(u("path"), pyjson::s("drawing.svg"))]);
        let sent = read_for_return(&unkeyed, &work, None, 1 << 20, true).unwrap();
        assert!(sent.get("op_key").is_none());
        let _ = fs::remove_dir_all(&work);
    }

    /// Agent accessibility D3b: a run is held to its directory; a hand-started session's path is
    /// resolved against where it started and read wherever it is, a regular file within the cap.
    #[test]
    fn a_session_returns_a_file_outside_where_it_started() {
        let base = std::env::temp_dir().join(format!("mentis-mcp-session-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let (work, elsewhere) = (base.join("started-here"), base.join("elsewhere"));
        fs::create_dir_all(&work).unwrap();
        fs::create_dir_all(&elsewhere).unwrap();
        fs::write(elsewhere.join("a.txt"), b"outside").unwrap();
        let work = realpath(&work);
        let args = V::Dict(vec![(u("path"), pyjson::s("../elsewhere/a.txt"))]);
        assert!(read_for_return(&args, &work, None, 1 << 20, true).is_err());
        let sent = read_for_return(&args, &work, None, 1 << 20, false).unwrap();
        let b64 = sent.get("bytes_b64").and_then(V::as_text).unwrap();
        assert_eq!(b64decode(&b64).unwrap(), b"outside");
        let dir = V::Dict(vec![(u("path"), pyjson::s("../elsewhere"))]);
        assert!(read_for_return(&dir, &work, None, 1 << 20, false).is_err());
        assert!(read_for_return(&args, &work, None, 3, false).is_err(), "the cap holds");
        let _ = fs::remove_dir_all(&base);
    }
}
