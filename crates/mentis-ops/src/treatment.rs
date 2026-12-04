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

/// `artifacts.SVG`.
pub const SVG: &str = "image/svg+xml";

/// `_SVG_LOOSE`: claims that say nothing against a `.svg` name (`None` is an unmade claim).
const SVG_LOOSE: [&str; 3] = ["application/octet-stream", "text/xml", "application/xml"];

/// `_svg_root(data)`: whether the document's first element is `<svg`, after a byte order mark,
/// white space, `<?...?>`, comments and a DOCTYPE. One pass, whatever the bytes.
pub fn svg_root(data: &[u8]) -> bool {
    let past = |from: usize, end: &[u8]| {
        data[from..].windows(end.len()).position(|w| w == end).map(|at| from + at + end.len())
    };
    let mut at = if data.starts_with(b"\xef\xbb\xbf") { 3 } else { 0 };
    loop {
        while data.get(at).is_some_and(|b| matches!(b, b' ' | b'\t' | b'\r' | b'\n')) {
            at += 1;
        }
        let rest = &data[at..];
        let next = if rest.starts_with(b"<?") {
            past(at + 2, b"?>")
        } else if rest.starts_with(b"<!--") {
            past(at + 4, b"-->")
        } else if rest.starts_with(b"<!DOCTYPE") {
            // An internal subset holds `>`s of its own: it ends at its `]`.
            match rest.iter().position(|b| matches!(b, b'[' | b'>')) {
                Some(open) if rest[open] == b'[' => past(at + open, b"]").and_then(|c| past(c, b">")),
                Some(close) => Some(at + close + 1),
                None => None,
            }
        } else {
            return rest.starts_with(b"<svg")
                && rest.get(4).is_some_and(|b| matches!(b, b' ' | b'\t' | b'\r' | b'\n' | b'/' | b'>'));
        };
        match next {
            Some(next) => at = next,
            None => return false,
        }
    }
}

/// `artifacts.pictured(d)`'s decision: whether the owner is served these text bytes as an SVG
/// picture. By the bytes' root element, and only where the sender claimed SVG, or made no telling
/// claim and named the file `.svg`. **Not part of [`treat`]:** an agent reads SVG as the text it
/// is, and a Turn part's type is unchanged. What keeps a hostile one from running anything is the
/// artifact route's `Content-Security-Policy: sandbox; default-src 'none'`, on every answer.
pub fn picture(data: &[u8], treated: Treatment, claim: Option<&str>, name: Option<&str>) -> Option<Treatment> {
    let said = claim == Some(SVG)
        || (claim.is_none_or(|c| SVG_LOOSE.contains(&c))
            && name.is_some_and(|n| {
                let n = n.as_bytes();
                n.len() >= 4 && n[n.len() - 4..].eq_ignore_ascii_case(b".svg")
            }));
    (treated.view == "text" && said && svg_root(data)).then_some(Treatment {
        content_type: SVG,
        view: "image",
        disposition: "inline",
        ext: ".svg",
    })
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

    #[test]
    fn an_svg_is_a_picture_by_its_root_element_and_a_claim_or_name_that_allows_it() {
        for yes in [
            "<svg/>",
            "\u{feff}  <?xml version=\"1.0\"?>\n<!-- a > b -->\n<svg xmlns=\"http://www.w3.org/2000/svg\">",
            "<!DOCTYPE svg PUBLIC \"a\" \"b\">\n<svg >",
            "<!DOCTYPE svg [ <!ENTITY a \"b\"> ]>\n<svg>",
        ] {
            assert!(svg_root(yes.as_bytes()), "{yes}");
        }
        for no in [
            "", "<svgx>", "<svg", "words <svg>", "<html><svg/></html>", "<!-- <svg>", "<?xml <svg>",
            "<!DOCTYPE svg [ <svg>", "<SVG>", "<!DOCTYPE",
        ] {
            assert!(!svg_root(no.as_bytes()), "{no}");
        }
        let data = b"<svg/>";
        let of = |claim: Option<&str>, name: Option<&str>| {
            picture(data, treat(data, claim), claim, name).map(|t| (t.content_type, t.view))
        };
        let drawn = Some((SVG, "image"));
        assert_eq!(of(Some(SVG), None), drawn);
        assert_eq!(of(Some("application/octet-stream"), Some("a.SVG")), drawn);
        assert_eq!(of(None, Some("a.svg")), drawn);
        assert_eq!(of(None, Some("a.txt")), None);
        assert_eq!(of(Some("text/plain"), Some("a.svg")), None);
        assert_eq!(of(Some("text/html"), Some("a.svg")), None);
        assert_eq!(of(Some("application/octet-stream"), None), None);
    }
}
