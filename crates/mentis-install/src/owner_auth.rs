//! The owner's local credential, byte-compatible with `mentis.owner_auth`.
//!
//! Human proof, device sessions, execution-node credentials, and agent grants remain separate.
//! This module owns only the local passphrase and device sessions; unknown and node session kinds
//! are preserved but never admitted as owner sessions.

use crate::Refused;
use mentis_record::pyjson::{self, Py};
use hmac::{Hmac, KeyInit, Mac};
use scrypt::{Params, scrypt};
use serde_json::{Map, Value, json};
use sha1::Sha1;
use sha2::{Digest, Sha256};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub fn lock_path(path: &Path) -> PathBuf {
    path.with_file_name(format!("{}.lock", path.file_name().and_then(|n| n.to_str()).unwrap_or("owner-auth.json")))
}

pub struct CredentialLock { file: fs::File }
impl CredentialLock {
    pub fn acquire(credential: &Path) -> std::io::Result<Self> {
        let path = lock_path(credential);
        if let Some(parent) = path.parent() { fs::create_dir_all(parent)?; }
        let mut options = OpenOptions::new(); options.read(true).write(true).create(true);
        #[cfg(unix)] { use std::os::unix::fs::OpenOptionsExt; options.mode(0o600); }
        let mut file = options.open(path)?;
        if file.metadata()?.len() == 0 { file.write_all(&[0])?; file.sync_all()?; }
        lock_file(&file)?; Ok(Self { file })
    }
}
impl Drop for CredentialLock { fn drop(&mut self) { unlock_file(&self.file); } }

#[cfg(unix)]
fn lock_file(file: &fs::File) -> std::io::Result<()> {
    use std::os::fd::AsRawFd;
    loop { if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX) } == 0 { return Ok(()); }
        let e = std::io::Error::last_os_error(); if e.kind() != std::io::ErrorKind::Interrupted { return Err(e); } }
}
#[cfg(unix)]
fn unlock_file(file: &fs::File) { use std::os::fd::AsRawFd; unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_UN); } }
#[cfg(windows)]
fn lock_file(file: &fs::File) -> std::io::Result<()> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{LockFileEx, LOCKFILE_EXCLUSIVE_LOCK};
    use windows_sys::Win32::System::IO::OVERLAPPED;
    let mut over: OVERLAPPED = unsafe { std::mem::zeroed() };
    if unsafe { LockFileEx(file.as_raw_handle() as _, LOCKFILE_EXCLUSIVE_LOCK, 0, 1, 0, &mut over) } == 0
        { Err(std::io::Error::last_os_error()) } else { Ok(()) }
}
#[cfg(windows)]
fn unlock_file(file: &fs::File) {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::UnlockFileEx;
    use windows_sys::Win32::System::IO::OVERLAPPED;
    let mut over: OVERLAPPED = unsafe { std::mem::zeroed() };
    unsafe { UnlockFileEx(file.as_raw_handle() as _, 0, 1, 0, &mut over); }
}

pub const FORMAT: u64 = 1;
pub const MIN_PASSPHRASE: usize = 12;
pub const SCRYPT_LOG_N: u8 = 15;
pub const SCRYPT_N: u64 = 1 << SCRYPT_LOG_N;
pub const SCRYPT_R: u32 = 8;
pub const SCRYPT_P: u32 = 1;
pub const SCRYPT_LEN: usize = 32;
pub const SESSION_TTL_S: u64 = 14 * 24 * 3600;
pub const MOST_SESSIONS: usize = 64;
pub const SESSION_ID_LEN: usize = 16;
pub const MFA_ENROLL_TTL_S: u64 = 600;
pub const TRUSTED_LOCAL: &str = "trusted-local";
/// `owner_auth.TRUSTED_LOCAL_ACCEPTANCE`: what the owner accepts unless told otherwise.
pub const TRUSTED_LOCAL_ACCEPTANCE: &str = "The owner runs this single-user installation locally and knowingly accepts that processes running under the owner's OS account, agents included, can act as the owner here. This is not a sandbox.";

const DEVICE_KINDS: &[&str] = &["cookie", "bearer"];
const KEPT: &[&str] = &["scheduled", "bindings", "mfa", "node_pairing"];
pub const COOKIE_PREFIX: &str = "mentis_owner_";

#[derive(Clone, Debug)]
pub struct Credential {
    path: PathBuf,
}

impl Credential {
    pub fn new(path: PathBuf) -> Self {
        Self { path }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn writer_lock(&self) -> Result<CredentialLock, Refused> {
        CredentialLock::acquire(&self.path)
            .map_err(|e| Refused(format!("cannot lock owner credential {}: {e}", self.path.display())))
    }

    pub fn configured(&self) -> bool {
        self.read().is_ok()
    }

    pub fn trusted_local(&self) -> bool {
        self.read().is_ok_and(|document| {
            document.get("mode").and_then(Value::as_str) == Some("trusted-local")
                && !document.get("passphrase").is_some_and(Value::is_object)
        })
    }

    pub fn install_id(&self) -> Option<String> {
        self.read()
            .ok()?
            .get("install")
            .and_then(Value::as_str)
            .map(str::to_owned)
    }

    pub fn set_at(&self) -> Option<Value> {
        let document = self.read().ok()?;
        Some(iso_value(document.get("set_at")))
    }

    pub fn cookie_name(&self) -> String {
        format!(
            "{COOKIE_PREFIX}{}",
            self.install_id().as_deref().unwrap_or("none")
        )
    }

    pub fn mfa_state(&self) -> Value {
        let document = self.read().ok();
        let mfa = document.as_ref().and_then(enrolled_mfa);
        json!({
            "available": document.is_some() && !self.trusted_local(),
            "enabled": mfa.is_some(),
            "enrolled": iso_value(mfa.and_then(|value| value["totp"].get("enrolled"))),
            "recovery_left": mfa.and_then(|value| value.get("recovery"))
                .and_then(Value::as_array).map_or(0, Vec::len),
        })
    }

    /// The credential as `Credential.data` accepts it, with Python's values and key order, for the
    /// console's answers. `None` where there is no readable, configured credential.
    pub fn document(&self) -> Option<Py> {
        self.read().ok()?;
        pyjson::loads(&fs::read_to_string(&self.path).ok()?)
    }

    /// `scheduled_state()`: the owner's standing word on scheduled activity. Fails closed.
    pub fn scheduled_state(&self) -> Py {
        let state = |allowed: bool, at: Py, why: Py| {
            pyjson::dict([("allowed", Py::Bool(allowed)), ("at", at), ("why", why)])
        };
        let Some(document) = self.document() else {
            return state(
                false,
                Py::None,
                Py::str("no readable owner credential on this installation"),
            );
        };
        let said = document.get("scheduled").filter(|said| said.is_dict());
        let at = said.and_then(|said| said.get("at")).cloned();
        let why = said.and_then(|said| said.get("why"));
        if said.is_some_and(|said| said.get("allowed") == Some(&Py::Bool(false))) {
            let why = why.filter(|why| why.truthy()).cloned();
            return state(false, at.unwrap_or(Py::None), why.unwrap_or(Py::str("")));
        }
        state(
            true,
            at.unwrap_or(Py::None),
            why.cloned().unwrap_or(Py::str("")),
        )
    }

    /// `set_scheduled()`: record the owner's word. The caller has checked a credential is there.
    pub fn set_scheduled(&self, allowed: bool, why: &str) -> Result<(), Refused> {
        let _writer = self.writer_lock()?;
        let mut document = self.read()?;
        document["scheduled"] = json!({
            "allowed": allowed, "at": iso(unix_seconds() as f64),
            "why": why.chars().take(200).collect::<String>()
        });
        self.write(&document)
    }

    /// `trust_local()`: the installation trusts its local owner. The passphrase and every device
    /// session end; nodes, the scheduled word, bindings, MFA and pairings are kept.
    pub fn trust_local(&self, accepted: &str) -> Result<(), Refused> {
        let accepted = accepted.trim();
        if accepted.is_empty() {
            return Err(Refused("say what the owner accepts".into()));
        }
        let _writer = self.writer_lock()?;
        let old = self.read().unwrap_or_default();
        let install = match old.get("install").and_then(Value::as_str) {
            Some(install) if !install.is_empty() => install.to_owned(),
            _ => random_hex::<6>()?,
        };
        let mut document = Map::new();
        document.insert("format".into(), FORMAT.into());
        document.insert(
            "about".into(),
            "Mentis owner credential: this installation trusts its local owner (no passphrase, no login). Not part of the Brain; never copied with it."
                .into(),
        );
        document.insert("install".into(), install.into());
        document.insert("set_at".into(), iso(unix_seconds() as f64).into());
        document.insert("mode".into(), TRUSTED_LOCAL.into());
        document.insert("accepted".into(), accepted.into());
        document.insert(
            "trusts".into(),
            "every owner request this server admits: this machine and the hosts MENTIS_ALLOWED_HOSTS names"
                .into(),
        );
        document.insert("sessions".into(), Value::Array(not_devices(&old)));
        keep(&old, &mut document);
        self.write(&Value::Object(document))
    }

    /// The live device session matching `token`, without exposing its digest.
    pub fn session(&self, token: &str) -> Result<Option<Value>, Refused> {
        if token.is_empty() || token.len() > 512 {
            return Ok(None);
        }
        let want = digest(token);
        let now = unix_seconds() as f64;
        let document = self.read()?;
        Ok(document
            .get("sessions")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .find(|row| {
                is_device(row)
                    && row.get("expires").and_then(Value::as_f64).unwrap_or(0.0) > now
                    && constant_time_eq(
                        want.as_bytes(),
                        row.get("sha256")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .as_bytes(),
                    )
            })
            .cloned()
            .map(|mut row| {
                row.as_object_mut().map(|fields| fields.remove("sha256"));
                row
            }))
    }

    pub fn setup_path(&self) -> PathBuf {
        self.path.with_file_name(format!(
            "{}.setup",
            self.path
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("owner-auth.json")
        ))
    }

    /// Make this process's first-run code. A restart replaces the old code; the file is user-only
    /// on Unix and is removed after successful setup.
    pub fn setup_code(&self) -> Result<Option<String>, Refused> {
        if self.configured() {
            return Ok(None);
        }
        let path = self.setup_path();
        let code = random_hex::<18>()?;
        let parent = path
            .parent()
            .ok_or_else(|| Refused("owner setup code has no parent".into()))?;
        fs::create_dir_all(parent)
            .map_err(|e| Refused(format!("cannot create {}: {e}", parent.display())))?;
        let mut options = OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options
            .open(&path)
            .map_err(|e| Refused(format!("cannot write {}: {e}", path.display())))?;
        writeln!(file, "{code}")
            .and_then(|_| file.sync_all())
            .map_err(|e| Refused(format!("cannot write {}: {e}", path.display())))?;
        Ok(Some(code))
    }

    pub fn setup(&self, code: &str, passphrase: &str) -> Result<(), Refused> {
        if self.configured() {
            return Err(Refused(
                "this installation already has its owner credential: log in".into(),
            ));
        }
        let expected = fs::read_to_string(self.setup_path())
            .map_err(|_| Refused("that setup code is not current".into()))?;
        if !constant_time_eq(expected.trim().as_bytes(), code.trim().as_bytes()) {
            return Err(Refused("that setup code is not current".into()));
        }
        self.set_passphrase(passphrase)?;
        let _ = fs::remove_file(self.setup_path());
        Ok(())
    }

    pub fn set_passphrase(&self, passphrase: &str) -> Result<(), Refused> {
        if passphrase.chars().count() < MIN_PASSPHRASE {
            return Err(Refused(format!(
                "a passphrase is at least {MIN_PASSPHRASE} characters"
            )));
        }
        let mut salt = [0u8; 16];
        getrandom::fill(&mut salt)
            .map_err(|e| Refused(format!("cannot obtain operating-system randomness: {e}")))?;
        let hash = derive(
            passphrase,
            &salt,
            SCRYPT_LOG_N,
            SCRYPT_R,
            SCRYPT_P,
            SCRYPT_LEN,
        )?;
        let _writer = self.writer_lock()?;
        let old = self.read().unwrap_or_default();
        let install = old
            .get("install")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .unwrap_or(random_hex::<6>()?);
        let mut document = Map::new();
        document.insert("format".into(), FORMAT.into());
        document.insert(
            "about".into(),
            "Mentis owner credential: a scrypt hash and session digests only. Not part of the Brain; never copied with it."
                .into(),
        );
        document.insert("install".into(), install.into());
        document.insert("set_at".into(), iso(unix_seconds() as f64).into());
        document.insert(
            "passphrase".into(),
            json!({
                "scheme": "scrypt", "n": SCRYPT_N, "r": SCRYPT_R, "p": SCRYPT_P,
                "salt": hex(&salt), "hash": hex(&hash)
            }),
        );
        document.insert("sessions".into(), Value::Array(not_devices(&old)));
        keep(&old, &mut document);
        self.write(&Value::Object(document))
    }

    pub fn verify_passphrase(&self, passphrase: &str) -> Result<bool, Refused> {
        let document = self.read()?;
        let Some(record) = document.get("passphrase").and_then(Value::as_object) else {
            return Ok(false);
        };
        if record.get("scheme").and_then(Value::as_str) != Some("scrypt") {
            return Ok(false);
        }
        let salt = decode_hex(record.get("salt").and_then(Value::as_str).unwrap_or(""))?;
        let expected = decode_hex(record.get("hash").and_then(Value::as_str).unwrap_or(""))?;
        let n = record.get("n").and_then(Value::as_u64).unwrap_or(0);
        if !n.is_power_of_two() || n == 0 {
            return Ok(false);
        }
        let log_n = n.trailing_zeros() as u8;
        let r = record.get("r").and_then(Value::as_u64).unwrap_or(0);
        let p = record.get("p").and_then(Value::as_u64).unwrap_or(0);
        let (Ok(r), Ok(p)) = (u32::try_from(r), u32::try_from(p)) else {
            return Ok(false);
        };
        let actual = derive(passphrase, &salt, log_n, r, p, expected.len())?;
        Ok(constant_time_eq(&actual, &expected))
    }

    /// Prove the passphrase and issue one device session. MFA-enabled credentials are refused here
    /// rather than ever falling back to passphrase-only.
    pub fn login(&self, passphrase: &str, kind: &str, label: &str) -> Result<String, Refused> {
        self.login_with_code(passphrase, None, kind, label)
    }

    /// Prove the local provider, including a one-use TOTP step or recovery code when enrolled.
    pub fn login_with_code(
        &self,
        passphrase: &str,
        code: Option<&str>,
        kind: &str,
        label: &str,
    ) -> Result<String, Refused> {
        if !DEVICE_KINDS.contains(&kind) {
            return Err(Refused(format!("{kind:?} is not a device session kind")));
        }
        let amr = self.prove(passphrase, code)?;
        self.issue_with_amr(kind, label, &amr)
    }

    /// Prove the local human afresh. When MFA is enrolled, its one-use state is committed before
    /// the caller may change any sign-in setting or issue a session.
    pub fn prove(
        &self,
        passphrase: &str,
        code: Option<&str>,
    ) -> Result<Vec<&'static str>, Refused> {
        let _writer = self.writer_lock()?;
        let mut document = self.read()?;
        let mfa = enrolled_mfa(&document);
        let has_mfa = mfa.is_some();
        if has_mfa && code.is_none_or(|code| code.trim().is_empty()) {
            return Err(Refused(
                "this installation asks for a code from the authenticator app (or a recovery code) as well"
                    .into(),
            ));
        }
        if !self.verify_passphrase(passphrase)? {
            return Err(Refused(if has_mfa {
                "that passphrase and code are not the owner's".into()
            } else {
                "that is not the owner's passphrase".into()
            }));
        }
        let amr = if let Some(mfa) = mfa {
            let change = second_factor(mfa, code.unwrap(), unix_seconds())?
                .ok_or_else(|| Refused("that passphrase and code are not the owner's".into()))?;
            match &change {
                SecondFactor::Totp(step) => document["mfa"]["totp"]["last_step"] = (*step).into(),
                SecondFactor::Recovery(digest) => {
                    let kept = document["mfa"]["recovery"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter(|value| value.as_str() != Some(digest))
                        .cloned()
                        .collect();
                    document["mfa"]["recovery"] = Value::Array(kept);
                }
            }
            self.write(&document)?;
            match change {
                SecondFactor::Totp(_) => vec!["pwd", "otp", "mfa"],
                SecondFactor::Recovery(_) => vec!["pwd", "recovery", "mfa"],
            }
        } else {
            vec!["pwd"]
        };
        Ok(amr)
    }

    pub fn issue(&self, kind: &str, label: &str) -> Result<String, Refused> {
        self.issue_with_amr(kind, label, &["pwd"])
    }

    fn issue_with_amr(&self, kind: &str, label: &str, amr: &[&str]) -> Result<String, Refused> {
        self.issue_subject(kind, label, "local", "owner", amr)
    }

    fn issue_subject(
        &self,
        kind: &str,
        label: &str,
        provider: &str,
        subject: &str,
        amr: &[&str],
    ) -> Result<String, Refused> {
        if !DEVICE_KINDS.contains(&kind) {
            return Err(Refused(format!("{kind:?} is not a device session kind")));
        }
        let _writer = self.writer_lock()?;
        let mut document = self.read()?;
        let now = unix_seconds();
        let token = random_hex::<32>()?;
        let digest = digest(&token);
        let rows = document
            .as_object_mut()
            .ok_or_else(|| Refused("owner credential is not an object".into()))?
            .entry("sessions")
            .or_insert_with(|| Value::Array(Vec::new()))
            .as_array_mut()
            .ok_or_else(|| Refused("owner credential sessions is not a list".into()))?;
        rows.retain(|row| row.get("expires").and_then(Value::as_f64).unwrap_or(0.0) > now as f64);
        let mut devices: Vec<Value> = rows.iter().filter(|row| is_device(row)).cloned().collect();
        let others: Vec<Value> = rows.iter().filter(|row| !is_device(row)).cloned().collect();
        devices.push(json!({
            "sha256": digest, "kind": kind, "label": label.chars().take(80).collect::<String>(),
            "device": "", "created": iso(now as f64), "last_used": iso(now as f64),
            "expires": (now + SESSION_TTL_S) as f64, "identity": "owner",
            "provider": provider.chars().take(80).collect::<String>(),
            "subject": subject.chars().take(255).collect::<String>(),
            "amr": amr.iter().take(6).map(|value| value.chars().take(20).collect::<String>()).collect::<Vec<_>>()
        }));
        let first = devices.len().saturating_sub(MOST_SESSIONS);
        *rows = others.into_iter().chain(devices.drain(first..)).collect();
        self.write(&document)?;
        Ok(token)
    }

    pub fn admits(&self, token: &str) -> Result<bool, Refused> {
        if token.is_empty() || token.len() > 512 {
            return Ok(false);
        }
        let want = digest(token);
        let now = unix_seconds() as f64;
        let document = self.read()?;
        let mut admitted = false;
        for row in document
            .get("sessions")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let same = constant_time_eq(
                want.as_bytes(),
                row.get("sha256")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .as_bytes(),
            );
            admitted |= same
                && is_device(row)
                && row.get("expires").and_then(Value::as_f64).unwrap_or(0.0) > now;
        }
        Ok(admitted)
    }

    pub fn revoke(&self, token: &str) -> Result<bool, Refused> {
        if token.is_empty() || token.len() > 512 {
            return Ok(false);
        }
        let _writer = self.writer_lock()?;
        let want = digest(token);
        let mut document = self.read()?;
        let rows = document
            .get_mut("sessions")
            .and_then(Value::as_array_mut)
            .ok_or_else(|| Refused("owner credential sessions is not a list".into()))?;
        let before = rows.len();
        rows.retain(|row| {
            !is_device(row)
                || !constant_time_eq(
                    want.as_bytes(),
                    row.get("sha256")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .as_bytes(),
                )
        });
        if rows.len() == before {
            return Ok(false);
        }
        self.write(&document)?;
        Ok(true)
    }

    /// Every live device and node credential, with no digest or token.
    pub fn sessions(&self, current_token: Option<&str>) -> Result<Vec<Value>, Refused> {
        let document = self.read()?;
        let now = unix_seconds() as f64;
        let mine = current_token.map(digest);
        Ok(document
            .get("sessions")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter(|row| row.get("expires").and_then(Value::as_f64).unwrap_or(0.0) > now)
            .filter_map(|row| {
                let kind = row.get("kind").and_then(Value::as_str)?;
                let principal = if DEVICE_KINDS.contains(&kind) {
                    "device"
                } else if kind == "node" {
                    "node"
                } else {
                    return None;
                };
                let digest = row.get("sha256").and_then(Value::as_str).unwrap_or("");
                let mut public = json!({
                    "id": digest.chars().take(SESSION_ID_LEN).collect::<String>(),
                    "kind": kind,
                    "principal": principal,
                    "label": row.get("label").and_then(Value::as_str).unwrap_or(""),
                    "device": row.get("device").and_then(Value::as_str).unwrap_or(""),
                    "created": iso_value(row.get("created")),
                    "last_used": iso_value(row.get("last_used").or_else(|| row.get("created"))),
                    "expires": iso_value(row.get("expires")),
                    "current": principal == "device" && mine.as_deref().is_some_and(|want| constant_time_eq(want.as_bytes(), digest.as_bytes())),
                });
                if principal == "device" {
                    public["provider"] = row
                        .get("provider")
                        .and_then(Value::as_str)
                        .unwrap_or("local")
                        .into();
                } else {
                    public["node"] = row.get("node").cloned().unwrap_or(Value::Null);
                }
                Some(public)
            })
            .collect())
    }

    pub fn revoke_id(&self, id: &str) -> Result<bool, Refused> {
        if id.len() != SESSION_ID_LEN || !id.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Ok(false);
        }
        let _writer = self.writer_lock()?;
        let mut document = self.read()?;
        let rows = document
            .get_mut("sessions")
            .and_then(Value::as_array_mut)
            .ok_or_else(|| Refused("owner credential sessions is not a list".into()))?;
        let before = rows.len();
        rows.retain(|row| {
            let digest = row.get("sha256").and_then(Value::as_str).unwrap_or("");
            !constant_time_eq(
                id.to_ascii_lowercase().as_bytes(),
                digest.get(..SESSION_ID_LEN).unwrap_or("").as_bytes(),
            )
        });
        if rows.len() == before {
            return Ok(false);
        }
        self.write(&document)?;
        Ok(true)
    }

    pub fn revoke_all(&self, keep_token: Option<&str>) -> Result<usize, Refused> {
        let _writer = self.writer_lock()?;
        let keep = keep_token.map(digest);
        let mut document = self.read()?;
        let rows = document
            .get_mut("sessions")
            .and_then(Value::as_array_mut)
            .ok_or_else(|| Refused("owner credential sessions is not a list".into()))?;
        let before = rows.len();
        rows.retain(|row| {
            !is_device(row)
                || keep.as_deref().is_some_and(|want| {
                    constant_time_eq(
                        want.as_bytes(),
                        row.get("sha256")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .as_bytes(),
                    )
                })
        });
        let ended = before - rows.len();
        if ended > 0 {
            self.write(&document)?;
        }
        Ok(ended)
    }

    /// The implicit local binding followed by every configured external owner binding.
    pub fn bindings(&self) -> Result<Vec<Value>, Refused> {
        let document = self.read()?;
        let mut rows = vec![json!({
            "provider": "local", "subject": "owner", "identity": "owner",
            "label": "the owner's passphrase", "implicit": true
        })];
        rows.extend(
            document
                .get("bindings")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter(|row| row.is_object())
                .cloned(),
        );
        Ok(rows)
    }

    /// Bind one OIDC subject after the caller has obtained fresh local-human proof.
    pub fn bind_external(&self, provider: &str, subject: &str, label: &str) -> Result<(), Refused> {
        if !provider.starts_with("oidc:") || provider.len() <= 5 {
            return Err(Refused(format!(
                "{provider:?} is not a provider a subject can be bound for"
            )));
        }
        let subject = subject.trim();
        if subject.is_empty() || subject.chars().count() > 255 {
            return Err(Refused("a subject is 1 to 255 characters".into()));
        }
        let _writer = self.writer_lock()?;
        let mut document = self.read()?;
        let rows = document
            .as_object_mut()
            .ok_or_else(|| Refused("owner credential is not an object".into()))?
            .entry("bindings")
            .or_insert_with(|| Value::Array(Vec::new()))
            .as_array_mut()
            .ok_or_else(|| Refused("owner credential bindings is not a list".into()))?;
        rows.retain(|row| {
            row.get("provider").and_then(Value::as_str) != Some(provider)
                || row.get("subject").and_then(Value::as_str) != Some(subject)
        });
        if rows.len() >= 32 {
            return Err(Refused("at most 32 bindings".into()));
        }
        rows.push(json!({
            "provider": provider, "subject": subject, "identity": "owner",
            "label": label.chars().take(80).collect::<String>(),
            "created": iso(unix_seconds() as f64)
        }));
        self.write(&document)
    }

    /// Remove a binding and every device session it admitted.
    pub fn unbind_external(&self, provider: &str, subject: &str) -> Result<bool, Refused> {
        let _writer = self.writer_lock()?;
        let mut document = self.read()?;
        let Some(rows) = document.get_mut("bindings").and_then(Value::as_array_mut) else {
            return Ok(false);
        };
        let before = rows.len();
        rows.retain(|row| {
            row.get("provider").and_then(Value::as_str) != Some(provider)
                || row.get("subject").and_then(Value::as_str) != Some(subject)
        });
        if rows.len() == before {
            return Ok(false);
        }
        if let Some(sessions) = document.get_mut("sessions").and_then(Value::as_array_mut) {
            sessions.retain(|row| {
                !is_device(row)
                    || row.get("provider").and_then(Value::as_str) != Some(provider)
                    || row.get("subject").and_then(Value::as_str) != Some(subject)
            });
        }
        self.write(&document)?;
        Ok(true)
    }

    /// Issue a device session only when this exact external subject is bound to the owner.
    pub fn session_for_external(
        &self,
        provider: &str,
        subject: &str,
        amr: &[String],
        kind: &str,
        label: &str,
    ) -> Result<String, Refused> {
        let document = self.read()?;
        let bound = document
            .get("bindings")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .any(|row| {
                row.get("provider").and_then(Value::as_str) == Some(provider)
                    && row.get("subject").and_then(Value::as_str) == Some(subject)
                    && row.get("identity").and_then(Value::as_str) == Some("owner")
            });
        if !bound {
            return Err(Refused("that sign-in is not linked to this Mentis".into()));
        }
        let amr: Vec<&str> = amr.iter().map(String::as_str).collect();
        self.issue_subject(kind, label, provider, subject, &amr)
    }

    pub fn mfa_begin(
        &self,
        passphrase: &str,
        code: Option<&str>,
    ) -> Result<(String, String), Refused> {
        self.prove(passphrase, code)?;
        let secret = new_mfa_secret()?;
        let account = format!(
            "owner ({})",
            self.install_id().as_deref().unwrap_or("this installation")
        );
        let label = percent(&format!("Mentis:{account}"));
        let uri = format!(
            "otpauth://totp/{label}?secret={secret}&issuer=Mentis&algorithm=SHA1&digits=6&period=30"
        );
        Ok((secret, uri))
    }

    pub fn mfa_confirm(&self, secret: &str, code: &str) -> Result<Vec<String>, Refused> {
        let now = unix_seconds();
        let step = matching_step(secret, code, now, None)?.ok_or_else(|| {
            Refused("that code is not the one the authenticator shows now".into())
        })?;
        let _writer = self.writer_lock()?;
        let mut document = self.read()?;
        let codes = new_recovery_codes()?;
        document["mfa"] = json!({
            "totp": {"secret": secret, "algorithm": "SHA1", "digits": 6, "period": 30,
                     "enrolled": iso(now as f64), "last_step": step},
            "recovery": codes.iter().filter_map(|code| recovery_digest(code)).collect::<Vec<_>>()
        });
        self.write(&document)?;
        Ok(codes)
    }

    pub fn mfa_disable(&self, passphrase: &str, code: &str) -> Result<(), Refused> {
        if enrolled_mfa(&self.read()?).is_none() {
            return Ok(());
        }
        self.prove(passphrase, Some(code))?;
        let _writer = self.writer_lock()?;
        let mut document = self.read()?;
        document
            .as_object_mut()
            .ok_or_else(|| Refused("owner credential is not an object".into()))?
            .remove("mfa");
        self.write(&document)
    }

    pub fn mfa_recovery(&self, passphrase: &str, code: &str) -> Result<Vec<String>, Refused> {
        if enrolled_mfa(&self.read()?).is_none() {
            return Err(Refused(
                "two-step sign-in is not on for this installation".into(),
            ));
        }
        self.prove(passphrase, Some(code))?;
        let _writer = self.writer_lock()?;
        let mut document = self.read()?;
        let codes = new_recovery_codes()?;
        document["mfa"]["recovery"] = codes
            .iter()
            .filter_map(|code| recovery_digest(code))
            .collect::<Vec<_>>()
            .into();
        self.write(&document)?;
        Ok(codes)
    }

    fn read(&self) -> Result<Value, Refused> {
        let bytes = fs::read(&self.path).map_err(|e| {
            Refused(format!(
                "cannot read owner credential {}: {e}",
                self.path.display()
            ))
        })?;
        let document: Value = serde_json::from_slice(&bytes).map_err(|e| {
            Refused(format!(
                "owner credential {} is not valid: {e}",
                self.path.display()
            ))
        })?;
        if document.get("format").and_then(Value::as_u64) != Some(FORMAT)
            || (!document.get("passphrase").is_some_and(Value::is_object)
                && document.get("mode").and_then(Value::as_str) != Some("trusted-local"))
        {
            return Err(Refused(format!(
                "owner credential {} is not configured",
                self.path.display()
            )));
        }
        Ok(document)
    }

    fn write(&self, document: &Value) -> Result<(), Refused> {
        let parent = self
            .path
            .parent()
            .ok_or_else(|| Refused("owner credential has no parent".into()))?;
        fs::create_dir_all(parent)
            .map_err(|e| Refused(format!("cannot create {}: {e}", parent.display())))?;
        let temporary = self.path.with_file_name(format!(
            ".{}.{}.tmp",
            self.path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("owner-auth"),
            std::process::id()
        ));
        let result = (|| -> Result<(), Refused> {
            let mut options = OpenOptions::new();
            options.write(true).create(true).truncate(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            let mut file = options
                .open(&temporary)
                .map_err(|e| Refused(format!("cannot write {}: {e}", temporary.display())))?;
            file.write_all(
                serde_json::to_string_pretty(document)
                    .map_err(|e| Refused(format!("cannot encode owner credential: {e}")))?
                    .as_bytes(),
            )
            .map_err(|e| Refused(format!("cannot write {}: {e}", temporary.display())))?;
            file.sync_all()
                .map_err(|e| Refused(format!("cannot sync {}: {e}", temporary.display())))?;
            replace(&temporary, &self.path)
                .map_err(|e| Refused(format!("cannot place {}: {e}", self.path.display())))
        })();
        if result.is_err() {
            let _ = fs::remove_file(&temporary);
        }
        result
    }
}

#[derive(Debug)]
enum SecondFactor {
    Totp(u64),
    Recovery(String),
}

/// The rows a change of how the owner signs in carries over: everything that is not a device
/// session (an execution node's token is not a human's login).
fn not_devices(old: &Value) -> Vec<Value> {
    old.get("sessions")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|row| row.is_object() && !is_device(row))
        .cloned()
        .collect()
}

/// `KEPT_ACROSS_LOGIN_CHANGES`.
fn keep(old: &Value, document: &mut Map<String, Value>) {
    for key in KEPT {
        if let Some(value) = old.get(*key) {
            document.insert((*key).into(), value.clone());
        }
    }
}

fn enrolled_mfa(document: &Value) -> Option<&Value> {
    let mfa = document.get("mfa")?;
    mfa.get("totp")?
        .get("secret")?
        .as_str()
        .is_some_and(|secret| !secret.is_empty())
        .then_some(mfa)
}

fn second_factor(mfa: &Value, code: &str, now: u64) -> Result<Option<SecondFactor>, Refused> {
    let totp = &mfa["totp"];
    let secret = totp.get("secret").and_then(Value::as_str).unwrap_or("");
    let last = totp.get("last_step").and_then(Value::as_u64);
    if let Some(step) = matching_step(secret, code, now, last)? {
        return Ok(Some(SecondFactor::Totp(step)));
    }
    let Some(want) = recovery_digest(code) else {
        return Ok(None);
    };
    for digest in mfa
        .get("recovery")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
    {
        if constant_time_eq(want.as_bytes(), digest.as_bytes()) {
            return Ok(Some(SecondFactor::Recovery(digest.to_owned())));
        }
    }
    Ok(None)
}

fn matching_step(
    secret: &str,
    code: &str,
    now: u64,
    last_step: Option<u64>,
) -> Result<Option<u64>, Refused> {
    let code: String = code.chars().filter(|c| !c.is_whitespace()).collect();
    if code.len() != 6 || !code.bytes().all(|byte| byte.is_ascii_digit()) {
        return Ok(None);
    }
    let key = decode_base32(secret)?;
    let current = now / 30;
    let mut found = None;
    for step in current.saturating_sub(1)..=current.saturating_add(1) {
        let candidate = hotp(&key, step)?;
        if constant_time_eq(candidate.as_bytes(), code.as_bytes())
            && last_step.is_none_or(|last| step > last)
            && found.is_none()
        {
            found = Some(step);
        }
    }
    Ok(found)
}

fn hotp(key: &[u8], counter: u64) -> Result<String, Refused> {
    let mut mac = Hmac::<Sha1>::new_from_slice(key)
        .map_err(|_| Refused("owner credential has an invalid TOTP secret".into()))?;
    mac.update(&counter.to_be_bytes());
    let bytes = mac.finalize().into_bytes();
    let offset = usize::from(bytes[19] & 0x0f);
    let value = (u32::from(bytes[offset] & 0x7f) << 24)
        | (u32::from(bytes[offset + 1]) << 16)
        | (u32::from(bytes[offset + 2]) << 8)
        | u32::from(bytes[offset + 3]);
    Ok(format!("{:06}", value % 1_000_000))
}

fn decode_base32(text: &str) -> Result<Vec<u8>, Refused> {
    let mut bits = 0u32;
    let mut held = 0u32;
    let mut out = Vec::new();
    for byte in text.bytes().filter(|byte| !byte.is_ascii_whitespace()) {
        if byte == b'=' {
            break;
        }
        let value = match byte.to_ascii_uppercase() {
            b'A'..=b'Z' => byte.to_ascii_uppercase() - b'A',
            b'2'..=b'7' => byte - b'2' + 26,
            _ => {
                return Err(Refused(
                    "owner credential has an invalid TOTP secret".into(),
                ));
            }
        };
        held = (held << 5) | u32::from(value);
        bits += 5;
        if bits >= 8 {
            bits -= 8;
            out.push((held >> bits) as u8);
            held &= (1u32 << bits).saturating_sub(1);
        }
    }
    if out.is_empty() {
        return Err(Refused(
            "owner credential has an invalid TOTP secret".into(),
        ));
    }
    Ok(out)
}

fn recovery_digest(code: &str) -> Option<String> {
    const ALPHABET: &str = "abcdefghjkmnpqrstuvwxyz23456789";
    let raw: String = code
        .chars()
        .filter(|c| !matches!(c, ' ' | '-' | '\t'))
        .flat_map(char::to_lowercase)
        .collect();
    if raw.len() != 16 || !raw.chars().all(|c| ALPHABET.contains(c)) {
        return None;
    }
    let mut hash = Sha256::new();
    hash.update(b"mentis-recovery\0");
    hash.update(raw.as_bytes());
    Some(hex(&hash.finalize()))
}

fn new_mfa_secret() -> Result<String, Refused> {
    let mut bytes = [0u8; 20];
    getrandom::fill(&mut bytes)
        .map_err(|e| Refused(format!("cannot obtain operating-system randomness: {e}")))?;
    const ALPHABET: &[u8; 32] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
    let mut held = 0u32;
    let mut bits = 0u32;
    let mut out = String::new();
    for byte in bytes {
        held = (held << 8) | u32::from(byte);
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            out.push(ALPHABET[((held >> bits) & 31) as usize] as char);
            held &= (1u32 << bits).saturating_sub(1);
        }
    }
    if bits > 0 {
        out.push(ALPHABET[((held << (5 - bits)) & 31) as usize] as char);
    }
    Ok(out)
}

fn new_recovery_codes() -> Result<Vec<String>, Refused> {
    const ALPHABET: &[u8; 31] = b"abcdefghjkmnpqrstuvwxyz23456789";
    let mut codes = Vec::with_capacity(10);
    while codes.len() < 10 {
        let mut raw = String::with_capacity(16);
        while raw.len() < 16 {
            let mut bytes = [0u8; 32];
            getrandom::fill(&mut bytes)
                .map_err(|e| Refused(format!("cannot obtain operating-system randomness: {e}")))?;
            for byte in bytes.into_iter().filter(|byte| *byte < 248) {
                raw.push(ALPHABET[usize::from(byte % 31)] as char);
                if raw.len() == 16 {
                    break;
                }
            }
        }
        codes.push(format!(
            "{}-{}-{}-{}",
            &raw[0..4],
            &raw[4..8],
            &raw[8..12],
            &raw[12..16]
        ));
    }
    Ok(codes)
}

fn percent(text: &str) -> String {
    let mut out = String::new();
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

pub fn credential_path(brain: &Path, named: Option<&Path>) -> PathBuf {
    if let Some(named) = named {
        return named.to_path_buf();
    }
    let name = format!(
        "{}.owner-auth.json",
        brain
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("brain")
    );
    brain.parent().unwrap_or_else(|| Path::new(".")).join(name)
}

fn derive(
    passphrase: &str,
    salt: &[u8],
    log_n: u8,
    r: u32,
    p: u32,
    length: usize,
) -> Result<Vec<u8>, Refused> {
    let params = Params::new(log_n, r, p).map_err(|e| {
        Refused(format!(
            "owner credential has invalid scrypt parameters: {e}"
        ))
    })?;
    let mut output = vec![0; length];
    scrypt(passphrase.as_bytes(), salt, &params, &mut output)
        .map_err(|e| Refused(format!("cannot derive owner credential: {e}")))?;
    Ok(output)
}

fn is_device(row: &Value) -> bool {
    row.get("kind")
        .and_then(Value::as_str)
        .is_some_and(|kind| DEVICE_KINDS.contains(&kind))
}

fn digest(token: &str) -> String {
    hex(&Sha256::digest(token.as_bytes()))
}

fn random_hex<const N: usize>() -> Result<String, Refused> {
    let mut bytes = [0u8; N];
    getrandom::fill(&mut bytes)
        .map_err(|e| Refused(format!("cannot obtain operating-system randomness: {e}")))?;
    Ok(hex(&bytes))
}

fn unix_seconds() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn iso_value(value: Option<&Value>) -> Value {
    match value {
        Some(Value::String(text)) => Value::String(text.clone()),
        Some(value) => value
            .as_f64()
            .map(iso)
            .map(Value::String)
            .unwrap_or(Value::Null),
        None => Value::Null,
    }
}

fn iso(at: f64) -> String {
    let secs = at.max(0.0) as i64;
    let (days, rest) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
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

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn decode_hex(text: &str) -> Result<Vec<u8>, Refused> {
    if !text.len().is_multiple_of(2) {
        return Err(Refused(
            "owner credential has invalid hexadecimal data".into(),
        ));
    }
    (0..text.len())
        .step_by(2)
        .map(|at| {
            u8::from_str_radix(&text[at..at + 2], 16)
                .map_err(|_| Refused("owner credential has invalid hexadecimal data".into()))
        })
        .collect()
}

fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    let mut difference = left.len() ^ right.len();
    for at in 0..left.len().max(right.len()) {
        difference |=
            usize::from(left.get(at).copied().unwrap_or(0) ^ right.get(at).copied().unwrap_or(0));
    }
    difference == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn totp_is_rfc_4226_hotp_with_a_thirty_second_counter_and_no_replay() {
        let secret = "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ";
        assert_eq!(matching_step(secret, "755224", 0, None).unwrap(), Some(0));
        assert_eq!(matching_step(secret, "287082", 59, None).unwrap(), Some(1));
        assert_eq!(matching_step(secret, "287082", 59, Some(1)).unwrap(), None);
        assert_eq!(matching_step(secret, "287 082", 59, None).unwrap(), Some(1));
    }

    #[test]
    fn mfa_enrolment_keeps_only_a_confirmed_secret_and_rotates_recovery_codes() {
        let dir =
            std::env::temp_dir().join(format!("mentis-owner-mfa-enrol-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let credential = Credential::new(dir.join("owner.json"));
        credential
            .set_passphrase("a sufficiently long enrollment passphrase")
            .unwrap();
        let (secret, uri) = credential
            .mfa_begin("a sufficiently long enrollment passphrase", None)
            .unwrap();
        assert_eq!(decode_base32(&secret).unwrap().len(), 20);
        assert!(
            uri.starts_with("otpauth://totp/Mentis%3Aowner%20%28"),
            "{uri}"
        );
        assert!(!credential.mfa_state()["enabled"].as_bool().unwrap());

        let code = hotp(&decode_base32(&secret).unwrap(), unix_seconds() / 30).unwrap();
        let recovery = credential.mfa_confirm(&secret, &code).unwrap();
        assert_eq!(recovery.len(), 10);
        assert!(recovery.iter().all(|code| code.len() == 19));
        assert_eq!(credential.mfa_state()["recovery_left"], 10);

        let rotated = credential
            .mfa_recovery("a sufficiently long enrollment passphrase", &recovery[0])
            .unwrap();
        assert_eq!(rotated.len(), 10);
        assert_ne!(rotated, recovery);
        credential
            .mfa_disable("a sufficiently long enrollment passphrase", &rotated[0])
            .unwrap();
        assert!(!credential.mfa_state()["enabled"].as_bool().unwrap());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn an_external_session_requires_its_binding_and_unbinding_ends_it() {
        let dir = std::env::temp_dir().join(format!(
            "mentis-owner-external-binding-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let credential = Credential::new(dir.join("owner.json"));
        credential
            .set_passphrase("a sufficiently long binding passphrase")
            .unwrap();
        assert!(
            credential
                .session_for_external(
                    "oidc:corp",
                    "user-42",
                    &["oidc".into(), "mfa".into()],
                    "cookie",
                    "Corp",
                )
                .is_err()
        );
        credential
            .bind_external("oidc:corp", "user-42", "owner@example.test")
            .unwrap();
        let token = credential
            .session_for_external(
                "oidc:corp",
                "user-42",
                &["oidc".into(), "mfa".into()],
                "cookie",
                "Corp",
            )
            .unwrap();
        assert!(credential.admits(&token).unwrap());
        assert_eq!(credential.bindings().unwrap().len(), 2);
        assert!(credential.unbind_external("oidc:corp", "user-42").unwrap());
        assert!(!credential.admits(&token).unwrap());
        assert!(!credential.unbind_external("oidc:corp", "user-42").unwrap());
        let _ = fs::remove_dir_all(dir);
    }
}

#[cfg(not(windows))]
fn replace(source: &Path, target: &Path) -> std::io::Result<()> {
    fs::rename(source, target)
}

#[cfg(windows)]
fn replace(source: &Path, target: &Path) -> std::io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{
        MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW,
    };
    let source: Vec<u16> = source.as_os_str().encode_wide().chain(Some(0)).collect();
    let target: Vec<u16> = target.as_os_str().encode_wide().chain(Some(0)).collect();
    // SAFETY: both buffers are NUL-terminated and remain live for the call.
    if unsafe {
        MoveFileExW(
            source.as_ptr(),
            target.as_ptr(),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
    } != 0
    {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}
