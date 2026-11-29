//! OpenID Connect providers kept beside the Brain, never in it.

use openidconnect::core::{CoreAuthenticationFlow, CoreClient, CoreProviderMetadata};
use openidconnect::reqwest;
use openidconnect::{
    AuthorizationCode, ClientId, ClientSecret, CsrfToken, IssuerUrl, Nonce, PkceCodeChallenge,
    PkceCodeVerifier, RedirectUrl, Scope, TokenResponse,
};
use serde_json::{Value, json};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

pub const PROVIDERS_ENV: &str = "MENTIS_AUTH_PROVIDERS_FILE";
pub const SUFFIX: &str = ".auth-providers.json";
pub const CALLBACK_PATH: &str = "/owner/oidc/callback";
pub const START_PATH: &str = "/owner/oidc/start";
pub const PENDING_TTL_S: u64 = 600;
pub const MOST_PENDING: usize = 32;

#[derive(Clone)]
pub struct Provider {
    pub name: String,
    pub label: String,
    pub issuer: String,
    pub client_id: String,
    pub client_secret: String,
    pub scopes: Vec<String>,
    pub redirect_uri: Option<String>,
}

impl Provider {
    pub fn id(&self) -> String {
        format!("oidc:{}", self.name)
    }
}

#[derive(Clone)]
pub struct Pending {
    pub provider: String,
    pub verifier: String,
    pub nonce: String,
    pub redirect_uri: String,
    pub browser: String,
    pub next: String,
    pub expires: u64,
    pub link: bool,
}

#[derive(Clone, Debug)]
pub struct Subject {
    pub provider: String,
    pub subject: String,
    pub amr: Vec<String>,
    pub label: String,
}

fn http_client() -> Result<reqwest::blocking::Client, String> {
    reqwest::blocking::ClientBuilder::new()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(std::time::Duration::from_secs(10))
        .build()
        .map_err(|error| format!("the identity-provider HTTP client cannot start: {error}"))
}

fn client(
    provider: &Provider,
    redirect_uri: &str,
) -> Result<
    CoreClient<
        openidconnect::EndpointSet,
        openidconnect::EndpointNotSet,
        openidconnect::EndpointNotSet,
        openidconnect::EndpointNotSet,
        openidconnect::EndpointMaybeSet,
        openidconnect::EndpointMaybeSet,
    >,
    String,
> {
    let http = http_client()?;
    let metadata = CoreProviderMetadata::discover(
        &IssuerUrl::new(provider.issuer.clone()).map_err(|error| error.to_string())?,
        &http,
    )
    .map_err(|error| format!("the identity provider could not be discovered: {error}"))?;
    Ok(CoreClient::from_provider_metadata(
        metadata,
        ClientId::new(provider.client_id.clone()),
        Some(ClientSecret::new(provider.client_secret.clone())),
    )
    .set_redirect_uri(
        RedirectUrl::new(redirect_uri.to_owned()).map_err(|error| error.to_string())?,
    ))
}

pub fn begin(
    provider: &Provider,
    redirect_uri: &str,
    next: &str,
    link: bool,
    now: u64,
) -> Result<(String, String, Pending), String> {
    let client = client(provider, redirect_uri)?;
    let (challenge, verifier) = PkceCodeChallenge::new_random_sha256();
    let mut request = client
        .authorize_url(
            CoreAuthenticationFlow::AuthorizationCode,
            CsrfToken::new_random,
            Nonce::new_random,
        )
        .set_pkce_challenge(challenge);
    for scope in &provider.scopes {
        request = request.add_scope(Scope::new(scope.clone()));
    }
    let (url, state, nonce) = request.url();
    let browser = crate::mars::links::random_hex(24)?;
    let pending = Pending {
        provider: provider.name.clone(),
        verifier: verifier.secret().to_owned(),
        nonce: nonce.secret().to_owned(),
        redirect_uri: redirect_uri.to_owned(),
        browser: browser.clone(),
        next: next.to_owned(),
        expires: now + PENDING_TTL_S,
        link,
    };
    Ok((url.to_string(), state.secret().to_owned(), pending))
}

pub fn finish(
    provider: &Provider,
    pending: &Pending,
    code: &str,
    browser: &str,
) -> Result<Subject, String> {
    if !constant_time_eq(browser.as_bytes(), pending.browser.as_bytes()) {
        return Err("this sign-in was started in another browser".into());
    }
    if code.is_empty() || code.len() > 2048 {
        return Err("the identity provider gave no code".into());
    }
    let http = http_client()?;
    let client = client(provider, &pending.redirect_uri)?;
    let token = client
        .exchange_code(AuthorizationCode::new(code.to_owned()))
        .map_err(|error| format!("the identity provider cannot exchange this code: {error}"))?
        .set_pkce_verifier(PkceCodeVerifier::new(pending.verifier.clone()))
        .request(&http)
        .map_err(|error| format!("the identity provider refused the code: {error}"))?;
    let id_token = token
        .id_token()
        .ok_or_else(|| "the identity provider gave no ID token".to_string())?;
    // This is the M7 trust boundary: verification fetches the discovered JWKS and checks the
    // signature, issuer, audience, expiry and nonce before any subject can reach a binding.
    let claims = id_token
        .claims(
            &client.id_token_verifier(),
            &Nonce::new(pending.nonce.clone()),
        )
        .map_err(|error| {
            format!("the identity provider's signed ID token is not valid: {error}")
        })?;
    let subject = claims.subject().as_str().to_owned();
    if subject.is_empty() || subject.len() > 255 {
        return Err("the identity provider names no subject".into());
    }
    let mut amr = vec!["oidc".to_owned()];
    amr.extend(
        claims
            .auth_method_refs()
            .into_iter()
            .flatten()
            .map(|value| value.as_str().to_owned()),
    );
    let label = claims
        .email()
        .map(|value| value.as_str())
        .or_else(|| claims.preferred_username().map(|value| value.as_str()))
        .unwrap_or(&subject)
        .chars()
        .take(80)
        .collect();
    Ok(Subject {
        provider: provider.id(),
        subject,
        amr,
        label,
    })
}

fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    let mut difference = left.len() ^ right.len();
    for at in 0..left.len().max(right.len()) {
        difference |=
            usize::from(left.get(at).copied().unwrap_or(0) ^ right.get(at).copied().unwrap_or(0));
    }
    difference == 0
}

pub fn path(brain: &Path) -> PathBuf {
    if let Some(named) = std::env::var_os(PROVIDERS_ENV) {
        let named = PathBuf::from(named);
        return if named.is_absolute() {
            named
        } else {
            std::env::current_dir()
                .unwrap_or_else(|_| PathBuf::from("."))
                .join(named)
        };
    }
    let brain = fs::canonicalize(brain).unwrap_or_else(|_| brain.to_path_buf());
    let name = brain
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or("brain");
    brain.with_file_name(format!("{name}{SUFFIX}"))
}

fn raw(path: &Path) -> Value {
    fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        .filter(|value| value.get("format").and_then(Value::as_u64) == Some(1))
        .unwrap_or_else(|| json!({"format": 1, "oidc": []}))
}

fn usable_url(value: &str, what: &str, issuer: bool) -> Result<String, String> {
    let value = value.trim();
    if value.is_empty() {
        return Err(format!("{what} is missing"));
    }
    let parsed = if issuer {
        IssuerUrl::new(value.to_owned()).map(|url| url.url().clone())
    } else {
        RedirectUrl::new(value.to_owned()).map(|url| url.url().clone())
    }
    .map_err(|_| format!("{what} is not a URL"))?;
    let loopback = matches!(parsed.host_str(), Some("127.0.0.1" | "::1" | "localhost"));
    if parsed.scheme() != "https" && !(parsed.scheme() == "http" && loopback) {
        return Err(format!(
            "{what} must be https (plain http only on loopback): {value:?}"
        ));
    }
    Ok(value.trim_end_matches('/').to_owned())
}

fn row_provider(row: &Value) -> Option<Provider> {
    let name = row.get("name")?.as_str()?.to_owned();
    if name.is_empty()
        || name.len() > 40
        || !name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
    {
        return None;
    }
    let issuer = usable_url(row.get("issuer")?.as_str()?, "issuer", true).ok()?;
    let redirect_uri = row
        .get("redirect_uri")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .map(|value| usable_url(value, "redirect_uri", false))
        .transpose()
        .ok()?;
    let client_id = row.get("client_id")?.as_str()?.to_owned();
    if client_id.is_empty() {
        return None;
    }
    let client_secret = row
        .get("client_secret")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .or_else(|| {
            row.get("client_secret_env")
                .and_then(Value::as_str)
                .and_then(|name| std::env::var(name).ok())
        })?;
    if client_secret.is_empty() {
        return None;
    }
    let mut scopes: Vec<String> = row
        .get("scopes")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect();
    if scopes.is_empty() {
        scopes = vec!["openid".into(), "email".into(), "profile".into()];
    } else if !scopes.iter().any(|scope| scope == "openid") {
        scopes.insert(0, "openid".into());
    }
    Some(Provider {
        label: row
            .get("label")
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
            .unwrap_or(&name)
            .chars()
            .take(60)
            .collect(),
        name,
        issuer,
        client_id,
        client_secret,
        scopes,
        redirect_uri,
    })
}

pub fn load(path: &Path) -> Vec<Provider> {
    raw(path)
        .get("oidc")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(row_provider)
        .collect()
}

pub fn settings(path: &Path) -> Vec<Value> {
    let usable = load(path);
    raw(path)
        .get("oidc")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|row| {
            let name = row.get("name")?.as_str()?;
            Some(json!({
                "name": name,
                "id": format!("oidc:{name}"),
                "label": row.get("label").and_then(Value::as_str).filter(|v| !v.is_empty()).unwrap_or(name),
                "issuer": row.get("issuer"),
                "client_id": row.get("client_id"),
                "redirect_uri": row.get("redirect_uri"),
                "has_secret": row.get("client_secret").is_some() || row.get("client_secret_env").is_some(),
                "usable": usable.iter().any(|provider| provider.name == name),
            }))
        })
        .collect()
}

pub struct Save<'a> {
    pub name: &'a str,
    pub label: &'a str,
    pub issuer: &'a str,
    pub client_id: &'a str,
    pub client_secret: Option<&'a str>,
    pub redirect_uri: Option<&'a str>,
}

pub fn save(path: &Path, request: Save<'_>) -> Result<Value, String> {
    let name = request.name.trim();
    if name.is_empty()
        || name.len() > 40
        || !name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
    {
        return Err("a provider's name is 1 to 40 letters, digits, - or _".into());
    }
    let issuer = usable_url(request.issuer, "the issuer", true)?;
    let client_id = request.client_id.trim();
    if client_id.is_empty() {
        return Err("a client id is required".into());
    }
    let redirect_uri = request
        .redirect_uri
        .filter(|value| !value.trim().is_empty())
        .map(|value| usable_url(value, "the redirect address", false))
        .transpose()?;
    let mut document = raw(path);
    let rows = document["oidc"]
        .as_array_mut()
        .ok_or_else(|| "the provider list is not an array".to_string())?;
    let old = rows
        .iter()
        .find(|row| row.get("name").and_then(Value::as_str) == Some(name))
        .cloned()
        .unwrap_or_else(|| json!({}));
    let secret = request
        .client_secret
        .filter(|value| !value.is_empty())
        .or_else(|| old.get("client_secret").and_then(Value::as_str));
    if secret.is_none() && old.get("client_secret_env").is_none() {
        return Err("a client secret is required".into());
    }
    let mut row = old.as_object().cloned().unwrap_or_default();
    row.insert("name".into(), name.into());
    row.insert(
        "label".into(),
        request
            .label
            .trim()
            .chars()
            .take(60)
            .collect::<String>()
            .into(),
    );
    row.insert("issuer".into(), issuer.clone().into());
    row.insert("client_id".into(), client_id.into());
    if let Some(secret) = request.client_secret.filter(|value| !value.is_empty()) {
        row.insert("client_secret".into(), secret.into());
        row.remove("client_secret_env");
    }
    if let Some(redirect_uri) = &redirect_uri {
        row.insert("redirect_uri".into(), redirect_uri.clone().into());
    }
    rows.retain(|row| row.get("name").and_then(Value::as_str) != Some(name));
    rows.push(Value::Object(row));
    write(path, &document)?;
    Ok(
        json!({"name": name, "label": request.label.trim().chars().take(60).collect::<String>(),
              "issuer": issuer, "client_id": client_id, "redirect_uri": redirect_uri}),
    )
}

pub fn remove(path: &Path, name: &str) -> Result<bool, String> {
    let mut document = raw(path);
    let rows = document["oidc"]
        .as_array_mut()
        .ok_or_else(|| "the provider list is not an array".to_string())?;
    let before = rows.len();
    rows.retain(|row| row.get("name").and_then(Value::as_str) != Some(name));
    if rows.len() == before {
        return Ok(false);
    }
    write(path, &document)?;
    Ok(true)
}

#[cfg(unix)]
fn replace(from: &Path, to: &Path) -> std::io::Result<()> {
    fs::rename(from, to)
}

#[cfg(windows)]
fn replace(from: &Path, to: &Path) -> std::io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{
        MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW,
    };
    let from: Vec<u16> = from.as_os_str().encode_wide().chain(Some(0)).collect();
    let to: Vec<u16> = to.as_os_str().encode_wide().chain(Some(0)).collect();
    if unsafe {
        MoveFileExW(
            from.as_ptr(),
            to.as_ptr(),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
    } == 0
    {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(())
    }
}

fn write(path: &Path, value: &Value) -> Result<(), String> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    let temp = parent.join(format!(
        ".auth-providers-{}",
        crate::mars::links::random_hex(6)?
    ));
    let result = (|| {
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&temp).map_err(|error| error.to_string())?;
        file.write_all(&serde_json::to_vec_pretty(value).map_err(|error| error.to_string())?)
            .and_then(|_| file.sync_all())
            .map_err(|error| error.to_string())?;
        replace(&temp, path).map_err(|error| error.to_string())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine;
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    use openidconnect::PrivateSigningKey;
    use openidconnect::core::{CoreJwsSigningAlgorithm, CoreRsaPrivateSigningKey};
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};

    // RFC 7520 section 3.4's published test key. It exists only in this loopback test issuer.
    const RSA_KEY: &str = "-----BEGIN RSA PRIVATE KEY-----\n\
MIIEowIBAAKCAQEAn4EPtAOCc9AlkeQHPzHStgAbgs7bTZLwUBZdR8/KuKPEHLd4\n\
rHVTeT+O+XV2jRojdNhxJWTDvNd7nqQ0VEiZQHz/AJmSCpMaJMRBSFKrKb2wqVwG\n\
U/NsYOYL+QtiWN2lbzcEe6XC0dApr5ydQLrHqkHHig3RBordaZ6Aj+oBHqFEHYpP\n\
e7Tpe+OfVfHd1E6cS6M1FZcD1NNLYD5lFHpPI9bTwJlsde3uhGqC0ZCuEHg8lhzw\n\
OHrtIQbS0FVbb9k3+tVTU4fg/3L/vniUFAKwuCLqKnS2BYwdq/mzSnbLY7h/qixo\n\
R7jig3//kRhuaxwUkRz5iaiQkqgc5gHdrNP5zwIDAQABAoIBAG1lAvQfhBUSKPJK\n\
Rn4dGbshj7zDSr2FjbQf4pIh/ZNtHk/jtavyO/HomZKV8V0NFExLNi7DUUvvLiW7\n\
0PgNYq5MDEjJCtSd10xoHa4QpLvYEZXWO7DQPwCmRofkOutf+NqyDS0QnvFvp2d+\n\
Lov6jn5C5yvUFgw6qWiLAPmzMFlkgxbtjFAWMJB0zBMy2BqjntOJ6KnqtYRMQUxw\n\
TgXZDF4rhYVKtQVOpfg6hIlsaoPNrF7dofizJ099OOgDmCaEYqM++bUlEHxgrIVk\n\
wZz+bg43dfJCocr9O5YX0iXaz3TOT5cpdtYbBX+C/5hwrqBWru4HbD3xz8cY1TnD\n\
qQa0M8ECgYEA3Slxg/DwTXJcb6095RoXygQCAZ5RnAvZlno1yhHtnUex/fp7AZ/9\n\
nRaO7HX/+SFfGQeutao2TDjDAWU4Vupk8rw9JR0AzZ0N2fvuIAmr/WCsmGpeNqQn\n\
ev1T7IyEsnh8UMt+n5CafhkikzhEsrmndH6LxOrvRJlsPp6Zv8bUq0kCgYEAuKE2\n\
dh+cTf6ERF4k4e/jy78GfPYUIaUyoSSJuBzp3Cubk3OCqs6grT8bR/cu0Dm1MZwW\n\
mtdqDyI95HrUeq3MP15vMMON8lHTeZu2lmKvwqW7anV5UzhM1iZ7z4yMkuUwFWoB\n\
vyY898EXvRD+hdqRxHlSqAZ192zB3pVFJ0s7pFcCgYAHw9W9eS8muPYv4ZhDu/fL\n\
2vorDmD1JqFcHCxZTOnX1NWWAj5hXzmrU0hvWvFC0P4ixddHf5Nqd6+5E9G3k4E5\n\
2IwZCnylu3bqCWNh8pT8T3Gf5FQsfPT5530T2BcsoPhUaeCnP499D+rb2mTnFYeg\n\
mnTT1B/Ue8KGLFFfn16GKQKBgAiw5gxnbocpXPaO6/OKxFFZ+6c0OjxfN2PogWce\n\
TU/k6ZzmShdaRKwDFXisxRJeNQ5Rx6qgS0jNFtbDhW8E8WFmQ5urCOqIOYk28EBi\n\
At4JySm4v+5P7yYBh8B8YD2l9j57z/s8hJAxEbn/q8uHP2ddQqvQKgtsni+pHSk9\n\
XGBfAoGBANz4qr10DdM8DHhPrAb2YItvPVz/VwkBd1Vqj8zCpyIEKe/07oKOvjWQ\n\
SgkLDH9x2hBgY01SbP43CvPk0V72invu2TGkI/FXwXWJLLG7tDSgw4YyfhrYrHmg\n\
1Vre3XB9HH8MYBVB6UIexaAq4xSeoemRKTBesZro7OKjKT8/GmiO\n\
-----END RSA PRIVATE KEY-----";

    fn issuer() -> (String, Arc<Mutex<String>>, Arc<AtomicBool>) {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let nonce = Arc::new(Mutex::new(String::new()));
        let corrupt = Arc::new(AtomicBool::new(false));
        let held_nonce = Arc::clone(&nonce);
        let held_corrupt = Arc::clone(&corrupt);
        let held_origin = origin.clone();
        std::thread::spawn(move || {
            let key = CoreRsaPrivateSigningKey::from_pem(RSA_KEY, None).unwrap();
            let jwk = serde_json::to_value(key.as_verification_key()).unwrap();
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let mut request = Vec::new();
                let mut chunk = [0u8; 4096];
                loop {
                    let got = stream.read(&mut chunk).unwrap();
                    if got == 0 {
                        break;
                    }
                    request.extend_from_slice(&chunk[..got]);
                    if let Some(head) = request.windows(4).position(|part| part == b"\r\n\r\n") {
                        let headers = String::from_utf8_lossy(&request[..head]);
                        let length = headers
                            .lines()
                            .find_map(|line| line.strip_prefix("Content-Length: "))
                            .and_then(|value| value.parse::<usize>().ok())
                            .unwrap_or(0);
                        if request.len() >= head + 4 + length {
                            break;
                        }
                    }
                }
                let line = String::from_utf8_lossy(&request)
                    .lines()
                    .next()
                    .unwrap_or("")
                    .to_owned();
                let body = if line.starts_with("GET /.well-known/openid-configuration ") {
                    json!({
                        "issuer": held_origin,
                        "authorization_endpoint": format!("{held_origin}/authorize"),
                        "token_endpoint": format!("{held_origin}/token"),
                        "jwks_uri": format!("{held_origin}/jwks"),
                        "response_types_supported": ["code"],
                        "subject_types_supported": ["public"],
                        "id_token_signing_alg_values_supported": ["RS256"],
                        "code_challenge_methods_supported": ["S256"]
                    })
                } else if line.starts_with("GET /jwks ") {
                    json!({"keys": [jwk.clone()]})
                } else if line.starts_with("POST /token ") {
                    let at = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .unwrap()
                        .as_secs();
                    let header = URL_SAFE_NO_PAD.encode(br#"{"alg":"RS256","typ":"JWT"}"#);
                    let claims = URL_SAFE_NO_PAD.encode(
                        serde_json::to_vec(&json!({
                            "iss": held_origin,
                            "aud": "mentis-client",
                            "sub": "user-42",
                            "exp": at + 300,
                            "iat": at,
                            "nonce": held_nonce.lock().unwrap().clone(),
                            "email": "owner@example.test",
                            "amr": ["pwd", "mfa"]
                        }))
                        .unwrap(),
                    );
                    let input = format!("{header}.{claims}");
                    let mut signature = key
                        .sign(
                            &CoreJwsSigningAlgorithm::RsaSsaPkcs1V15Sha256,
                            input.as_bytes(),
                        )
                        .unwrap();
                    if held_corrupt.load(Ordering::SeqCst) {
                        signature[0] ^= 1;
                    }
                    json!({
                        "access_token": "access",
                        "token_type": "Bearer",
                        "id_token": format!("{input}.{}", URL_SAFE_NO_PAD.encode(signature))
                    })
                } else {
                    json!({"error": "not_found"})
                };
                let raw = body.to_string();
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    raw.len(),
                    raw
                )
                .unwrap();
            }
        });
        (origin, nonce, corrupt)
    }

    #[test]
    fn signed_jwks_token_is_required_before_an_external_subject_exists() {
        let (origin, nonce, corrupt) = issuer();
        let provider = Provider {
            name: "corp".into(),
            label: "Corp".into(),
            issuer: origin,
            client_id: "mentis-client".into(),
            client_secret: "secret".into(),
            scopes: vec!["openid".into()],
            redirect_uri: None,
        };
        let (_, _, pending) =
            begin(&provider, "http://127.0.0.1/callback", "/quiet", false, 1).unwrap();
        *nonce.lock().unwrap() = pending.nonce.clone();
        let subject = finish(&provider, &pending, "code", &pending.browser).unwrap();
        assert_eq!(subject.provider, "oidc:corp");
        assert_eq!(subject.subject, "user-42");
        assert_eq!(subject.amr, ["oidc", "pwd", "mfa"]);

        let (_, _, pending) =
            begin(&provider, "http://127.0.0.1/callback", "/quiet", false, 1).unwrap();
        *nonce.lock().unwrap() = "another sign-in's nonce".into();
        let error = finish(&provider, &pending, "code", &pending.browser).unwrap_err();
        assert!(error.contains("signed ID token is not valid"), "{error}");

        let (_, _, pending) =
            begin(&provider, "http://127.0.0.1/callback", "/quiet", false, 1).unwrap();
        *nonce.lock().unwrap() = pending.nonce.clone();
        corrupt.store(true, Ordering::SeqCst);
        let error = finish(&provider, &pending, "code", &pending.browser).unwrap_err();
        assert!(error.contains("signed ID token is not valid"), "{error}");
    }
}
