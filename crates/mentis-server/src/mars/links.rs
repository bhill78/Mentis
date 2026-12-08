//! Execution-node links and pairing on the owner credential (`DEPLOYMENT-TOPOLOGIES.md` §2, §6).
//! **Off by default:** a front links no node unless it was started with `MENTIS_NODE_LINKS=1` (or a
//! test enables it), and then only on the port it already binds.
//!
//! **The credential is the owner's** (`mentis.owner_auth`: `MENTIS_OWNER_AUTH_FILE`, else
//! `<brain>.owner-auth.json` beside the Brain). Pairing needs it set (a passphrase, or trusted-local
//! mode), as `mentis node pair` needs a logged-in owner. Into it this writes, and only this:
//! - `node_pairing`: a one-time code's digest, the node id it will name, its label and its expiry
//!   ([`PAIRING_TTL_S`], 10 minutes). It is removed when used, so a code is good once.
//! - a `sessions` entry `kind: "node"`, `node: <id>`, holding only the node token's digest, so it is
//!   listed and revoked with the owner's other sessions.
//!
//! **A node token grants the node link and nothing else.** Its digest is domain-separated
//! (`sha256("mentis-node-token\0" + token)`), so it never equals the digest Python's
//! `owner_auth.check` takes of a bearer token, and `check` skips `kind: "node"` besides: presented
//! anywhere else it is no owner session, no worker grant, no door.
//!
//! **One credential model with Python's** (`mentis.owner_auth`, `mentis.auth.nodes`,
//! `mentis.auth.principals`): only a device kind (`cookie`, `bearer`) is an owner session there and
//! in `front/owner.rs`, so a `kind: "node"` entry never is; `issue` prunes device sessions alone
//! past `MOST_SESSIONS`, a login change keeps node entries and `node_pairing`, and the owner's
//! Security settings issue pairing codes in this module's exact form and list node entries with
//! their label. Whether a node is linked, and when it was last seen, is this front's alone: Python
//! reads it from `GET /private/nodes` and revokes through `POST /private/node/revoke`, so a revoke
//! from the settings cuts the link at once. A Python write racing one of these can still lose one
//! or the other (both rewrite the whole file); pairing and revocation are owner acts, and rare.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

/// How long a pairing code is good for.
pub const PAIRING_TTL_S: f64 = 600.0;
/// How long a node token is good for before the node is paired again.
pub const NODE_TOKEN_TTL_S: f64 = 365.0 * 86_400.0;
/// The credential's format, as `owner_auth.FORMAT`.
const FORMAT: i64 = 1;
const TOKEN_DOMAIN: &str = "mentis-node-token\0";
const CODE_DOMAIN: &str = "mentis-node-pairing\0";
/// What a join code starts with.
pub const CODE_PREFIX: &str = "mnp1";

fn now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |since| since.as_secs_f64())
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) {
        return None;
    }
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(text.get(i..i + 2)?, 16).ok())
        .collect()
}

/// `n` random bytes as hex, from the operating system's generator.
pub fn random_hex(n: usize) -> Result<String, String> {
    let mut bytes = vec![0u8; n];
    crate::session_grant::os::random(&mut bytes).map_err(|e| format!("no randomness: {e}"))?;
    Ok(hex(&bytes))
}

fn digest(domain: &str, secret: &str) -> String {
    hex(&Sha256::digest(format!("{domain}{secret}").as_bytes()))
}

/// The digest of a node token, as stored.
pub fn token_digest(token: &str) -> String {
    digest(TOKEN_DOMAIN, token)
}

/// `hmac.compare_digest` for two digests.
fn same(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0, |d, (x, y)| d | (x ^ y)) == 0
}

/// A UTC time as `datetime.isoformat` writes one, for `created` and `last_used`.
fn iso(at: f64) -> String {
    let secs = at.max(0.0) as i64;
    let (days, rest) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // Howard Hinnant's civil_from_days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}+00:00",
        rest / 3600,
        rest % 3600 / 60,
        rest % 60
    )
}

/// Where the owner credential of the Brain at `brain` is, as `owner_auth.credential_path` says.
pub fn credential_path(brain: &Path) -> PathBuf {
    if let Some(named) = std::env::var_os("MENTIS_OWNER_AUTH_FILE").filter(|n| !n.is_empty()) {
        return PathBuf::from(named);
    }
    let brain = std::path::absolute(brain).unwrap_or_else(|_| brain.to_owned());
    let name = brain
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    brain
        .parent()
        .map_or_else(|| PathBuf::from("."), Path::to_owned)
        .join(format!("{name}.owner-auth.json"))
}

/// A join code: the server's origin as paired, and the code's secret.
pub fn join_code(origin: &str, secret: &str) -> String {
    format!("{CODE_PREFIX}.{}.{secret}", hex(origin.as_bytes()))
}

/// A join code read back: (origin, secret).
pub fn read_join_code(code: &str) -> Result<(String, String), String> {
    let mut parts = code.trim().split('.');
    let (Some(CODE_PREFIX), Some(origin), Some(secret), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err("not a Mentis node join code".into());
    };
    let origin = unhex(origin)
        .and_then(|bytes| String::from_utf8(bytes).ok())
        .ok_or("not a Mentis node join code")?;
    if secret.len() != 64 || unhex(secret).is_none() {
        return Err("not a Mentis node join code".into());
    }
    Ok((origin, secret.to_owned()))
}

/// What a pairing gave: the node's id, its token (shown once, never kept) and its label.
#[derive(Debug, Clone, PartialEq)]
pub struct Paired {
    pub node: String,
    pub token: String,
    pub label: String,
}

/// A node token that checked: the node it names, and its digest.
#[derive(Debug, Clone, PartialEq)]
pub struct Admitted {
    pub node: String,
    pub digest: String,
}

/// What Links last read of the credential: its (time, size), when it was read, and the document.
type Held = Option<((SystemTime, u64), SystemTime, Value)>;

/// The node link's checks, on one owner credential file.
#[derive(Debug)]
pub struct Links {
    credential: PathBuf,
    /// Serializes this process's read-modify-writes, and holds the last read (stamp, data).
    held: Mutex<Held>,
}

impl Links {
    pub fn new(credential: PathBuf) -> Self {
        Self {
            credential,
            held: Mutex::new(None),
        }
    }

    /// From the environment: `MENTIS_NODE_LINKS=1` turns links on for the Brain at `brain`.
    pub fn from_env(brain: &Path) -> Option<Self> {
        let on = std::env::var("MENTIS_NODE_LINKS").unwrap_or_default();
        matches!(on.trim(), "1" | "on" | "yes" | "true").then(|| Self::new(credential_path(brain)))
    }

    pub fn credential(&self) -> &Path {
        &self.credential
    }

    fn stamp(&self) -> Option<(SystemTime, u64)> {
        let meta = std::fs::metadata(&self.credential).ok()?;
        Some((meta.modified().ok()?, meta.len()))
    }

    /// The credential as `owner_auth.Credential.data` accepts it, or why not.
    fn data(&self, held: &mut Held) -> Result<Value, String> {
        let unset = || {
            format!(
                "no owner credential is set at {}: set it first (mentis owner set --config <configuration file>)",
                self.credential.display()
            )
        };
        let read_at = SystemTime::now();
        let stamp = self.stamp().ok_or_else(unset)?;
        if let Some((seen, at, data)) = held.as_ref()
            && *seen == stamp
            && crate::front::owner::settled(seen.0, *at)
        {
            return Ok(data.clone());
        }
        let text = std::fs::read_to_string(&self.credential).map_err(|_| unset())?;
        let data: Value = serde_json::from_str(&text).map_err(|_| unset())?;
        let accepted = data.get("format").and_then(Value::as_i64) == Some(FORMAT)
            && (data.get("passphrase").is_some_and(Value::is_object)
                || data.get("mode").and_then(Value::as_str) == Some("trusted-local"));
        if !accepted {
            return Err(unset());
        }
        *held = Some((stamp, read_at, data.clone()));
        Ok(data)
    }

    fn write(
        &self,
        held: &mut Held,
        data: &Value,
    ) -> Result<(), String> {
        let text = serde_json::to_string_pretty(data).map_err(|e| e.to_string())?;
        let tmp = self.credential.with_file_name(format!(
            "{}.{}.tmp",
            self.credential
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default(),
            std::process::id()
        ));
        // OWNER-ONLY, as `owner_auth._write` and `mentis_install::owner_auth` write it: the file
        // holds the passphrase verifier and every session's digest, and a rename over it would
        // otherwise give it the temporary file's default mode (0644 under the usual umask:
        // readable by every local user). A temporary file left from an earlier run keeps its
        // mode, so the mode is also set (secverify area 3).
        let written = (|| {
            use std::io::Write as _;
            let mut options = std::fs::OpenOptions::new();
            options.write(true).create(true).truncate(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            let mut file = options.open(&tmp)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
            }
            file.write_all(text.as_bytes())?;
            file.sync_all()
        })();
        written.map_err(|e| {
            let _ = std::fs::remove_file(&tmp);
            format!("cannot write the credential: {e}")
        })?;
        std::fs::rename(&tmp, &self.credential).map_err(|e| {
            let _ = std::fs::remove_file(&tmp);
            format!("cannot write the credential: {e}")
        })?;
        *held = None;
        Ok(())
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Held> {
        self.held.lock().expect("no panic is held across this")
    }

    /// A one-time pairing code for a new node, good for [`PAIRING_TTL_S`]: (the node id it will
    /// name, the code's secret). Only the secret's digest is kept.
    pub fn pair(&self, label: &str) -> Result<(String, String), String> {
        let mut held = self.lock();
        let _credential = mentis_install::owner_auth::CredentialLock::acquire(&self.credential)
            .map_err(|e| format!("cannot lock the credential: {e}"))?;
        // a rewrite reads the file afresh: what it writes back is the file as it is now
        *held = None;
        let mut data = self.data(&mut held)?;
        let at = now();
        let node = format!("node-{}", random_hex(6)?);
        let secret = random_hex(32)?;
        let label: String = if label.trim().is_empty() {
            node.clone()
        } else {
            label.trim().chars().take(80).collect()
        };
        let entry = json!({"sha256": digest(CODE_DOMAIN, &secret), "node": node, "label": label,
                           "created": iso(at), "expires": at + PAIRING_TTL_S});
        let codes = data
            .as_object_mut()
            .ok_or("the credential is not an object")?
            .entry("node_pairing")
            .or_insert_with(|| json!([]));
        let Value::Array(codes) = codes else {
            return Err("the credential's node_pairing is not a list".into());
        };
        codes.retain(|code| {
            code.get("expires")
                .and_then(Value::as_f64)
                .is_some_and(|e| e > at)
        });
        codes.push(entry);
        self.write(&mut held, &data)?;
        Ok((node, secret))
    }

    /// Exchange a pairing code's secret for a node token: once, before it expires. The token's
    /// digest is kept as a `kind: "node"` session; the token itself only goes back to the node.
    pub fn redeem(&self, secret: &str) -> Result<Paired, String> {
        let refused = || "that pairing code is not good (wrong, used or expired)".to_owned();
        if secret.len() != 64 {
            return Err(refused());
        }
        let mut held = self.lock();
        let _credential = mentis_install::owner_auth::CredentialLock::acquire(&self.credential)
            .map_err(|e| format!("cannot lock the credential: {e}"))?;
        // a rewrite reads the file afresh: what it writes back is the file as it is now
        *held = None;
        let mut data = self.data(&mut held)?;
        let at = now();
        let want = digest(CODE_DOMAIN, secret);
        let object = data
            .as_object_mut()
            .ok_or("the credential is not an object")?;
        let Some(Value::Array(codes)) = object.get_mut("node_pairing") else {
            return Err(refused());
        };
        let mut found = None;
        for (i, code) in codes.iter().enumerate() {
            let matches = same(
                &want,
                code.get("sha256").and_then(Value::as_str).unwrap_or(""),
            );
            let live = code
                .get("expires")
                .and_then(Value::as_f64)
                .is_some_and(|e| e > at);
            if matches && live && found.is_none() {
                found = Some(i);
            }
        }
        let Some(i) = found else {
            return Err(refused());
        };
        let code = codes.remove(i);
        codes.retain(|code| {
            code.get("expires")
                .and_then(Value::as_f64)
                .is_some_and(|e| e > at)
        });
        let node = code
            .get("node")
            .and_then(Value::as_str)
            .ok_or_else(refused)?
            .to_owned();
        let label = code
            .get("label")
            .and_then(Value::as_str)
            .unwrap_or(&node)
            .to_owned();
        let token = random_hex(32)?;
        let sessions = object.entry("sessions").or_insert_with(|| json!([]));
        let Value::Array(sessions) = sessions else {
            return Err("the credential's sessions is not a list".into());
        };
        sessions.push(
            json!({"sha256": token_digest(&token), "kind": "node", "node": node,
                             "label": label, "device": node, "created": iso(at),
                             "last_used": iso(at), "expires": at + NODE_TOKEN_TTL_S}),
        );
        self.write(&mut held, &data)?;
        Ok(Paired { node, token, label })
    }

    /// The node a presented token links, if it is a live node token.
    pub fn admit(&self, token: &str) -> Option<Admitted> {
        if token.is_empty() || token.len() > 512 {
            return None;
        }
        let wanted = token_digest(token);
        let node = self.live_node(&wanted)?;
        Some(Admitted {
            node,
            digest: wanted,
        })
    }

    /// The node whose live token has digest `wanted`, re-reading the file only when it changed.
    pub fn live_node(&self, wanted: &str) -> Option<String> {
        let mut held = self.lock();
        let data = self.data(&mut held).ok()?;
        let at = now();
        let mut found = None;
        for session in data
            .get("sessions")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let matches = same(
                wanted,
                session.get("sha256").and_then(Value::as_str).unwrap_or(""),
            );
            let node = session.get("kind").and_then(Value::as_str) == Some("node");
            let live = session
                .get("expires")
                .and_then(Value::as_f64)
                .is_some_and(|e| e > at);
            if matches && node && live && found.is_none() {
                found = session
                    .get("node")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
            }
        }
        found
    }

    /// End node `node`'s tokens. How many were ended.
    pub fn revoke(&self, node: &str) -> Result<usize, String> {
        let mut held = self.lock();
        let _credential = mentis_install::owner_auth::CredentialLock::acquire(&self.credential)
            .map_err(|e| format!("cannot lock the credential: {e}"))?;
        // a rewrite reads the file afresh: what it writes back is the file as it is now
        *held = None;
        let mut data = self.data(&mut held)?;
        let Some(Value::Array(sessions)) = data.get_mut("sessions") else {
            return Ok(0);
        };
        let before = sessions.len();
        sessions.retain(|s| {
            !(s.get("kind").and_then(Value::as_str) == Some("node")
                && s.get("node").and_then(Value::as_str) == Some(node))
        });
        let ended = before - sessions.len();
        if ended > 0 {
            self.write(&mut held, &data)?;
        }
        Ok(ended)
    }

    /// Every paired node: id, label, created, expires. No digest.
    pub fn paired(&self) -> Vec<Value> {
        self.paired_read().unwrap_or_default()
    }

    /// [`Links::paired`], with `last_used`, saying when the pairing file could not be read
    /// rather than answering no nodes.
    pub fn paired_read(&self) -> Result<Vec<Value>, String> {
        let mut held = self.lock();
        let data = self.data(&mut held)?;
        Ok(data.get("sessions")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter(|s| s.get("kind").and_then(Value::as_str) == Some("node"))
            .map(|s| {
                json!({"node": s.get("node"), "label": s.get("label"),
                       "created": s.get("created"), "expires": s.get("expires"),
                       "last_used": s.get("last_used")})
            })
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn credential(name: &str) -> Links {
        let dir = std::env::temp_dir().join(format!("mentis-links-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("brain.owner-auth.json");
        std::fs::write(
            &file,
            r#"{"format": 1, "install": "abc", "mode": "trusted-local", "sessions": []}"#,
        )
        .unwrap();
        Links::new(file)
    }

    #[test]
    fn a_code_is_good_once_and_its_token_links_only_its_node() {
        let links = credential("once");
        let (node, secret) = links.pair("devbox").unwrap();
        let paired = links.redeem(&secret).unwrap();
        assert_eq!(paired.node, node);
        assert_eq!(paired.token.len(), 64, "256 bits");
        assert!(links.redeem(&secret).is_err(), "a code is used once");
        assert_eq!(links.admit(&paired.token).unwrap().node, node);
        assert!(links.admit("a-guess").is_none());
        let text = std::fs::read_to_string(links.credential()).unwrap();
        assert!(!text.contains(&paired.token), "only the digest is kept");
        assert!(!text.contains(&secret), "only the code's digest is kept");
        assert!(text.contains("\"kind\": \"node\""));
        let python_digest = hex(&Sha256::digest(paired.token.as_bytes()));
        assert!(
            !text.contains(&python_digest),
            "never an owner session's digest"
        );
    }

    /// SECVERIFY (area 3): pairing, redeeming and revoking rewrite the owner credential, which
    /// holds the passphrase verifier and every session digest. It stays readable by its owner
    /// alone, as Python's `owner_auth._write` keeps it, even over a stale world-readable
    /// temporary file of the same name.
    #[cfg(unix)]
    #[test]
    fn the_rewritten_credential_stays_owner_only() {
        use std::os::unix::fs::PermissionsExt;
        let links = credential("owner-only");
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        std::fs::set_permissions(links.credential(), std::fs::Permissions::from_mode(0o600)).unwrap();
        let stale = links.credential().with_file_name(format!(
            "{}.{}.tmp",
            links.credential().file_name().unwrap().to_string_lossy(),
            std::process::id()
        ));
        std::fs::write(&stale, "{}").unwrap();
        std::fs::set_permissions(&stale, std::fs::Permissions::from_mode(0o644)).unwrap();
        let (node, secret) = links.pair("devbox").unwrap();
        assert_eq!(mode(links.credential()), 0o600, "after pair");
        links.redeem(&secret).unwrap();
        assert_eq!(mode(links.credential()), 0o600, "after redeem");
        links.revoke(&node).unwrap();
        assert_eq!(mode(links.credential()), 0o600, "after revoke");
    }

    /// SECVERIFY (area 4): Links followed the file by (mtime, size) alone and wrote back what it
    /// held. An owner session ended by another writer (Python's console, the front's logout) in
    /// the same timestamp tick as Links' last read, at the same size, was restored by the next
    /// pairing: the revoked session lived again.
    #[test]
    fn a_pairing_never_restores_a_session_another_writer_ended() {
        let links = credential("racy");
        let with = |digest: &str| {
            format!(
                r#"{{"format": 1, "install": "abc", "mode": "trusted-local", "sessions": [{{"sha256": "{digest}", "kind": "cookie", "expires": 4000000000.0}}]}}"#
            )
        };
        let (ended, begun) = ("e".repeat(64), "b".repeat(64));
        std::fs::write(links.credential(), with(&ended)).unwrap();
        assert!(links.paired().is_empty(), "Links has read the file");
        let was = std::fs::metadata(links.credential()).unwrap();
        std::fs::write(links.credential(), with(&begun)).unwrap();
        std::fs::File::options()
            .write(true)
            .open(links.credential())
            .unwrap()
            .set_modified(was.modified().unwrap())
            .unwrap();
        assert_eq!(
            std::fs::metadata(links.credential()).unwrap().len(),
            was.len()
        );
        links.pair("x").unwrap();
        let text = std::fs::read_to_string(links.credential()).unwrap();
        assert!(!text.contains(&ended), "the ended session stays ended");
        assert!(text.contains(&begun), "the other writer's session is kept");
    }

    #[test]
    fn a_revoked_token_no_longer_links() {
        let links = credential("revoked");
        let (_, secret) = links.pair("").unwrap();
        let paired = links.redeem(&secret).unwrap();
        assert!(links.admit(&paired.token).is_some());
        assert_eq!(links.revoke(&paired.node).unwrap(), 1);
        assert!(links.admit(&paired.token).is_none());
        assert_eq!(links.revoke(&paired.node).unwrap(), 0);
    }

    #[test]
    fn an_expired_code_is_refused_and_no_credential_means_no_pairing() {
        let links = credential("expired");
        let (_, secret) = links.pair("x").unwrap();
        let mut data: Value =
            serde_json::from_str(&std::fs::read_to_string(links.credential()).unwrap()).unwrap();
        data["node_pairing"][0]["expires"] = json!(1.0);
        std::fs::write(links.credential(), data.to_string()).unwrap();
        assert!(links.redeem(&secret).is_err());
        let none = Links::new(links.credential().with_file_name("missing.json"));
        assert!(none.pair("x").unwrap_err().contains("no owner credential"));
    }

    #[test]
    fn a_join_code_carries_the_origin() {
        let code = join_code("http://127.0.0.1:8781", &"ab".repeat(32));
        let (origin, secret) = read_join_code(&code).unwrap();
        assert_eq!(origin, "http://127.0.0.1:8781");
        assert_eq!(secret, "ab".repeat(32));
        assert!(read_join_code("mnp1.zz.12").is_err());
        assert_eq!(iso(0.0), "1970-01-01T00:00:00+00:00");
        assert_eq!(iso(1_795_000_000.5), "2026-11-18T11:06:40+00:00");
    }
}
