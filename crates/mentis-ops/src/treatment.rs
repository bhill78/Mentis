//! `artifacts.treatment(data, claimed)`: what held bytes are served as, and how they may be drawn.
//! One copy for every reader: the agent door's `read_artifact` (`mentis-server`'s `artifacts`) and
//! the owner's `GET /api/artifacts/<ref>` ([`crate::object_reads::artifact_served`]).
//!
//! A type is taken from the bytes' own signature, never from the sender's claim: the claim is
//! recorded (`claimed`, `agrees`) and only chooses between text views.

use crate::pyjson::{Py, dict};
use crate::python;

const SIGNATURES: [(&[u8], &str); 5] = [
    (b"\x89PNG\r\n\x1a\n", "image/png"),
    (b"\xff\xd8\xff", "image/jpeg"),
    (b"GIF87a", "image/gif"),
    (b"GIF89a", "image/gif"),
    (b"%PDF-", "application/pdf"),
];

/// `_signature(data)`: the type the bytes' own signature says. WebP is a RIFF container, told by
/// two marks rather than a prefix.
pub fn signature(data: &[u8]) -> Option<&'static str> {
    for (sig, ctype) in SIGNATURES {
        if data.starts_with(sig) {
            return Some(ctype);
        }
    }
    if data.len() >= 12 && &data[..4] == b"RIFF" && &data[8..12] == b"WEBP" {
        return Some("image/webp");
    }
    None
}

/// `_is_text(data)`: no NUL, and UTF-8.
pub fn is_text(data: &[u8]) -> bool {
    !data.contains(&0) && std::str::from_utf8(data).is_ok()
}

/// A claim Python would decide differently, or not at all: `(claimed or "").split(...)` of a value
/// that isn't text raises, and a character whose case the two tables disagree on is Python's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Undecided(pub &'static str);

/// `(claimed or "").split(";")[0].strip().lower() or None`.
pub fn claim(claimed: &Py) -> Result<Option<String>, Undecided> {
    if !claimed.truthy() {
        return Ok(None);
    }
    let Some(text) = claimed.as_str() else {
        return Err(Undecided("a claimed media type that isn't text"));
    };
    let first = text.split(';').next().unwrap_or("");
    let lowered = python::lower(python::strip(first))
        .ok_or(Undecided("a claimed media type whose case Python decides"))?;
    Ok((!lowered.is_empty()).then_some(lowered))
}

/// What `treatment` decides from the bytes and the decided claim.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Treatment {
    pub content_type: &'static str,
    /// `image | pdf | html | markdown | text | download`.
    pub view: &'static str,
    /// `inline`, or `attachment` for a PDF (a viewer is a program) and for bytes that aren't text.
    pub disposition: &'static str,
    pub ext: &'static str,
}

/// `treatment(data, claimed)` without `claimed` and `agrees`: for bytes with a signature the claim
/// is never read, so a caller may decide it only when [`signature`] says none.
pub fn treat(data: &[u8], claim: Option<&str>) -> Treatment {
    if let Some(ctype) = signature(data) {
        let ext = match ctype {
            "image/png" => ".png",
            "image/jpeg" => ".jpg",
            "image/gif" => ".gif",
            "image/webp" => ".webp",
            _ => ".pdf",
        };
        let view = if ctype == "application/pdf" { "pdf" } else { "image" };
        return Treatment {
            content_type: ctype,
            view,
            disposition: if view == "pdf" { "attachment" } else { "inline" },
            ext,
        };
    }
    if is_text(data) {
        let (view, ext) = match claim {
            Some("text/html" | "application/xhtml+xml") => ("html", ".html.txt"),
            Some("text/markdown" | "text/x-markdown") => ("markdown", ".md"),
            _ => ("text", ".txt"),
        };
        return Treatment {
            content_type: "text/plain; charset=utf-8",
            view,
            disposition: "inline",
            ext,
        };
    }
    Treatment {
        content_type: "application/octet-stream",
        view: "download",
        disposition: "attachment",
        ext: ".bin",
    }
}

/// `treatment(data, claimed)`, the whole dict, in Python's key order.
pub fn treatment(data: &[u8], claimed: &Py) -> Result<(Treatment, Py), Undecided> {
    let claim = claim(claimed)?;
    let treated = treat(data, claim.as_deref());
    let agrees = match treated.view {
        "image" | "pdf" => claim.as_deref() == Some(treated.content_type),
        "download" => false,
        _ => match claim.as_deref() {
            None => true,
            Some(c) => {
                c.starts_with("text/")
                    || matches!(c, "application/json" | "image/svg+xml" | "application/xhtml+xml")
            }
        },
    };
    let as_dict = dict([
        ("content_type", Py::str(treated.content_type)),
        ("view", Py::str(treated.view)),
        ("disposition", Py::str(treated.disposition)),
        ("ext", Py::str(treated.ext)),
        ("claimed", claim.map_or(Py::None, Py::Str)),
        ("agrees", Py::Bool(agrees)),
    ]);
    Ok((treated, as_dict))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_signature_wins_over_the_claim_and_a_claim_only_picks_a_text_view() {
        let png = b"\x89PNG\r\n\x1a\nrest";
        let (t, d) = treatment(png, &Py::str("text/html")).unwrap();
        assert_eq!((t.content_type, t.view, t.disposition), ("image/png", "image", "inline"));
        assert_eq!(d.get("agrees"), Some(&Py::Bool(false)));
        let (t, d) = treatment(b"<b>x</b>", &Py::str(" Text/HTML ; charset=x")).unwrap();
        assert_eq!((t.view, t.ext), ("html", ".html.txt"));
        assert_eq!(d.get("claimed"), Some(&Py::str("text/html")));
        assert_eq!(d.get("agrees"), Some(&Py::Bool(true)));
        let (t, d) = treatment(b"%PDF-1", &Py::None).unwrap();
        assert_eq!((t.view, t.disposition), ("pdf", "attachment"));
        assert_eq!(d.get("claimed"), Some(&Py::None));
        let (t, _) = treatment(b"\xff\x00", &Py::str("")).unwrap();
        assert_eq!((t.view, t.ext), ("download", ".bin"));
        assert!(treatment(b"x", &Py::Int("3".into())).is_err());
    }
}
