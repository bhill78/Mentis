//! The owner's session, as the front checks it on an EXPOSED server (server readiness).
//!
//! A server is exposed when its public address is not loopback or `MENTIS_PUBLIC_ORIGIN` names the
//! origin browsers reach it at (`mentis.owner_auth.exposure`). Then every API read needs a live
//! owner session, as every write already does in Python. The front answers most reads itself, so
//! it is the front that asks: it reads the same credential file Python keeps
//! (`MENTIS_OWNER_AUTH_FILE`, else `<brain>.owner-auth.json`), and admits a request whose cookie
//! or bearer token is one of that file's live sessions. It never writes the file. Trusted-local
//! mode admits nothing here, and an exposed front refuses to start in it.
//!
//! A loopback front with no public origin has no gate at all: what it does is unchanged.

use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::Value;
use sha2::{Digest, Sha256};

use super::head::Head;

/// `mentis.owner_auth.CREDENTIAL_ENV`.
pub const CREDENTIAL_ENV: &str = "MENTIS_OWNER_AUTH_FILE";
/// `mentis.owner_auth.PUBLIC_ORIGIN_ENV`.
pub const PUBLIC_ORIGIN_ENV: &str = "MENTIS_PUBLIC_ORIGIN";
/// `mentis.owner_auth.SUFFIX`.
const SUFFIX: &str = ".owner-auth.json";
/// `mentis.owner_auth.COOKIE_PREFIX`.
const COOKIE_PREFIX: &str = "mentis_owner_";
/// `mentis.auth.principals.DEVICE_KINDS`: the only stored credentials that are owner sessions. An
/// execution node's token (`kind: "node"`) or any other kind is never one.
const DEVICE_KINDS: &[&str] = &["cookie", "bearer"];
/// `mentis.web.OWNER_READ_EXEMPT_GET`: no record content, and needed before a login.
const READ_EXEMPT: &[&str] = &["/api/server", "/api/owner/session"];

/// `owner_auth.public_origin`: `scheme://host[:port]`, lower-cased, default port dropped. `Ok(None)`
/// when unset or blank; an error, in words, for anything that is not an origin.
pub fn public_origin(raw: Option<&str>) -> Result<Option<String>, String> {
    let Some(raw) = raw.map(str::trim).filter(|raw| !raw.is_empty()) else {
        return Ok(None);
    };
    let refused = || {
        format!(
            "{PUBLIC_ORIGIN_ENV}={raw:?} is not an origin (scheme://host[:port], http or https)"
        )
    };
    let lower = raw.trim_end_matches('/').to_ascii_lowercase();
    let (scheme, authority) = lower.split_once("://").ok_or_else(refused)?;
    let default = match scheme {
        "http" => 80,
        "https" => 443,
        _ => return Err(refused()),
    };
    if authority.is_empty() || authority.contains(['/', '?', '#', '@']) {
        return Err(refused());
    }
    let (host, port) = split_authority(authority).ok_or_else(refused)?;
    if host.is_empty() {
        return Err(refused());
    }
    Ok(Some(match port {
        Some(port) if port != default => format!("{scheme}://{host}:{port}"),
        _ => format!("{scheme}://{host}"),
    }))
}

/// `host` (brackets kept for IPv6) and its port, if one is given and is a port.
fn split_authority(authority: &str) -> Option<(&str, Option<u16>)> {
    if authority.starts_with('[') {
        let end = authority.find(']')?;
        let (host, rest) = authority.split_at(end + 1);
        return match rest.strip_prefix(':') {
            None if rest.is_empty() => Some((host, None)),
            Some(port) => Some((host, Some(port.parse().ok()?))),
            None => None,
        };
    }
    match authority.split_once(':') {
        Some((host, port)) => Some((host, Some(port.parse().ok()?))),
        None => Some((authority, None)),
    }
}

/// The host name of a public origin, as the Host check admits it (no port, no brackets).
pub fn origin_host(origin: &str) -> Option<String> {
    let (_, authority) = origin.split_once("://")?;
    let (host, _) = split_authority(authority)?;
    Some(
        host.trim_start_matches('[')
            .trim_end_matches(']')
            .to_owned(),
    )
}

/// `owner_auth.is_loopback`.
pub fn is_loopback(host: &str) -> bool {
    let value = host
        .trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_ascii_lowercase();
    if value == "localhost" || value.ends_with(".localhost") {
        return true;
    }
    let value = value.split('%').next().unwrap_or("");
    value
        .parse::<IpAddr>()
        .is_ok_and(|ip| ip.to_canonical().is_loopback())
}

/// `owner_auth.exposure`: why this front counts as reached over a network, or `None`.
pub fn exposure(bind_host: &str, public_origin: Option<&str>) -> Option<String> {
    if let Some(origin) = public_origin {
        return Some(format!("{PUBLIC_ORIGIN_ENV}={origin}"));
    }
    (!is_loopback(bind_host)).then(|| format!("bound to {bind_host}"))
}

/// `owner_auth.credential_path`.
pub fn credential_path(brain: &Path, named: Option<&str>) -> PathBuf {
    if let Some(named) = named.filter(|named| !named.is_empty()) {
        let named = PathBuf::from(named);
        return std::fs::canonicalize(&named).unwrap_or(named);
    }
    let brain = std::fs::canonicalize(brain).unwrap_or_else(|_| brain.to_path_buf());
    let name = brain
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    brain
        .parent()
        .unwrap_or(Path::new("."))
        .join(format!("{name}{SUFFIX}"))
}

/// Whether a read is one an exposed server gates: an API read, not the two that must stay open.
pub fn read_gated(method: &str, path: &str) -> bool {
    matches!(method, "GET" | "HEAD")
        && (path.starts_with("/api/") || path.starts_with("/fluid/api/"))
        && !READ_EXEMPT.contains(&path)
}

/// What the front needs of the credential file.
#[derive(Clone, Debug, Default, PartialEq)]
struct Parsed {
    cookie: String,
    trusted_local: bool,
    /// The owner's standing word for the server's narrowly scoped Magnet due runner. This is not
    /// a session and is never consulted by `admits` or `admits_write`.
    scheduled_allowed: bool,
    /// `(sha256 hex, expires)` of every DEVICE session the file holds (`DEVICE_KINDS`).
    sessions: Vec<(String, f64)>,
}

/// `Credential.data`'s validity rule, and what follows from it.
fn parse(text: &str) -> Option<Parsed> {
    let Ok(Value::Object(data)) = serde_json::from_str::<Value>(text) else {
        return None;
    };
    let has_passphrase = data.get("passphrase").is_some_and(Value::is_object);
    let trusted = data.get("mode").and_then(Value::as_str) == Some("trusted-local");
    if data.get("format").and_then(Value::as_i64) != Some(1) || !(has_passphrase || trusted) {
        return None;
    }
    let install = data
        .get("install")
        .and_then(Value::as_str)
        .filter(|install| !install.is_empty())
        .unwrap_or("none");
    let sessions = data
        .get("sessions")
        .and_then(Value::as_array)
        .map(|rows| {
            rows.iter()
                .filter(|row| {
                    row.get("kind")
                        .and_then(Value::as_str)
                        .is_some_and(|kind| DEVICE_KINDS.contains(&kind))
                })
                .filter_map(|row| {
                    Some((
                        row.get("sha256")?.as_str()?.to_owned(),
                        row.get("expires")?.as_f64()?,
                    ))
                })
                .collect()
        })
        .unwrap_or_default();
    Some(Parsed {
        cookie: format!("{COOKIE_PREFIX}{install}"),
        trusted_local: trusted && !has_passphrase,
        scheduled_allowed: data
            .get("scheduled")
            .and_then(Value::as_object)
            .and_then(|scheduled| scheduled.get("allowed"))
            .and_then(Value::as_bool)
            != Some(false),
        sessions,
    })
}

/// `owner_auth.presented_token`: a bearer token, else this installation's cookie.
fn presented<'h>(head: &'h Head, cookie: &str) -> Option<&'h str> {
    if let Some(auth) = head.get("Authorization")
        && auth.len() >= 7
        && auth.is_char_boundary(7)
        && auth[..7].eq_ignore_ascii_case("bearer ")
    {
        return Some(auth[7..].trim()).filter(|token| !token.is_empty());
    }
    head.headers
        .iter()
        .filter(|header| header.name.eq_ignore_ascii_case("Cookie"))
        .flat_map(|header| header.value.split(';'))
        .find_map(|part| {
            let (name, value) = part.trim().split_once('=')?;
            (name == cookie && !value.is_empty()).then(|| value.trim().trim_matches('"'))
        })
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Every byte compared, whatever differs first.
fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0, |differ, (x, y)| differ | (x ^ y)) == 0
}

type Stamp = (SystemTime, u64);

/// How far past a file's modification time a reading of it must have been taken to stand for that
/// time and size. Filesystems stamp with a coarse clock (ext4 on Linux 6.12: 98% of back-to-back
/// rewrites share `st_mtime_ns`), so a rewrite in the same tick as a reading, at the same size --
/// one session ended and another begun -- would otherwise look unchanged (secverify area 4).
pub(crate) const SETTLED: Duration = Duration::from_secs(2);

/// Whether a reading taken at `read_at` of a file stamped `modified` may be kept for as long as the
/// stamp is unchanged: only once the clock had moved well past the stamp ("racily clean"), so any
/// later write gives a later stamp. A stamp in the future is never settled.
pub(crate) fn settled(modified: SystemTime, read_at: SystemTime) -> bool {
    read_at
        .duration_since(modified)
        .is_ok_and(|after| after >= SETTLED)
}

/// The gate an exposed front holds: the credential file, re-read when it changes.
pub struct OwnerGate {
    file: PathBuf,
    /// Why this front is exposed, for its log and its refusals.
    pub why: String,
    /// An exposed front never treats trusted-local as owner authority. A loopback-only front does,
    /// exactly as `Credential.check_request` does for Python's owner-write doors.
    exposed: bool,
    cache: Mutex<Option<(Stamp, SystemTime, Option<Parsed>)>>,
}

impl OwnerGate {
    pub fn new(file: PathBuf, why: String, exposed: bool) -> Self {
        Self {
            file,
            why,
            exposed,
            cache: Mutex::new(None),
        }
    }

    pub fn file(&self) -> &Path {
        &self.file
    }

    /// The file as it is now, read again when its time or size has changed or the last reading
    /// was taken too close to its time to be sure of it ([`settled`]).
    fn current(&self) -> Option<Parsed> {
        let read_at = SystemTime::now();
        let stamp = std::fs::metadata(&self.file)
            .ok()
            .map(|meta| (meta.modified().unwrap_or(UNIX_EPOCH), meta.len()))?;
        let mut cache = self
            .cache
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some((seen, at, parsed)) = cache.as_ref()
            && *seen == stamp
            && settled(seen.0, *at)
        {
            return parsed.clone();
        }
        let parsed = std::fs::read_to_string(&self.file)
            .ok()
            .and_then(|text| parse(&text));
        *cache = Some((stamp, read_at, parsed.clone()));
        parsed
    }

    /// Whether the credential is in trusted-local mode, which an exposed front refuses.
    pub fn trusted_local(&self) -> bool {
        self.current().is_some_and(|parsed| parsed.trusted_local)
    }

    /// Whether the owner has not explicitly revoked this installation's scheduled activity.
    /// Missing or malformed credentials fail closed; this never admits an owner request.
    pub fn scheduled_allowed(&self) -> bool {
        self.current()
            .is_some_and(|parsed| parsed.scheduled_allowed)
    }

    /// Whether this request presents a live owner session. Trusted-local admits nothing.
    pub fn admits(&self, head: &Head) -> bool {
        let Some(parsed) = self.current() else {
            return false;
        };
        if parsed.trusted_local {
            return false;
        }
        let Some(token) = presented(head, &parsed.cookie).filter(|token| token.len() <= 512) else {
            return false;
        };
        let want = hex(Sha256::digest(token.as_bytes()).as_slice());
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0.0, |since| since.as_secs_f64());
        let mut found = false;
        for (digest, expires) in &parsed.sessions {
            found |= same(want.as_bytes(), digest.as_bytes()) && *expires > now;
        }
        found
    }

    /// Whether a state-changing owner request carries the installation's owner authority. Unlike
    /// [`Self::admits`], this is also asked by a loopback-only front: there, and only there, the
    /// installation's explicit trusted-local mode is authority in its own right. The server's
    /// scheduled-activity credential is deliberately not an owner session and is never admitted here.
    pub fn admits_write(&self, head: &Head) -> bool {
        if !self.exposed && self.current().is_some_and(|parsed| parsed.trusted_local) {
            return true;
        }
        self.admits(head)
    }
}

/// Python `owner_auth.origin_refusal`, for state-changing routes the front owns.
pub fn origin_refusal(
    head: &Head,
    exposed: bool,
    public_origin: Option<&str>,
    host_allowed: impl Fn(&str) -> bool,
) -> Option<String> {
    let origin = head.get("Origin")?;
    let value = origin.trim().to_ascii_lowercase();
    if value == "null" {
        return Some("Origin null is not this interface".into());
    }
    let Some((scheme, authority)) = value.split_once("://") else {
        return Some(format!("Origin {origin:?} is not an origin"));
    };
    if !matches!(scheme, "http" | "https")
        || authority.is_empty()
        || authority.contains(['/', '?', '#', '@'])
    {
        return Some(format!("Origin {origin:?} is not an origin"));
    }
    if head
        .get("Host")
        .is_some_and(|host| authority == host.trim().to_ascii_lowercase())
        || public_origin.is_some_and(|mine| value.trim_end_matches('/') == mine)
        || (!exposed && host_allowed(authority))
    {
        None
    } else {
        Some(format!("Origin {origin:?} is not this server's"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::front::head;

    fn head_with(lines: &str) -> Head {
        head::parse(format!("GET /api/conversations HTTP/1.1\r\n{lines}\r\n").into_bytes())
    }

    fn post_with(lines: &str) -> Head {
        head::parse(format!("POST /api/work/x/stop HTTP/1.1\r\n{lines}\r\n").into_bytes())
    }

    fn token_digest(token: &str) -> String {
        hex(Sha256::digest(token.as_bytes()).as_slice())
    }

    fn file(dir: &str, body: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("mentis-owner-{}-{dir}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("c.owner-auth.json");
        std::fs::write(&path, body).unwrap();
        path
    }

    fn credential(sessions: &[(&str, f64)]) -> String {
        let rows: Vec<Value> = sessions
            .iter()
            .map(|(token, expires)| {
                serde_json::json!({"sha256": token_digest(token), "kind": "cookie",
                                   "expires": expires})
            })
            .collect();
        serde_json::json!({"format": 1, "install": "abc", "sessions": rows,
                           "passphrase": {"scheme": "scrypt"}})
        .to_string()
    }

    #[test]
    fn scheduled_activity_is_a_separate_revocable_server_footing() {
        let path = file("scheduled", &credential(&[]));
        let gate = OwnerGate::new(path.clone(), "loopback only".into(), false);
        assert!(gate.scheduled_allowed());
        assert!(!gate.admits(&head_with("authorization: bearer anything\r\n")));

        let mut revoked: Value = serde_json::from_str(&credential(&[])).unwrap();
        revoked["scheduled"] = serde_json::json!({"allowed": false, "why": "owner revoked"});
        std::fs::write(&path, revoked.to_string()).unwrap();
        assert!(!gate.scheduled_allowed());

        std::fs::write(&path, "not json").unwrap();
        assert!(!gate.scheduled_allowed());
    }

    const LATER: f64 = 4_000_000_000.0;

    /// secverify area 4: the gate followed the file by (mtime, size) alone. A revoke written in the
    /// same timestamp tick as the read the gate keeps (a coarse filesystem clock), giving a file of
    /// the same size -- one session ended and another begun, digests and expiries being fixed width
    /// -- left the ended session admitted until the file next changed.
    #[test]
    fn a_session_ended_in_the_same_tick_at_the_same_size_is_refused() {
        let path = file("racy", &credential(&[("stolen", LATER)]));
        let gate = OwnerGate::new(path.clone(), "exposed".into(), true);
        let stolen = head_with("Authorization: Bearer stolen\r\n");
        assert!(gate.admits(&stolen));
        let was = std::fs::metadata(&path).unwrap();
        std::fs::write(&path, credential(&[("fresh1", LATER)])).unwrap();
        // the clock had not moved on: the rewrite carries the same time (and the same size)
        std::fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(was.modified().unwrap())
            .unwrap();
        let now = std::fs::metadata(&path).unwrap();
        assert_eq!(
            (now.modified().unwrap(), now.len()),
            (was.modified().unwrap(), was.len())
        );
        assert!(!gate.admits(&stolen), "the ended session is refused");
        assert!(gate.admits(&head_with("Authorization: Bearer fresh1\r\n")));
    }

    #[test]
    fn origins_parse_as_python_parses_them() {
        let ok = |raw: &str| public_origin(Some(raw)).unwrap().unwrap();
        assert_eq!(
            ok("https://Mentis.Example.ts.net/"),
            "https://mentis.example.ts.net"
        );
        assert_eq!(ok("https://mentis.lan:443"), "https://mentis.lan");
        assert_eq!(ok("https://mentis.lan:8443"), "https://mentis.lan:8443");
        assert_eq!(ok("http://[::1]:8800"), "http://[::1]:8800");
        assert_eq!(public_origin(None).unwrap(), None);
        assert_eq!(public_origin(Some("  ")).unwrap(), None);
        for bad in [
            "mentis.lan",
            "ftp://x",
            "https://x/path",
            "https://u@x",
            "https://x?q=1",
            "https://x:99999",
            "https://",
        ] {
            assert!(public_origin(Some(bad)).is_err(), "{bad}");
        }
        assert_eq!(
            origin_host("https://mentis.lan:8443").as_deref(),
            Some("mentis.lan")
        );
        assert_eq!(origin_host("http://[::1]:8800").as_deref(), Some("::1"));
    }

    #[test]
    fn exposure_is_a_network_bind_or_a_public_origin() {
        for host in ["127.0.0.1", "localhost", "::1", "[::1]", "127.0.0.2"] {
            assert_eq!(exposure(host, None), None, "{host}");
        }
        for host in [
            "0.0.0.0",
            "::",
            "192.168.1.20",
            "100.101.102.103",
            "mentis.lan",
        ] {
            assert!(exposure(host, None).is_some(), "{host}");
        }
        assert!(exposure("127.0.0.1", Some("https://m.ts.net")).is_some());
    }

    #[test]
    fn only_api_reads_are_gated_and_not_the_two_a_login_needs() {
        assert!(read_gated("GET", "/api/conversations"));
        assert!(read_gated("HEAD", "/fluid/api/posts"));
        assert!(read_gated("GET", "/api/pulse"));
        assert!(!read_gated("GET", "/api/server"));
        assert!(!read_gated("GET", "/api/owner/session"));
        assert!(!read_gated("GET", "/owner/login"));
        assert!(!read_gated("GET", "/assets/app.js"));
        assert!(!read_gated("POST", "/api/conversations"));
    }

    #[test]
    fn a_live_session_by_cookie_or_bearer_is_admitted_and_nothing_else() {
        let path = file(
            "admit",
            &credential(&[("live-token", LATER), ("old-token", 1.0)]),
        );
        let gate = OwnerGate::new(path, "test".into(), true);
        assert!(gate.admits(&head_with("Cookie: x=1; mentis_owner_abc=live-token\r\n")));
        assert!(gate.admits(&head_with(
            "Cookie: x=1\r\nCookie: mentis_owner_abc=live-token\r\n"
        )));
        assert!(gate.admits(&head_with("Authorization: Bearer live-token\r\n")));
        assert!(gate.admits(&head_with("authorization: bearer live-token\r\n")));
        assert!(!gate.admits(&head_with("")));
        assert!(!gate.admits(&head_with("Cookie: mentis_owner_abc=old-token\r\n")));
        assert!(!gate.admits(&head_with("Cookie: mentis_owner_other=live-token\r\n")));
        assert!(!gate.admits(&head_with("Cookie: mentis_owner_abc=nope\r\n")));
        assert!(!gate.admits(&head_with("Authorization: Bearer \r\n")));
        assert!(!gate.admits(&head_with("X-Mentis-Worker: live-token\r\n")));
    }

    #[test]
    fn native_owner_writes_keep_python_authentication_and_origin_rules() {
        let trusted = OwnerGate::new(
            file("write-trusted", r#"{"format":1,"mode":"trusted-local"}"#),
            "loopback".into(),
            false,
        );
        assert!(trusted.admits_write(&post_with("Host: localhost\r\n")));
        let exposed = OwnerGate::new(trusted.file().to_owned(), "public".into(), true);
        assert!(!exposed.admits_write(&post_with("Host: localhost\r\n")));

        let same = post_with("Host: mentis.test\r\nOrigin: https://mentis.test\r\n");
        assert_eq!(origin_refusal(&same, true, None, |_| false), None);
        let public = post_with("Host: internal\r\nOrigin: https://mentis.test\r\n");
        assert_eq!(
            origin_refusal(&public, true, Some("https://mentis.test"), |_| false),
            None
        );
        let foreign = post_with("Host: internal\r\nOrigin: https://elsewhere.test\r\n");
        assert!(
            origin_refusal(&foreign, true, Some("https://mentis.test"), |_| false)
                .unwrap()
                .contains("not this server")
        );
        let local_proxy = post_with("Host: localhost:8800\r\nOrigin: http://localhost:3000\r\n");
        assert_eq!(origin_refusal(&local_proxy, false, None, |_| true), None);
    }

    #[test]
    fn a_change_to_the_file_is_seen_and_a_revoked_session_is_refused() {
        let path = file("change", &credential(&[("a", LATER), ("b", LATER)]));
        let gate = OwnerGate::new(path.clone(), "test".into(), true);
        let a = head_with("Cookie: mentis_owner_abc=a\r\n");
        let b = head_with("Cookie: mentis_owner_abc=b\r\n");
        assert!(gate.admits(&a) && gate.admits(&b));
        std::fs::write(&path, credential(&[("b", LATER)])).unwrap();
        assert!(!gate.admits(&a));
        assert!(gate.admits(&b));
        std::fs::remove_file(&path).unwrap();
        assert!(!gate.admits(&b));
    }

    #[test]
    fn a_node_token_or_an_unknown_kind_is_never_an_owner_session() {
        let rows = serde_json::json!([
            {"sha256": token_digest("node-tok"), "kind": "node", "node": "node-a", "expires": LATER},
            {"sha256": token_digest("agent-tok"), "kind": "agent", "expires": LATER},
            {"sha256": token_digest("bare-tok"), "expires": LATER},
            {"sha256": token_digest("bearer-tok"), "kind": "bearer", "expires": LATER},
        ]);
        let body = serde_json::json!({"format": 1, "install": "abc", "sessions": rows,
                                      "passphrase": {"scheme": "scrypt"}})
        .to_string();
        let gate = OwnerGate::new(file("kinds", &body), "test".into(), true);
        for token in ["node-tok", "agent-tok", "bare-tok"] {
            assert!(!gate.admits(&head_with(&format!("Authorization: Bearer {token}\r\n"))));
        }
        assert!(gate.admits(&head_with("Authorization: Bearer bearer-tok\r\n")));
    }

    #[test]
    fn trusted_local_admits_nothing_and_says_so() {
        let path = file(
            "trusted",
            r#"{"format": 1, "install": "abc", "mode": "trusted-local", "sessions": []}"#,
        );
        let gate = OwnerGate::new(path.clone(), "test".into(), true);
        assert!(gate.trusted_local());
        assert!(!gate.admits(&head_with("")));
        assert!(!gate.admits_write(&head_with("")));
        let local = OwnerGate::new(path.clone(), "loopback only".into(), false);
        assert!(local.admits_write(&head_with("")));
        std::fs::write(&path, r#"{"format": 1, "mode": "TRUSTED-LOCAL"}"#).unwrap();
        assert!(!gate.trusted_local());
        assert!(!local.admits_write(&head_with("")));
    }

    #[test]
    fn the_credential_sits_beside_the_brain_unless_named() {
        let dir = std::env::temp_dir().join(format!("mentis-owner-{}-path", std::process::id()));
        let brain = dir.join("brain");
        std::fs::create_dir_all(&brain).unwrap();
        let found = credential_path(&brain, None);
        assert_eq!(found.file_name().unwrap(), "brain.owner-auth.json");
        assert_eq!(
            credential_path(&brain, Some("/elsewhere/c.json")),
            PathBuf::from("/elsewhere/c.json")
        );
    }
}
