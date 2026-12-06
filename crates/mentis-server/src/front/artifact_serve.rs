//! `GET /api/artifacts/<ref>[?describe=1]` (`_Handler._artifact`): the bytes behind a held
//! Admission, or why not, as its own answer, with the artifact routes' serving protections on every
//! answer.
//!
//! ```text
//!   404 unknown / 409 not-an-artifact, not-held / 410 purged
//!   500 held-but-missing, held-but-corrupt / 200 the VERIFIED bytes
//! ```
//!
//! `?describe=1` answers what stands behind the ref, verified, without the bytes and without its
//! `source`. The route's door ([`crate::handlers::Door::Artifact`]) is `do_GET`'s: the Host, the
//! private surface and the owner's read gate (the connection's, for every route), then a worker's
//! grant, refused here as `_artifact_send` refuses it. No client header is asked for.
//!
//! The answer's headers are Python's, in Python's order, which no other route shares: so the
//! connection sends what [`read`] prepares itself, rather than a [`Reply`].
//!
//! Reused: `mentis_ops::object_reads::artifact_served` (the `document` read's `describe`, indexed),
//! `mentis_ops::treatment` (one `treatment` for this and the agent door), and [`answers`].

use mentis_ops::OpError;
use mentis_ops::object_reads::{Served, artifact_served};
use mentis_ops::pyjson::Py;
use mentis_record::ReadClass;

use super::answers::{self, Written};
use crate::handlers::{Context, Reply};

/// Its name in the route tables and in [`crate::HANDLERS`].
pub const HANDLER: &str = "artifact-serve";
/// What is after this in the path is the ref.
pub const PREFIX: &str = "/api/artifacts/";

/// `_artifact_headers`, in its order.
const PROTECTIONS: [(&str, &str); 4] = [
    ("X-Content-Type-Options", "nosniff"),
    (
        "Content-Security-Policy",
        "sandbox; default-src 'none'; img-src data:; style-src 'unsafe-inline'",
    ),
    ("Cross-Origin-Resource-Policy", "same-origin"),
    ("Referrer-Policy", "no-referrer"),
];

/// An answer ready to write: everything after `Content-Length`, in Python's order.
#[derive(Debug)]
pub struct Ready {
    pub status: u16,
    pub content_type: String,
    pub body: Vec<u8>,
    pub headers: Vec<(&'static str, String)>,
}

impl Ready {
    pub fn written(&self, body_unread: bool, client_closes: bool) -> Written {
        let headers: Vec<(&str, &str)> = self
            .headers
            .iter()
            .map(|(name, value)| (*name, value.as_str()))
            .collect();
        answers::send_exactly(
            self.status,
            &self.content_type,
            &self.body,
            body_unread,
            client_closes,
            &headers,
        )
    }
}

fn protections() -> impl Iterator<Item = (&'static str, String)> {
    PROTECTIONS.iter().map(|(name, value)| (*name, (*value).to_owned()))
}

/// `"describe=1" in (parsed.query or "").split("&")`.
fn describing(query: &str) -> bool {
    query.split('&').any(|part| part == "describe=1")
}

/// `(d.get("name") or d["digest"][:12])`, as `Content-Disposition`'s filename: ASCII with `?` for
/// anything else, then `"` dropped, `?` made `_`, and CR and LF dropped.
fn filename(about: &Py) -> Option<String> {
    let name = match about.get("name") {
        Some(name) if name.truthy() => name.as_str()?.to_owned(),
        _ => about.get("digest")?.as_str()?.chars().take(12).collect(),
    };
    Some(
        name.chars()
            .filter_map(|c| match c {
                '"' | '\r' | '\n' => None,
                '?' => Some('_'),
                c if !c.is_ascii() => Some('_'),
                c => Some(c),
            })
            .collect(),
    )
}

/// What a read that could not answer becomes: pressure is busy (never forwarded), anything else
/// Python's to say.
fn failed(error: OpError) -> Reply {
    if crate::pressure::under_pressure(&error) {
        Reply::Busy
    } else if matches!(error, OpError::Record(_)) {
        Reply::Unavailable
    } else {
        Reply::NotOwned
    }
}

/// The answer to `GET <path>?<query>`, or the [`Reply`] class of why Rust can't give Python's.
pub fn read(context: &Context, path: &str, query: &str) -> Result<Ready, Reply> {
    let raw = path.strip_prefix(PREFIX).ok_or(Reply::NotOwned)?;
    // `urllib.parse.unquote`, of the path `urlparse` reads: refs that would be read otherwise are
    // Python's.
    let reference = crate::handlers::unquoted(raw).ok_or(Reply::NotOwned)?;
    let Served { mut about, state, bytes } = artifact_served(
        &context.window,
        &*context.record,
        ReadClass::Foreground,
        &reference,
    )
    .map_err(failed)?;
    if describing(query) {
        if let Py::Dict(items) = &mut about {
            items.retain(|(key, _)| key != "source");
        }
        let mut headers = vec![("Cache-Control", "no-store".to_owned())];
        headers.extend(protections());
        return Ok(Ready {
            status: 200,
            content_type: "application/json".to_owned(),
            body: about.dumps().into_bytes(),
            headers,
        });
    }
    let Some((data, treated)) = bytes else {
        let status = match state.as_str() {
            "unknown" => 404,
            "not-an-artifact" | "not-held" => 409,
            "purged" => 410,
            _ => 500,
        };
        let mut headers: Vec<(&'static str, String)> = protections().collect();
        headers.push(("X-Mentis-Artifact-State", state));
        headers.push(("Cache-Control", "no-store".to_owned()));
        return Ok(Ready {
            status,
            content_type: "application/json".to_owned(),
            body: about.dumps().into_bytes(),
            headers,
        });
    };
    let digest = about
        .get("digest")
        .and_then(Py::as_str)
        .ok_or(Reply::NotOwned)?
        .to_owned();
    let name = filename(&about).ok_or(Reply::NotOwned)?;
    let mut headers: Vec<(&'static str, String)> = protections().collect();
    headers.push(("X-Mentis-Artifact-State", state));
    headers.push(("X-Mentis-Artifact-Digest", digest));
    headers.push(("X-Mentis-Artifact-View", treated.view.to_owned()));
    // Immutable: the ref names bytes that never change, but a purge ends them, so a shared cache is
    // not trusted with them.
    headers.push(("Cache-Control", "private, max-age=3600".to_owned()));
    headers.push((
        "Content-Disposition",
        format!("{}; filename=\"{name}\"", treated.disposition),
    ));
    Ok(Ready {
        status: 200,
        content_type: treated.content_type.to_owned(),
        body: data,
        headers,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use mentis_ops::pyjson::dict;

    #[test]
    fn a_filename_is_python_s_ascii_with_quotes_and_lines_gone() {
        let about = dict([("name", Py::str("a\"b?c\r\nd\u{e9}.png"))]);
        assert_eq!(filename(&about).unwrap(), "ab_cd_.png");
        let about = dict([("name", Py::None), ("digest", Py::str("0123456789abcdef"))]);
        assert_eq!(filename(&about).unwrap(), "0123456789ab");
        assert!(describing("a=1&describe=1"));
        assert!(!describing("describe=10"));
    }
}
