//! The owner's local credential, byte-compatible with `mentis.owner_auth`.
//!
//! Human proof, device sessions, execution-node credentials, and agent grants remain separate.
//! This module owns only the local passphrase and device sessions; unknown and node session kinds
//! are preserved but never admitted as owner sessions.

use crate::Refused;
use scrypt::{Params, scrypt};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub const FORMAT: u64 = 1;
pub const MIN_PASSPHRASE: usize = 12;
pub const SCRYPT_LOG_N: u8 = 15;
pub const SCRYPT_N: u64 = 1 << SCRYPT_LOG_N;
pub const SCRYPT_R: u32 = 8;
pub const SCRYPT_P: u32 = 1;
pub const SCRYPT_LEN: usize = 32;
pub const SESSION_TTL_S: u64 = 14 * 24 * 3600;
pub const MOST_SESSIONS: usize = 64;

const DEVICE_KINDS: &[&str] = &["cookie", "bearer"];
const KEPT: &[&str] = &["scheduled", "bindings", "mfa", "node_pairing"];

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

    pub fn configured(&self) -> bool {
        self.read().is_ok()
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
        document.insert("set_at".into(), unix_seconds().into());
        document.insert(
            "passphrase".into(),
            json!({
                "scheme": "scrypt", "n": SCRYPT_N, "r": SCRYPT_R, "p": SCRYPT_P,
                "salt": hex(&salt), "hash": hex(&hash)
            }),
        );
        let others = old
            .get("sessions")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter(|row| !is_device(row))
            .cloned()
            .collect();
        document.insert("sessions".into(), Value::Array(others));
        for key in KEPT {
            if let Some(value) = old.get(*key) {
                document.insert((*key).into(), value.clone());
            }
        }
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
    /// until the Rust TOTP provider is composed; they never fall back to passphrase-only.
    pub fn login(&self, passphrase: &str, kind: &str, label: &str) -> Result<String, Refused> {
        if !DEVICE_KINDS.contains(&kind) {
            return Err(Refused(format!("{kind:?} is not a device session kind")));
        }
        let document = self.read()?;
        if document.get("mfa").is_some() {
            return Err(Refused(
                "this owner credential requires a second factor".into(),
            ));
        }
        if !self.verify_passphrase(passphrase)? {
            return Err(Refused("that is not the owner's passphrase".into()));
        }
        self.issue(kind, label)
    }

    pub fn issue(&self, kind: &str, label: &str) -> Result<String, Refused> {
        if !DEVICE_KINDS.contains(&kind) {
            return Err(Refused(format!("{kind:?} is not a device session kind")));
        }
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
            "device": "", "created": now, "last_used": now,
            "expires": (now + SESSION_TTL_S) as f64, "identity": "owner",
            "provider": "local", "subject": "owner", "amr": ["pwd"]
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
    let params = Params::new(log_n, r, p, length).map_err(|e| {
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
