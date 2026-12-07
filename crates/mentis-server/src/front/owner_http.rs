//! Browser owner authentication answered by the Rust core.
//!
//! These routes are process concerns, not Brain routes, and therefore precede the compatibility
//! route table. They use the same credential implementation as the packaged `mentis owner` CLI.

use mentis_install::owner_auth::{Credential, MIN_PASSPHRASE, SESSION_TTL_S};
use serde_json::{Value, json};
use tokio::net::TcpStream;

use super::Shared;
use super::answers::{self, Written};
use super::checks;
use super::door::read_body;
use super::head::Head;

const LOGIN_PAGE: &str = "/owner/login";
const SETUP_PAGE: &str = "/owner/setup";
const SESSION: &str = "/api/owner/session";
const SECURITY: &str = "/api/owner/security";
const SESSIONS: &str = "/api/owner/sessions";
const LOGIN: &str = "/api/owner/login";
const LOGOUT: &str = "/api/owner/logout";
const SETUP: &str = "/api/owner/setup";
const SESSIONS_REVOKE: &str = "/api/owner/sessions/revoke";
const SESSIONS_OTHERS: &str = "/api/owner/sessions/others";
const PASSPHRASE: &str = "/api/owner/passphrase";
const MFA_BEGIN: &str = "/api/owner/mfa/begin";
const MFA_CONFIRM: &str = "/api/owner/mfa/confirm";
const MFA_DISABLE: &str = "/api/owner/mfa/disable";
const MFA_RECOVERY: &str = "/api/owner/mfa/recovery";
const NODE_PAIR: &str = "/api/owner/nodes/pair";
const PROVIDERS_SAVE: &str = "/api/owner/providers/save";
const PROVIDERS_REMOVE: &str = "/api/owner/providers/remove";
const BINDINGS_REMOVE: &str = "/api/owner/bindings/remove";
const OIDC_LINK: &str = "/api/owner/oidc/link";
const BODY_MOST: u64 = 64 * 1024;

pub enum Ended {
    Answered(Written),
    ClientGone,
}

pub fn owns(method: &str, path: &str) -> bool {
    matches!(
        (method, path),
        (
            "GET",
            LOGIN_PAGE
                | SETUP_PAGE
                | SESSION
                | SECURITY
                | SESSIONS
                | super::oidc::START_PATH
                | super::oidc::CALLBACK_PATH
        ) | (
            "POST",
            LOGIN
                | LOGOUT
                | SETUP
                | SESSIONS_REVOKE
                | SESSIONS_OTHERS
                | PASSPHRASE
                | MFA_BEGIN
                | MFA_CONFIRM
                | MFA_DISABLE
                | MFA_RECOVERY
                | NODE_PAIR
                | PROVIDERS_SAVE
                | PROVIDERS_REMOVE
                | BINDINGS_REMOVE
                | OIDC_LINK
        )
    )
}

fn presented<'a>(
    head: &'a Head,
    credential: &Credential,
) -> (Option<&'a str>, Option<&'static str>) {
    if let Some(auth) = head.get("Authorization")
        && auth.len() >= 7
        && auth.is_char_boundary(7)
        && auth[..7].eq_ignore_ascii_case("bearer ")
    {
        return (
            Some(auth[7..].trim()).filter(|value| !value.is_empty()),
            Some("bearer"),
        );
    }
    let name = credential.cookie_name();
    let token = head
        .headers
        .iter()
        .filter(|header| header.name.eq_ignore_ascii_case("Cookie"))
        .flat_map(|header| header.value.split(';'))
        .find_map(|part| {
            let (key, value) = part.trim().split_once('=')?;
            (key == name && !value.is_empty()).then(|| value.trim().trim_matches('"'))
        });
    (token, token.map(|_| "cookie"))
}

fn session_cookie(name: &str, token: &str, secure: bool) -> String {
    format!(
        "{name}={token}; HttpOnly; SameSite=Strict; Path=/; Max-Age={SESSION_TTL_S}{}",
        if secure { "; Secure" } else { "" }
    )
}

fn clear_cookie(name: &str, secure: bool) -> String {
    format!(
        "{name}=; HttpOnly; SameSite=Strict; Path=/; Max-Age=0{}",
        if secure { "; Secure" } else { "" }
    )
}

fn oidc_cookie(name: &str, value: &str, secure: bool) -> String {
    format!(
        "{name}={value}; HttpOnly; SameSite=Lax; Path={}; Max-Age={}{}",
        super::oidc::CALLBACK_PATH,
        super::oidc::PENDING_TTL_S,
        if secure { "; Secure" } else { "" }
    )
}

fn clear_oidc_cookie(name: &str, secure: bool) -> String {
    format!(
        "{name}=; HttpOnly; SameSite=Lax; Path={}; Max-Age=0{}",
        super::oidc::CALLBACK_PATH,
        if secure { "; Secure" } else { "" }
    )
}

fn json_answer(code: u16, value: Value, client_closes: bool) -> Written {
    answers::send_json(code, &value.to_string(), false, client_closes)
}

fn json_with_cookie(code: u16, value: Value, cookie: &str, client_closes: bool) -> Written {
    let body = value.to_string();
    answers::send_with_headers(
        code,
        "application/json",
        body.as_bytes(),
        false,
        client_closes,
        &[("Set-Cookie", cookie)],
    )
}

fn refused(error: impl Into<String>, kind: &str, code: u16, client_closes: bool) -> Written {
    json_answer(
        code,
        json!({"error": error.into(), "kind": kind}),
        client_closes,
    )
}

fn nonce() -> String {
    let mut bytes = [0u8; 16];
    if getrandom::fill(&mut bytes).is_err() {
        return format!("mentis-{}", std::process::id());
    }
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |value| value.as_secs())
}

fn iso(at: u64) -> String {
    let (days, rest) = (at / 86_400, at % 86_400);
    let z = days + 719_468;
    let era = z / 146_097;
    let doe = z % 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + u64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}+00:00",
        rest / 3600,
        rest % 3600 / 60,
        rest % 60
    )
}

/// Owner-only projection of node hello facts. Never serialize a hello wholesale: it may carry
/// workspace paths, executable names, environment metadata or future private fields.
fn fleet_machine(node: &str, label: &str, linked: bool, facts: Option<&Value>, at: f64) -> Value {
    let number = |value: Option<&Value>| {
        value
            .and_then(Value::as_u64)
            .map_or(Value::Null, Value::from)
    };
    let facts = facts.unwrap_or(&Value::Null);
    let machine = &facts["machine"];
    let received = facts["received_at"]
        .as_f64()
        .filter(|n| n.is_finite() && *n > 0.0 && *n <= at);
    let age = received.map(|n| at - n);
    let has_measurement = ["cpus", "memory_total_mb", "memory_available_mb"]
        .iter()
        .any(|key| machine[*key].as_u64().is_some());
    let (state, reason) = if !linked {
        (
            "unknown",
            "Node is not linked; current measurements are unavailable.",
        )
    } else if !has_measurement || age.is_none() {
        (
            "unknown",
            "Node has not supplied a usable measurement with a receipt time.",
        )
    } else if age.is_some_and(|age| age > crate::mars::machine::STALE_AFTER_S) {
        ("stale", "Last measurement is older than 300 seconds.")
    } else {
        (
            "measured",
            "Measurement received within the last 300 seconds.",
        )
    };
    let symbol = |value: &Value| -> Value {
        value
            .as_str()
            .filter(|s| {
                !s.is_empty()
                    && s.len() <= 80
                    && s.bytes()
                        .all(|c| c.is_ascii_alphanumeric() || b"._-:".contains(&c))
            })
            .map_or(Value::Null, |s| json!(s))
    };
    let capabilities: Vec<Value> = facts["capabilities"]
        .as_array()
        .into_iter()
        .flatten()
        .take(64)
        .map(symbol)
        .filter(|v| !v.is_null())
        .collect();
    let commit = facts["commit"]
        .as_str()
        .filter(|s| (7..=64).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_hexdigit()));
    // A declaration is a budget, not a host measurement or a count of occupied slots.
    let jobs = &facts["jobs"];
    json!({
        "node": node, "label": label, "kind": if node == crate::mars::LOCAL { "server" } else { "remote" },
        "status": if node == crate::mars::LOCAL { "local" } else if linked { "linked" } else { "not linked" },
        "platform": symbol(&facts["platform"]), "commit": commit,
        "release_match": commit.zip(crate::mars::build_commit()).map(|(node, server)| node.eq_ignore_ascii_case(server)),
        "freshness": {"state": state, "reason": reason, "received_at": received,
            "age_s": age, "stale_after_s": crate::mars::machine::STALE_AFTER_S},
        "declared": {"capabilities": capabilities, "job_slots": number(jobs.get("slots")),
            "job_cpus": number(jobs.get("cpus")), "job_memory_mb": number(jobs.get("memoryMb"))},
        "measured": {"cpus": number(machine.get("cpus")),
            "memory_total_mb": number(machine.get("memory_total_mb")),
            "memory_available_mb": number(machine.get("memory_available_mb")),
            "cpu_utilization_pct": null, "memory_utilization_pct": null},
        "unavailable": {
            "utilization": "CPU and memory utilization are not reported by this projection.",
            "runtimes": "Runtime inventory and quotas are not reported by node hello.",
            "disk": "Disk telemetry is omitted from this owner projection."
        }
    })
}

fn owner_fleet(shared: &Shared, nodes: &[Value]) -> Value {
    let at = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0.0, |value| value.as_secs_f64());
    let mut local = crate::mars::local_facts().unwrap_or_else(|| json!({}));
    local["machine"] = crate::mars::machine::measure(&[]);
    local["received_at"] = json!(at);
    local["platform"] = json!(crate::mars::node_jobs::platform());
    local["commit"] = json!(crate::mars::build_commit());
    let mut machines = vec![fleet_machine(
        crate::mars::LOCAL,
        "Mentis server",
        true,
        Some(&local),
        at,
    )];
    let mut seen = std::collections::BTreeSet::new();
    for row in nodes {
        let node = row["node"].as_str().unwrap_or("");
        if node.is_empty() || node == crate::mars::LOCAL || !seen.insert(node) {
            continue;
        }
        let link = shared.mars.remote(node);
        let facts = link.as_ref().and_then(|link| link.facts());
        machines.push(fleet_machine(
            node,
            row["label"].as_str().unwrap_or(node),
            link.is_some(),
            facts.as_ref(),
            at,
        ));
    }
    json!({"format": 1, "observed_at": at, "machines": machines})
}

#[cfg(test)]
mod fleet_tests {
    use super::*;

    #[test]
    fn fleet_allowlist_drops_secrets_paths_and_unknown_nested_fields() {
        let facts = json!({"secret": "boot-secret", "workspaces": ["C:/private"],
            "mars": "C:/private/mars.exe", "platform": "windows-x86_64", "commit": "abcdef1234567",
            "received_at": 900.0, "capabilities": ["repo:mentis", "C:/private", {"token": "secret"}],
            "jobs": {"slots": 3, "cpus": 4, "memoryMb": 0, "env": ["SECRET"], "root": "C:/private"},
            "machine": {"cpus": 8, "memory_total_mb": 16000, "memory_available_mb": 0,
                "disk": [{"place": "C:/private", "unavailable": "private error"}],
                "unavailable": {"memory": "C:/private"}, "token": "secret", "cpu_pct": 42}});
        let public = fleet_machine("n1", "Node", true, Some(&facts), 1000.0);
        assert_eq!(public["declared"]["capabilities"], json!(["repo:mentis"]));
        assert_eq!(public["declared"]["job_slots"], 3);
        assert_eq!(public["declared"]["job_memory_mb"], 0);
        assert_eq!(public["measured"]["memory_available_mb"], 0);
        assert!(public["measured"]["cpu_utilization_pct"].is_null());
        for private in [
            "boot-secret",
            "C:/private",
            "SECRET",
            "private error",
            "42",
            "mars.exe",
        ] {
            assert!(!public.to_string().contains(private), "{private}: {public}");
        }
    }

    #[test]
    fn fleet_freshness_uses_receipt_age_and_the_existing_stale_threshold() {
        let facts =
            json!({"received_at": 100.0, "machine": {"cpus": 8, "state": "measured", "age_s": 0}});
        for (at, state) in [(400.0, "measured"), (400.1, "stale")] {
            let public = fleet_machine("n1", "Node", true, Some(&facts), at);
            assert_eq!(public["freshness"]["state"], state);
            assert_eq!(public["freshness"]["age_s"], at - 100.0);
            assert!(public["freshness"]["reason"].as_str().unwrap().len() > 10);
        }
    }

    #[test]
    fn fleet_missing_future_and_disconnected_receipts_are_unknown() {
        for (linked, facts) in [
            (true, Value::Null),
            (false, json!({"received_at": 100.0, "machine": {"cpus": 8}})),
            (true, json!({"received_at": 2000.0, "machine": {"cpus": 8}})),
        ] {
            let public = fleet_machine("n1", "Node", linked, Some(&facts), 1000.0);
            assert_eq!(public["freshness"]["state"], "unknown");
        }
    }

    #[test]
    fn fleet_missing_and_invalid_numbers_are_null_never_zero() {
        let facts = json!({"received_at": 100.0, "machine": {"cpus": -1, "memory_total_mb": "16000"},
            "jobs": {"slots": -1, "cpus": "4"}, "commit": "C:/secret", "platform": "C:/private"});
        let public = fleet_machine("n1", "Node", true, Some(&facts), 100.0);
        assert!(public["declared"]["job_slots"].is_null());
        assert!(public["declared"]["job_cpus"].is_null());
        assert!(public["measured"]["cpus"].is_null());
        assert!(public["measured"]["memory_total_mb"].is_null());
        assert!(public["commit"].is_null());
        assert!(public["platform"].is_null());
        assert_eq!(public["freshness"]["state"], "unknown");
    }
}

fn page(title: &str, form: &str, script: &str, client_closes: bool) -> Written {
    let nonce = nonce();
    let body = format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width,initial-scale=1\"><meta name=\"referrer\" content=\"no-referrer\"><title>{title}</title><style>:root{{color-scheme:light dark;font-family:system-ui,sans-serif}}body{{margin:0;min-height:100vh;display:grid;place-items:center}}main,form{{width:min(24rem,calc(100vw - 2rem));display:grid;gap:.75rem}}h1,p{{margin:0}}input,button{{font:inherit;padding:.55rem .7rem}}</style></head><body>{form}<script nonce=\"{nonce}\">{script}</script></body></html>"
    );
    let csp = format!(
        "default-src 'none'; style-src 'unsafe-inline'; script-src 'nonce-{nonce}'; connect-src 'self'; form-action 'self'; base-uri 'none'; frame-ancestors 'none'"
    );
    answers::send_with_headers(
        200,
        "text/html; charset=utf-8",
        body.as_bytes(),
        false,
        client_closes,
        &[
            ("Content-Security-Policy", &csp),
            ("X-Frame-Options", "DENY"),
            ("X-Content-Type-Options", "nosniff"),
            ("Referrer-Policy", "no-referrer"),
        ],
    )
}

fn escape(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

fn decoded(value: &str) -> Option<String> {
    let mut out = Vec::with_capacity(value.len());
    let bytes = value.as_bytes();
    let mut at = 0;
    while at < bytes.len() {
        match bytes[at] {
            b'+' => out.push(b' '),
            b'%' if at + 2 < bytes.len() => {
                let pair = std::str::from_utf8(&bytes[at + 1..at + 3]).ok()?;
                out.push(u8::from_str_radix(pair, 16).ok()?);
                at += 2;
            }
            byte if byte.is_ascii() => out.push(byte),
            _ => return None,
        }
        at += 1;
    }
    String::from_utf8(out).ok()
}

fn query(head: &Head) -> std::collections::HashMap<String, String> {
    let target = match &head.line {
        super::head::Line::Plain { target, .. } | super::head::Line::Bare { target } => target,
        _ => return std::collections::HashMap::new(),
    };
    target
        .split_once('?')
        .map(|(_, query)| query)
        .unwrap_or("")
        .split('&')
        .filter_map(|part| {
            let (name, value) = part.split_once('=').unwrap_or((part, ""));
            Some((decoded(name)?, decoded(value)?))
        })
        .collect()
}

fn safe_next(value: Option<&String>) -> String {
    value
        .filter(|value| {
            value.starts_with('/') && !value.starts_with("//") && !value.starts_with("/\\")
        })
        .cloned()
        .unwrap_or_else(|| "/".into())
}

fn browser_cookie(head: &Head, name: &str) -> String {
    head.headers
        .iter()
        .filter(|header| header.name.eq_ignore_ascii_case("Cookie"))
        .flat_map(|header| header.value.split(';'))
        .find_map(|part| {
            let (key, value) = part.trim().split_once('=')?;
            (key == name).then(|| value.to_owned())
        })
        .unwrap_or_default()
}

fn message_page(code: u16, title: &str, text: &str, client_closes: bool) -> Written {
    let body = format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><meta name=\"referrer\" content=\"no-referrer\"><title>{}</title></head><body><main><h1>{}</h1><p>{}</p><p><a href=\"/owner/login\">Sign in</a></p></main></body></html>",
        escape(title),
        escape(title),
        escape(text)
    );
    answers::send_with_headers(
        code,
        "text/html; charset=utf-8",
        body.as_bytes(),
        false,
        client_closes,
        &[
            (
                "Content-Security-Policy",
                "default-src 'none'; style-src 'none'; frame-ancestors 'none'",
            ),
            ("X-Frame-Options", "DENY"),
            ("X-Content-Type-Options", "nosniff"),
            ("Referrer-Policy", "no-referrer"),
        ],
    )
}

fn login_page(
    configured: bool,
    mfa: bool,
    providers: &[super::oidc::Provider],
    client_closes: bool,
) -> Written {
    let note = if configured {
        "Sign in to this Mentis installation."
    } else {
        "This installation is not set up yet. Use the setup link supplied by its installer."
    };
    let code = if mfa {
        "<input id=\"c\" inputmode=\"numeric\" autocomplete=\"one-time-code\" placeholder=\"Authenticator or recovery code\" required>"
    } else {
        "<input id=\"c\" type=\"hidden\">"
    };
    let methods = providers
        .iter()
        .map(|provider| {
            format!(
                "<a href=\"/owner/oidc/start?provider={}\">Sign in with {}</a>",
                provider.name,
                escape(&provider.label)
            )
        })
        .collect::<Vec<_>>()
        .join("");
    let form = format!(
        "<main><form id=\"f\"><h1>Sign in to Mentis</h1><p>{note}</p><input type=\"text\" autocomplete=\"username\" value=\"owner\" hidden><input id=\"p\" type=\"password\" autocomplete=\"current-password\" placeholder=\"Passphrase\" required>{code}<button>Sign in</button><p id=\"said\" role=\"status\"></p></form>{methods}</main>"
    );
    page(
        "Sign in to Mentis",
        &form,
        "const f=document.getElementById('f'),s=document.getElementById('said');f.addEventListener('submit',async e=>{e.preventDefault();s.textContent='Signing in…';const c=document.getElementById('c').value.trim();const r=await fetch('/api/owner/login',{method:'POST',credentials:'same-origin',headers:{'Content-Type':'application/json','X-Mentis-Client':'1'},body:JSON.stringify({passphrase:document.getElementById('p').value,...(c?{code:c}:{})})});const j=await r.json().catch(()=>({}));if(r.ok){const q=new URLSearchParams(location.search).get('next');location.replace(q&&q.startsWith('/')&&!q.startsWith('//')&&!q.startsWith('/\\\\')?q:'/');return}s.textContent=j.error||('refused: '+r.status)});",
        client_closes,
    )
}

fn setup_page(configured: bool, client_closes: bool) -> Written {
    if configured {
        return page(
            "Mentis is set up",
            "<main><h1>Mentis is set up</h1><p>This installation already has its owner. <a href=\"/owner/login\">Log in</a>.</p></main>",
            "",
            client_closes,
        );
    }
    let form = format!(
        "<form id=\"f\"><h1>Welcome to Mentis</h1><p>Choose an owner passphrase (at least {MIN_PASSPHRASE} characters).</p><input id=\"s\" autocomplete=\"off\" placeholder=\"Setup code\" required><input type=\"text\" autocomplete=\"username\" value=\"owner\" hidden><input id=\"p\" type=\"password\" autocomplete=\"new-password\" minlength=\"{MIN_PASSPHRASE}\" placeholder=\"New passphrase\" required><input id=\"p2\" type=\"password\" autocomplete=\"new-password\" placeholder=\"The same again\" required><button>Set passphrase and sign in</button><p id=\"said\" role=\"status\"></p></form>"
    );
    page(
        "Set up Mentis",
        &form,
        "const f=document.getElementById('f'),s=document.getElementById('said'),q=new URLSearchParams(location.search).get('code');if(q)document.getElementById('s').value=q;f.addEventListener('submit',async e=>{e.preventDefault();const a=document.getElementById('p').value,b=document.getElementById('p2').value;if(a!==b){s.textContent='The two passphrases differ.';return}const r=await fetch('/api/owner/setup',{method:'POST',credentials:'same-origin',headers:{'Content-Type':'application/json','X-Mentis-Client':'1'},body:JSON.stringify({setup_code:document.getElementById('s').value.trim(),passphrase:a})});const j=await r.json().catch(()=>({}));if(r.ok){location.replace('/');return}s.textContent=j.error||('refused: '+r.status)});",
        client_closes,
    )
}

async fn oidc_get(head: &Head, path: &str, shared: &Shared, client_closes: bool) -> Written {
    let fields = query(head);
    let (configured, trusted, install, cookie_name) = {
        let credential = shared
            .owner_auth
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        (
            credential.configured(),
            credential.trusted_local() && shared.owner.is_none(),
            credential.install_id().unwrap_or_else(|| "none".into()),
            credential.cookie_name(),
        )
    };
    if path == super::oidc::START_PATH {
        if trusted {
            return message_page(
                200,
                "No sign-in needed",
                "This installation trusts its local owner.",
                client_closes,
            );
        }
        if !configured {
            return message_page(
                409,
                "Set up first",
                "Set the owner's passphrase before configuring another sign-in.",
                client_closes,
            );
        }
        let Some(provider) = super::oidc::load(&shared.owner_providers)
            .into_iter()
            .find(|provider| Some(&provider.name) == fields.get("provider"))
        else {
            return message_page(
                404,
                "Unknown sign-in",
                "That provider is not configured here.",
                client_closes,
            );
        };
        let origin = shared.owner_public_origin.clone().unwrap_or_else(|| {
            format!(
                "{}://{}",
                if shared.owner_cookie_secure {
                    "https"
                } else {
                    "http"
                },
                head.get("Host").unwrap_or("127.0.0.1")
            )
        });
        let redirect_uri = provider
            .redirect_uri
            .clone()
            .unwrap_or_else(|| format!("{origin}{}", super::oidc::CALLBACK_PATH));
        let next = safe_next(fields.get("next"));
        let begun = tokio::task::spawn_blocking(move || {
            super::oidc::begin(&provider, &redirect_uri, &next, false, now())
        })
        .await;
        let (url, state, pending) = match begun {
            Ok(Ok(begun)) => begun,
            Ok(Err(error)) => {
                return message_page(502, "Sign-in unavailable", &error, client_closes);
            }
            Err(_) => {
                return message_page(
                    500,
                    "Sign-in unavailable",
                    "The identity-provider task did not complete.",
                    client_closes,
                );
            }
        };
        let browser = pending.browser.clone();
        let mut flights = shared
            .owner_oidc
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let at = now();
        flights.retain(|_, pending| pending.expires > at);
        while flights.len() >= super::oidc::MOST_PENDING {
            let Some(oldest) = flights
                .iter()
                .min_by_key(|(_, pending)| pending.expires)
                .map(|(state, _)| state.clone())
            else {
                break;
            };
            flights.remove(&oldest);
        }
        flights.insert(state, pending);
        let cookie = oidc_cookie(
            &format!("mentis_oidc_{install}"),
            &browser,
            shared.owner_cookie_secure,
        );
        return answers::send_with_headers(
            302,
            "application/json",
            json!({"redirect": url}).to_string().as_bytes(),
            false,
            client_closes,
            &[("Location", &url), ("Set-Cookie", &cookie)],
        );
    }

    let Some(state) = fields.get("state") else {
        return message_page(
            400,
            "Sign-in expired",
            "Start the sign-in again.",
            client_closes,
        );
    };
    let pending = shared
        .owner_oidc
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .remove(state);
    let Some(pending) = pending.filter(|pending| pending.expires > now()) else {
        return message_page(
            400,
            "Sign-in expired",
            "Start the sign-in again.",
            client_closes,
        );
    };
    if let Some(error) = fields
        .get("error_description")
        .or_else(|| fields.get("error"))
    {
        return message_page(401, "Sign-in refused", error, client_closes);
    }
    let Some(provider) = super::oidc::load(&shared.owner_providers)
        .into_iter()
        .find(|provider| provider.name == pending.provider)
    else {
        return message_page(
            401,
            "Sign-in failed",
            "That provider is no longer configured.",
            client_closes,
        );
    };
    let browser_name = format!("mentis_oidc_{install}");
    let browser = browser_cookie(head, &browser_name);
    let code = fields.get("code").cloned().unwrap_or_default();
    let finished = tokio::task::spawn_blocking({
        let pending = pending.clone();
        let provider = provider.clone();
        move || super::oidc::finish(&provider, &pending, &code, &browser)
    })
    .await;
    let subject = match finished {
        Ok(Ok(subject)) => subject,
        Ok(Err(error)) => return message_page(401, "Sign-in failed", &error, client_closes),
        Err(_) => {
            return message_page(
                500,
                "Sign-in failed",
                "The identity-provider task did not complete.",
                client_closes,
            );
        }
    };
    let credential = shared
        .owner_auth
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if pending.link
        && let Err(error) =
            credential.bind_external(&subject.provider, &subject.subject, &subject.label)
    {
        return message_page(400, "Sign-in could not be linked", &error.0, client_closes);
    }
    let token = match credential.session_for_external(
        &subject.provider,
        &subject.subject,
        &subject.amr,
        "cookie",
        &provider.label,
    ) {
        Ok(token) => token,
        Err(error) => return message_page(403, "Not linked", &error.0, client_closes),
    };
    let session = session_cookie(&cookie_name, &token, shared.owner_cookie_secure);
    let clear = clear_oidc_cookie(&browser_name, shared.owner_cookie_secure);
    let nonce = nonce();
    let target = escape(&pending.next);
    let script_target = serde_json::to_string(&pending.next)
        .unwrap_or_else(|_| "\"/\"".into())
        .replace('<', "\\u003c");
    let body = format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><title>Signed in</title></head><body><main><h1>Signed in</h1><p><a href=\"{target}\">Continue</a></p></main><script nonce=\"{nonce}\">location.replace({script_target});</script></body></html>"
    );
    let csp = format!("default-src 'none'; script-src 'nonce-{nonce}'; frame-ancestors 'none'");
    answers::send_with_headers(
        200,
        "text/html; charset=utf-8",
        body.as_bytes(),
        false,
        client_closes,
        &[
            ("Content-Security-Policy", &csp),
            ("Referrer-Policy", "no-referrer"),
            ("Set-Cookie", &session),
            ("Set-Cookie", &clear),
        ],
    )
}

#[allow(clippy::too_many_arguments)]
pub async fn answer(
    client: &mut TcpStream,
    head: &Head,
    method: &str,
    path: &str,
    buffer: &mut Vec<u8>,
    still_unread: &mut bool,
    shared: &Shared,
    client_closes: bool,
) -> Ended {
    if !checks::host_allowed(head.get("Host"), &shared.allowed_hosts) {
        return Ended::Answered(answers::refused_host(head.get("Host"), *still_unread));
    }

    if method == "GET" && matches!(path, super::oidc::START_PATH | super::oidc::CALLBACK_PATH) {
        return Ended::Answered(oidc_get(head, path, shared, client_closes).await);
    }

    if method == "GET" {
        let credential = shared
            .owner_auth
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        return Ended::Answered(match path {
            LOGIN_PAGE => login_page(
                credential.configured(),
                credential.mfa_state()["enabled"].as_bool().unwrap_or(false),
                &super::oidc::load(&shared.owner_providers),
                client_closes,
            ),
            SETUP_PAGE => setup_page(credential.configured(), client_closes),
            SESSION => {
                let (presented, how) = presented(head, &credential);
                let rows = credential.sessions(presented).unwrap_or_default();
                let session = rows.iter().find(|row| row["current"] == true);
                let trusted = credential.trusted_local() && shared.owner.is_none();
                json_answer(
                    200,
                    json!({
                        "configured": credential.configured(),
                        "authenticated": trusted || session.is_some(),
                        "session": session.and_then(|row| row["id"].as_str()),
                        "exposed": shared.owner.is_some(),
                        "mode": if trusted { Some("trusted-local") } else if credential.configured() { Some("authenticated") } else { None },
                        "via": if trusted { Some("trusted-local") } else if session.is_some() { how } else { None },
                        "expires": session.and_then(|row| row.get("expires")).cloned(),
                        "login": LOGIN_PAGE,
                    }),
                    client_closes,
                )
            }
            SECURITY | SESSIONS => {
                let (presented, _) = presented(head, &credential);
                let trusted = credential.trusted_local() && shared.owner.is_none();
                let admitted = presented
                    .and_then(|value| credential.session(value).ok().flatten())
                    .is_some();
                if !trusted && !admitted {
                    answers::owner_required(false)
                } else {
                    let rows = credential.sessions(presented).unwrap_or_default();
                    if path == SESSIONS {
                        json_answer(200, json!({"sessions": rows}), client_closes)
                    } else {
                        let current = rows
                            .iter()
                            .find(|row| row["current"] == true)
                            .and_then(|row| row["id"].as_str())
                            .map(str::to_owned);
                        let mut nodes: Vec<Value> = rows
                            .iter()
                            .filter(|row| row["principal"] == "node")
                            .cloned()
                            .collect();
                        let known = shared.mars.known();
                        for row in &mut nodes {
                            let node = row["node"].as_str().unwrap_or("");
                            let status = known.iter().find(|(id, _)| id == node).map_or(
                                "unknown",
                                |(_, fact)| {
                                    if fact.linked { "linked" } else { "not linked" }
                                },
                            );
                            // A node on another release is offered no work: say so beside it.
                            let facts = shared.mars.remote(node).and_then(|link| link.facts());
                            let build_differs = crate::mars::build_differs(node, facts.as_ref());
                            row["status"] = status.into();
                            row["build_differs"] = build_differs.into();
                        }
                        let bindings = credential.bindings().unwrap_or_default();
                        let mut providers = super::oidc::settings(&shared.owner_providers);
                        for provider in &mut providers {
                            let id = provider["id"].as_str().unwrap_or("");
                            provider["bound"] = bindings
                                .iter()
                                .filter(|row| {
                                    row.get("implicit").and_then(Value::as_bool) != Some(true)
                                        && row["provider"].as_str() == Some(id)
                                })
                                .cloned()
                                .collect::<Vec<_>>()
                                .into();
                        }
                        json_answer(
                            200,
                            json!({
                                "mode": if trusted { "trusted-local" } else { "authenticated" },
                                "exposed": shared.owner.is_some(),
                                "current": current,
                                "devices": rows.into_iter().filter(|row| row["principal"] == "device").collect::<Vec<_>>(),
                                "fleet": owner_fleet(shared, &nodes),
                                "nodes": nodes,
                                "node_links": shared.mars.node_links().is_some(),
                                "passphrase": {"set": !trusted && credential.configured(), "set_at": credential.set_at()},
                                "mfa": credential.mfa_state(),
                                "providers": providers,
                            }),
                            client_closes,
                        )
                    }
                }
            }
            _ => unreachable!(),
        });
    }

    if head.get(checks::CLIENT_HEADER) != Some("1") {
        return Ended::Answered(answers::missing_client(*still_unread));
    }
    let content_type = head.get("Content-Type").unwrap_or("");
    if !content_type
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .eq_ignore_ascii_case("application/json")
    {
        return Ended::Answered(refused(
            "a JSON route takes Content-Type: application/json",
            "ValueError",
            415,
            client_closes,
        ));
    }
    let length = head.content_length();
    if length == 0 || length > BODY_MOST || !head.has_value("Content-Length") {
        return Ended::Answered(refused(
            "the JSON request body is missing or too large",
            "ValueError",
            400,
            client_closes,
        ));
    }
    if !read_body(client, buffer, length as usize).await {
        return Ended::ClientGone;
    }
    let body = serde_json::from_slice::<Value>(&buffer[..length as usize]);
    buffer.drain(..length as usize);
    *still_unread = false;
    let Ok(Value::Object(body)) = body else {
        return Ended::Answered(refused(
            "the request body is not a JSON object",
            "ValueError",
            400,
            client_closes,
        ));
    };
    let presented = {
        let credential = shared
            .owner_auth
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        presented(head, &credential).0.map(str::to_owned)
    };
    let owner_origin = shared.owner_public_origin.clone().unwrap_or_else(|| {
        format!(
            "{}://{}",
            if shared.owner_cookie_secure {
                "https"
            } else {
                "http"
            },
            head.get("Host").unwrap_or("127.0.0.1")
        )
    });
    if path == OIDC_LINK {
        let provider_name = body
            .get("provider")
            .and_then(Value::as_str)
            .unwrap_or("")
            .strip_prefix("oidc:")
            .unwrap_or_else(|| body.get("provider").and_then(Value::as_str).unwrap_or(""));
        let Some(provider) = super::oidc::load(&shared.owner_providers)
            .into_iter()
            .find(|provider| provider.name == provider_name)
        else {
            return Ended::Answered(refused(
                "no such sign-in provider is configured",
                "NotFound",
                404,
                client_closes,
            ));
        };
        let (install, admitted) = {
            let credential = shared
                .owner_auth
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let admitted = presented
                .as_deref()
                .and_then(|token| credential.session(token).ok().flatten())
                .is_some();
            if !admitted {
                return Ended::Answered(answers::owner_required(false));
            }
            if credential.trusted_local() && shared.owner.is_none() {
                return Ended::Answered(refused(
                    "this installation trusts its local owner: there is no sign-in to change here",
                    "OwnerAuthTrustedLocal",
                    409,
                    client_closes,
                ));
            }
            if let Err(error) = credential.prove(
                body.get("passphrase").and_then(Value::as_str).unwrap_or(""),
                body.get("code").and_then(Value::as_str),
            ) {
                return Ended::Answered(refused(error.0, "OwnerAuthFailed", 401, client_closes));
            }
            (
                credential.install_id().unwrap_or_else(|| "none".into()),
                admitted,
            )
        };
        debug_assert!(admitted);
        let redirect_uri = provider
            .redirect_uri
            .clone()
            .unwrap_or_else(|| format!("{owner_origin}{}", super::oidc::CALLBACK_PATH));
        let begun = tokio::task::spawn_blocking(move || {
            super::oidc::begin(&provider, &redirect_uri, "/", true, now())
        })
        .await;
        let (url, state, pending) = match begun {
            Ok(Ok(begun)) => begun,
            Ok(Err(error)) => {
                return Ended::Answered(refused(error, "OwnerAuthFailed", 502, client_closes));
            }
            Err(_) => {
                return Ended::Answered(refused(
                    "the identity-provider task did not complete",
                    "OwnerAuthFailed",
                    500,
                    client_closes,
                ));
            }
        };
        let browser = pending.browser.clone();
        let mut flights = shared
            .owner_oidc
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let at = now();
        flights.retain(|_, pending| pending.expires > at);
        while flights.len() >= super::oidc::MOST_PENDING {
            let Some(oldest) = flights
                .iter()
                .min_by_key(|(_, pending)| pending.expires)
                .map(|(state, _)| state.clone())
            else {
                break;
            };
            flights.remove(&oldest);
        }
        flights.insert(state, pending);
        let cookie = oidc_cookie(
            &format!("mentis_oidc_{install}"),
            &browser,
            shared.owner_cookie_secure,
        );
        return Ended::Answered(json_with_cookie(
            200,
            json!({"ok": true, "redirect": url}),
            &cookie,
            client_closes,
        ));
    }
    let credential = shared.owner_auth.clone();
    let path = path.to_owned();
    let exposed = shared.owner.is_some();
    let secure = shared.owner_cookie_secure;
    let mars = shared.mars.clone();
    let enrollments = shared.owner_mfa.clone();
    let providers = shared.owner_providers.clone();
    let answer = tokio::task::spawn_blocking(move || {
        let field = |name: &str| body.get(name).and_then(Value::as_str).unwrap_or("");
        let credential = credential
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let trusted = credential.trusted_local() && !exposed;
        let admitted = presented
            .as_deref()
            .and_then(|value| credential.session(value).ok().flatten());
        if !matches!(path.as_str(), LOGIN | LOGOUT | SETUP) && !trusted && admitted.is_none() {
            return answers::owner_required(false);
        }
        match path.as_str() {
        LOGIN => {
            if credential.trusted_local() && !exposed {
                json_answer(
                    200,
                    json!({"ok": true, "mode": "trusted-local", "note": "this installation trusts its local owner: no login is needed"}),
                    client_closes,
                )
            } else if !credential.configured() {
                refused(
                    "no owner passphrase is set for this installation: use its one-time setup link",
                    "OwnerAuthNotConfigured",
                    409,
                    client_closes,
                )
            } else {
                let kind = if body.get("token").and_then(Value::as_bool) == Some(true) {
                    "bearer"
                } else {
                    "cookie"
                };
                match credential.login_with_code(
                    field("passphrase"),
                    body.get("code").and_then(Value::as_str),
                    kind,
                    field("label"),
                ) {
                    Ok(new) if kind == "bearer" => {
                        json_answer(200, json!({"ok": true, "token": new}), client_closes)
                    }
                    Ok(new) => json_with_cookie(
                        200,
                        json!({"ok": true}),
                        &session_cookie(
                            &credential.cookie_name(),
                            &new,
                            secure,
                        ),
                        client_closes,
                    ),
                    Err(error) => {
                        let second = error.0.contains("authenticator app");
                        refused(
                            error.0,
                            if second {
                                "OwnerSecondFactorRequired"
                            } else {
                                "OwnerAuthFailed"
                            },
                            401,
                            client_closes,
                        )
                    }
                }
            }
        }
        LOGOUT => {
            let ended = presented
                .as_deref()
                .is_some_and(|value| credential.revoke(value).unwrap_or(false));
            json_with_cookie(
                200,
                json!({"ok": true, "ended": ended}),
                &clear_cookie(&credential.cookie_name(), secure),
                client_closes,
            )
        }
        SETUP => match credential.setup(field("setup_code"), field("passphrase")) {
            Ok(()) => match credential.issue("cookie", "first run") {
                Ok(new) => json_with_cookie(
                    200,
                    json!({"ok": true}),
                    &session_cookie(&credential.cookie_name(), &new, secure),
                    client_closes,
                ),
                Err(error) => refused(error.0, "OwnerAuthFailed", 500, client_closes),
            },
            Err(error) => {
                let configured = credential.configured();
                let value = error.0.starts_with("a passphrase is at least");
                refused(
                    error.0,
                    if configured {
                        "OwnerAuthConfigured"
                    } else if value {
                        "ValueError"
                    } else {
                        "OwnerAuthFailed"
                    },
                    if configured { 409 } else if value { 400 } else { 401 },
                    client_closes,
                )
            }
        },
        SESSIONS_REVOKE => {
            let id = field("id");
            let rows = credential.sessions(presented.as_deref()).unwrap_or_default();
            let node = rows
                .iter()
                .find(|row| row["id"].as_str() == Some(id) && row["principal"] == "node")
                .and_then(|row| row["node"].as_str())
                .map(str::to_owned);
            match credential.revoke_id(id) {
                Ok(true) => {
                    if let Some(node) = node {
                        let _ = mars.revoke(&node);
                    }
                    let current = admitted
                        .as_ref()
                        .and_then(|_| rows.iter().find(|row| row["current"] == true))
                        .and_then(|row| row["id"].as_str())
                        == Some(id);
                    if current
                        && admitted.as_ref().and_then(|row| row["kind"].as_str()) == Some("cookie")
                    {
                        json_with_cookie(
                            200,
                            json!({"ok": true, "ended": id, "was_current": true}),
                            &clear_cookie(&credential.cookie_name(), secure),
                            client_closes,
                        )
                    } else {
                        json_answer(
                            200,
                            json!({"ok": true, "ended": id, "was_current": current}),
                            client_closes,
                        )
                    }
                }
                Ok(false) => refused(
                    "no live session has that id",
                    "NotFound",
                    404,
                    client_closes,
                ),
                Err(error) => refused(error.0, "OwnerAuthFailed", 500, client_closes),
            }
        }
        SESSIONS_OTHERS => {
            if trusted || presented.is_none() {
                refused(
                    "this installation trusts its local owner: there is no sign-in to change here",
                    "OwnerAuthTrustedLocal",
                    409,
                    client_closes,
                )
            } else {
                match credential.revoke_all(presented.as_deref()) {
                    Ok(ended) => json_answer(
                        200,
                        json!({"ok": true, "ended": ended}),
                        client_closes,
                    ),
                    Err(error) => refused(error.0, "OwnerAuthFailed", 500, client_closes),
                }
            }
        }
        PASSPHRASE => {
            if trusted {
                refused(
                    "this installation trusts its local owner: there is no sign-in to change here",
                    "OwnerAuthTrustedLocal",
                    409,
                    client_closes,
                )
            } else {
                let kind = admitted
                    .as_ref()
                    .and_then(|row| row["kind"].as_str())
                    .unwrap_or("cookie");
                let label = admitted
                    .as_ref()
                    .and_then(|row| row["label"].as_str())
                    .unwrap_or("")
                    .to_owned();
                let changed = credential
                    .prove(field("current"), body.get("code").and_then(Value::as_str))
                    .and_then(|_| credential.set_passphrase(field("new")))
                    .and_then(|_| credential.issue(kind, &label));
                match changed {
                    Ok(new) if kind == "bearer" => json_answer(
                        200,
                        json!({"ok": true, "token": new}),
                        client_closes,
                    ),
                    Ok(new) => json_with_cookie(
                        200,
                        json!({"ok": true}),
                        &session_cookie(&credential.cookie_name(), &new, secure),
                        client_closes,
                    ),
                    Err(error) => {
                        let second = error.0.contains("authenticator app");
                        let value = error.0.starts_with("a passphrase is at least");
                        refused(
                            error.0,
                            if second {
                                "OwnerSecondFactorRequired"
                            } else if value {
                                "ValueError"
                            } else {
                                "OwnerAuthFailed"
                            },
                            if value { 400 } else { 401 },
                            client_closes,
                        )
                    }
                }
            }
        }
        MFA_BEGIN => {
            if trusted {
                refused(
                    "this installation trusts its local owner: there is no sign-in to change here",
                    "OwnerAuthTrustedLocal",
                    409,
                    client_closes,
                )
            } else {
                let holder = credential
                    .sessions(presented.as_deref())
                    .unwrap_or_default()
                    .into_iter()
                    .find(|row| row["current"] == true)
                    .and_then(|row| row["id"].as_str().map(str::to_owned))
                    .unwrap_or_else(|| "unknown".into());
                match credential.mfa_begin(
                    field("passphrase"),
                    body.get("code").and_then(Value::as_str),
                ) {
                    Ok((secret, uri)) => {
                        let mut pending = enrollments
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        let at = now();
                        pending.retain(|_, (_, expires)| *expires > at);
                        pending.insert(
                            holder,
                            (secret.clone(), at + mentis_install::owner_auth::MFA_ENROLL_TTL_S),
                        );
                        json_answer(
                            200,
                            json!({"ok": true, "secret": secret, "uri": uri}),
                            client_closes,
                        )
                    }
                    Err(error) => {
                        let second = error.0.contains("authenticator app");
                        refused(
                            error.0,
                            if second {
                                "OwnerSecondFactorRequired"
                            } else {
                                "OwnerAuthFailed"
                            },
                            401,
                            client_closes,
                        )
                    }
                }
            }
        }
        MFA_CONFIRM => {
            let holder = credential
                .sessions(presented.as_deref())
                .unwrap_or_default()
                .into_iter()
                .find(|row| row["current"] == true)
                .and_then(|row| row["id"].as_str().map(str::to_owned))
                .unwrap_or_else(|| "unknown".into());
            let secret = {
                let mut pending = enrollments
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let at = now();
                pending.retain(|_, (_, expires)| *expires > at);
                pending.get(&holder).map(|(secret, _)| secret.clone())
            };
            let Some(secret) = secret else {
                return refused(
                    "no enrolment is in progress here: begin again",
                    "OwnerAuthFailed",
                    401,
                    client_closes,
                );
            };
            match credential.mfa_confirm(&secret, field("code")) {
                Ok(codes) => {
                    enrollments
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .remove(&holder);
                    json_answer(
                        200,
                        json!({"ok": true, "recovery_codes": codes}),
                        client_closes,
                    )
                }
                Err(error) => refused(error.0, "OwnerAuthFailed", 401, client_closes),
            }
        }
        MFA_DISABLE => match credential.mfa_disable(field("passphrase"), field("code")) {
            Ok(()) => json_answer(200, json!({"ok": true}), client_closes),
            Err(error) => refused(error.0, "OwnerAuthFailed", 401, client_closes),
        },
        MFA_RECOVERY => match credential.mfa_recovery(field("passphrase"), field("code")) {
            Ok(codes) => json_answer(
                200,
                json!({"ok": true, "recovery_codes": codes}),
                client_closes,
            ),
            Err(error) => refused(error.0, "OwnerAuthFailed", 401, client_closes),
        },
        NODE_PAIR => {
            let Some(links) = mars.node_links() else {
                return refused(
                    "node links are off on this server (start it with MENTIS_NODE_LINKS=1)",
                    "NodeLinksOff",
                    409,
                    client_closes,
                );
            };
            match links.pair(field("label")) {
                Ok((node, secret)) => {
                    let code = crate::mars::links::join_code(&owner_origin, &secret);
                    let commands = [
                        format!(
                            "mentis-server node join {code} --token-file ~/.mentis/node.token"
                        ),
                        format!(
                            "mentis-server node --server {owner_origin} --token-file ~/.mentis/node.token"
                        ),
                    ];
                    json_answer(
                        200,
                        json!({"ok": true, "node": node, "code": code, "commands": commands,
                               "expires": iso(now() + crate::mars::links::PAIRING_TTL_S as u64)}),
                        client_closes,
                    )
                }
                Err(error) => refused(error, "NodePairingFailed", 500, client_closes),
            }
        }
        PROVIDERS_SAVE => {
            if trusted {
                return refused(
                    "this installation trusts its local owner: there is no sign-in to change here",
                    "OwnerAuthTrustedLocal",
                    409,
                    client_closes,
                );
            }
            if let Err(error) = credential.prove(
                field("passphrase"),
                body.get("code").and_then(Value::as_str),
            ) {
                return refused(error.0, "OwnerAuthFailed", 401, client_closes);
            }
            match super::oidc::save(
                &providers,
                super::oidc::Save {
                    name: field("name"),
                    label: field("label"),
                    issuer: field("issuer"),
                    client_id: field("client_id"),
                    client_secret: body.get("client_secret").and_then(Value::as_str),
                    redirect_uri: body.get("redirect_uri").and_then(Value::as_str),
                },
            ) {
                Ok(provider) => json_answer(
                    200,
                    json!({"ok": true, "provider": provider}),
                    client_closes,
                ),
                Err(error) => refused(error, "ValueError", 400, client_closes),
            }
        }
        PROVIDERS_REMOVE => match super::oidc::remove(&providers, field("name")) {
            Ok(gone) => json_answer(200, json!({"ok": gone}), client_closes),
            Err(error) => refused(error, "OwnerAuthFailed", 500, client_closes),
        },
        BINDINGS_REMOVE => match credential.unbind_external(field("provider"), field("subject")) {
            Ok(gone) => json_answer(
                if gone { 200 } else { 404 },
                json!({"ok": gone}),
                client_closes,
            ),
            Err(error) => refused(error.0, "OwnerAuthFailed", 500, client_closes),
        },
        _ => unreachable!(),
    }
    })
    .await;
    Ended::Answered(answer.unwrap_or_else(|_| {
        refused(
            "the owner-authentication task did not complete",
            "OwnerAuthFailed",
            500,
            client_closes,
        )
    }))
}
