"""OPENID CONNECT: the authorization code flow with PKCE (RFC 7636, S256), as a provider.

OFF UNLESS CONFIGURED. Providers are named in a user-only JSON file beside the Brain, never in it:

    MENTIS_AUTH_PROVIDERS_FILE, if set, else <brain>.auth-providers.json

    {"format": 1, "oidc": [{"name": "corp", "label": "Corp sign-in",
                            "issuer": "https://login.example.com/tenant/v2.0",
                            "client_id": "...", "client_secret": "..." | "client_secret_env": "NAME",
                            "scopes": ["openid", "email", "profile"],
                            "redirect_uri": "https://mentis.example.ts.net/owner/oidc/callback"}]}

An enterprise directory (Active Directory, LDAP) is reached through its identity provider's OIDC
(Entra ID, AD FS, Keycloak, Authentik...), never by a protocol of its own here.

HOW THE ID TOKEN IS TRUSTED. The code is exchanged by this server directly with the issuer's token
endpoint, over TLS with the server certificate verified and the client authenticated. OpenID
Connect Core 1.0 §3.1.3.7 (6) allows exactly this in place of checking the token's signature, so
no JOSE or crypto library is needed. Everything else in §3.1.3.7 is checked: `iss` is the configured
issuer (and discovery's), `aud` holds our client id (`azp` too when there are several), `exp` and
`iat` are sane, and `nonce` is the one this login sent. `state` (single use, 10 minutes) and a
browser-binding cookie stop a login being completed in another browser, and PKCE stops a stolen
code being redeemed. Plain `http` is accepted only for an issuer on loopback (a test stub).

Verifying signatures against the issuer's JWKS arrives with the Rust port (M7: the maintained
`openidconnect` crate), where the dependency is already the right one.
"""
from __future__ import annotations

import base64
import dataclasses
import hashlib
import hmac
import json
import os
import pathlib
import secrets
import threading
import time
import urllib.error
import urllib.parse
import urllib.request

from mentis.auth.providers import AuthenticationFailed, ExternalSubject

PROVIDERS_ENV = "MENTIS_AUTH_PROVIDERS_FILE"
SUFFIX = ".auth-providers.json"
CALLBACK_PATH = "/owner/oidc/callback"
START_PATH = "/owner/oidc/start"
PENDING_TTL_S = 600.0
MOST_PENDING = 32
CLOCK_SKEW_S = 120.0
DISCOVERY_TTL_S = 3600.0
TIMEOUT_S = 10.0


class NotAvailable(RuntimeError):
    """No such provider is configured (or the configuration cannot be used)."""


def providers_path(brain) -> pathlib.Path:
    named = os.environ.get(PROVIDERS_ENV)
    if named:
        return pathlib.Path(named).resolve()
    b = pathlib.Path(brain).resolve()
    return b.parent / (b.name + SUFFIX)


def _b64url(raw: bytes) -> str:
    return base64.urlsafe_b64encode(raw).decode("ascii").rstrip("=")


def pkce_pair() -> tuple[str, str]:
    """(code_verifier, S256 code_challenge) per RFC 7636 §4.1-4.2."""
    verifier = _b64url(secrets.token_bytes(32))          # 43 characters
    return verifier, _b64url(hashlib.sha256(verifier.encode("ascii")).digest())


def _host_is_loopback(url: str) -> bool:
    from mentis.owner_auth import is_loopback
    return is_loopback(urllib.parse.urlsplit(url).hostname)


def _usable_url(url, what: str) -> str:
    if not isinstance(url, str) or not url:
        raise NotAvailable(f"{what} is missing")
    u = urllib.parse.urlsplit(url)
    if u.scheme == "https" or (u.scheme == "http" and _host_is_loopback(url)):
        return url
    raise NotAvailable(f"{what} must be https (plain http only on loopback): {url!r}")


@dataclasses.dataclass
class Provider:
    name: str
    issuer: str
    client_id: str
    client_secret: str
    label: str = ""
    scopes: tuple[str, ...] = ("openid", "email", "profile")
    redirect_uri: str | None = None

    @property
    def id(self) -> str:
        return f"oidc:{self.name}"

    def public(self) -> dict:
        return {"id": self.id, "name": self.name, "label": self.label or self.name,
                "start": f"{START_PATH}?provider={urllib.parse.quote(self.name)}"}


def load(brain) -> dict[str, Provider]:
    """Every configured, usable OIDC provider by name. No file: none (the default)."""
    path = providers_path(brain)
    try:
        raw = json.loads(path.read_text(encoding="utf-8"))
    except FileNotFoundError:
        return {}
    except (OSError, ValueError):
        return {}
    if not isinstance(raw, dict) or raw.get("format") != 1:
        return {}
    out = {}
    for row in raw.get("oidc") or []:
        if not isinstance(row, dict):
            continue
        name = str(row.get("name") or "")
        if not name or not all(c.isalnum() or c in "-_" for c in name) or len(name) > 40:
            continue
        secret = row.get("client_secret")
        if not secret and row.get("client_secret_env"):
            secret = os.environ.get(str(row["client_secret_env"]))
        try:
            issuer = _usable_url(row.get("issuer"), "issuer")
            redirect = (_usable_url(row["redirect_uri"], "redirect_uri")
                        if row.get("redirect_uri") else None)
        except NotAvailable:
            continue
        if not row.get("client_id") or not secret:
            continue
        scopes = tuple(str(s) for s in row.get("scopes") or ("openid", "email", "profile"))
        if "openid" not in scopes:
            scopes = ("openid", *scopes)
        out[name] = Provider(name=name, issuer=issuer.rstrip("/"), client_id=str(row["client_id"]),
                             client_secret=str(secret), label=str(row.get("label") or "")[:60],
                             scopes=scopes, redirect_uri=redirect)
    return out


def _get_json(url: str, *, data: bytes | None = None, headers: dict | None = None) -> dict:
    req = urllib.request.Request(url, data=data, headers={"Accept": "application/json",
                                                          **(headers or {})})
    try:
        with urllib.request.urlopen(req, timeout=TIMEOUT_S) as r:   # verifies TLS by default
            body = r.read(1 << 20)
    except urllib.error.HTTPError as e:
        raise AuthenticationFailed(f"the identity provider answered {e.code}") from None
    except (urllib.error.URLError, OSError) as e:
        raise AuthenticationFailed(f"the identity provider could not be reached: {e}") from None
    try:
        out = json.loads(body)
    except ValueError:
        raise AuthenticationFailed("the identity provider's answer is not JSON") from None
    if not isinstance(out, dict):
        raise AuthenticationFailed("the identity provider's answer is not an object")
    return out


_DISCOVERED: dict[str, tuple[float, dict]] = {}
_DISCOVERED_LOCK = threading.Lock()


def discover(p: Provider) -> dict:
    """The issuer's metadata (OpenID Connect Discovery 1.0), whose `issuer` must be ours exactly."""
    with _DISCOVERED_LOCK:
        held = _DISCOVERED.get(p.issuer)
        if held and time.time() - held[0] < DISCOVERY_TTL_S:
            return held[1]
    meta = _get_json(p.issuer + "/.well-known/openid-configuration")
    if str(meta.get("issuer") or "").rstrip("/") != p.issuer:
        raise AuthenticationFailed("the identity provider names another issuer than configured")
    for key in ("authorization_endpoint", "token_endpoint"):
        try:
            _usable_url(meta.get(key), key)
        except NotAvailable as e:
            raise AuthenticationFailed(str(e)) from None
    if "S256" not in (meta.get("code_challenge_methods_supported") or ["S256"]):
        raise AuthenticationFailed("the identity provider does not offer PKCE S256")
    with _DISCOVERED_LOCK:
        _DISCOVERED[p.issuer] = (time.time(), meta)
    return meta


def forget_discovery() -> None:
    with _DISCOVERED_LOCK:
        _DISCOVERED.clear()


@dataclasses.dataclass
class Pending:
    provider: str
    verifier: str
    nonce: str
    redirect_uri: str
    browser: str          # the value of the browser-binding cookie set at the start
    next: str
    expires: float
    #: Begun by the owner, after the passphrase afresh, to bind this sign-in (not to log in).
    link: bool = False


class Flights:
    """Logins in flight, in memory, by `state`: single use, PENDING_TTL_S, at most MOST_PENDING.
    A restart forgets them; the person starts the sign-in again."""

    def __init__(self):
        self._lock = threading.Lock()
        self._held: dict[str, Pending] = {}

    def add(self, state: str, pending: Pending) -> None:
        now = time.time()
        with self._lock:
            self._held = {k: v for k, v in self._held.items() if v.expires > now}
            while len(self._held) >= MOST_PENDING:
                self._held.pop(next(iter(self._held)))
            self._held[state] = pending

    def take(self, state) -> Pending | None:
        if not isinstance(state, str) or not state or len(state) > 128:
            return None
        with self._lock:
            found = self._held.pop(state, None)
        if found is None or found.expires <= time.time():
            return None
        return found


def start(p: Provider, flights: Flights, *, redirect_uri: str, next_path: str = "/",
          link: bool = False) -> tuple[str, str]:
    """(the authorization URL to send the browser to, the browser-binding cookie value)."""
    meta = discover(p)
    verifier, challenge = pkce_pair()
    state, nonce, browser = (secrets.token_urlsafe(24), secrets.token_urlsafe(24),
                             secrets.token_urlsafe(24))
    flights.add(state, Pending(provider=p.name, verifier=verifier, nonce=nonce,
                               redirect_uri=redirect_uri, browser=browser, next=next_path,
                               expires=time.time() + PENDING_TTL_S, link=link))
    query = urllib.parse.urlencode({
        "response_type": "code", "client_id": p.client_id, "redirect_uri": redirect_uri,
        "scope": " ".join(p.scopes), "state": state, "nonce": nonce,
        "code_challenge": challenge, "code_challenge_method": "S256"})
    sep = "&" if "?" in meta["authorization_endpoint"] else "?"
    return meta["authorization_endpoint"] + sep + query, browser


def _claims(id_token) -> dict:
    if not isinstance(id_token, str) or id_token.count(".") != 2:
        raise AuthenticationFailed("the identity provider gave no ID token")
    payload = id_token.split(".")[1]
    try:
        out = json.loads(base64.urlsafe_b64decode(payload + "=" * (-len(payload) % 4)))
    except ValueError:
        raise AuthenticationFailed("the ID token cannot be read") from None
    if not isinstance(out, dict):
        raise AuthenticationFailed("the ID token cannot be read")
    return out


def validate(p: Provider, claims: dict, nonce: str, now: float | None = None) -> ExternalSubject:
    """OpenID Connect Core §3.1.3.7, the checks other than the signature (see the docstring)."""
    now = time.time() if now is None else now
    if str(claims.get("iss") or "").rstrip("/") != p.issuer:
        raise AuthenticationFailed("the ID token is from another issuer")
    aud = claims.get("aud")
    auds = [aud] if isinstance(aud, str) else aud if isinstance(aud, list) else []
    if p.client_id not in auds:
        raise AuthenticationFailed("the ID token is not for this client")
    if len(auds) > 1 and claims.get("azp") != p.client_id:
        raise AuthenticationFailed("the ID token's authorized party is not this client")
    try:
        exp, iat = float(claims["exp"]), float(claims.get("iat", now))
    except (KeyError, TypeError, ValueError):
        raise AuthenticationFailed("the ID token has no usable expiry") from None
    if exp <= now - CLOCK_SKEW_S or iat > now + CLOCK_SKEW_S:
        raise AuthenticationFailed("the ID token has expired or is not yet valid")
    got = claims.get("nonce")
    if not (isinstance(got, str) and hmac.compare_digest(got.encode(), nonce.encode())):
        raise AuthenticationFailed("the ID token was not made for this sign-in")
    sub = claims.get("sub")
    if not isinstance(sub, str) or not sub or len(sub) > 255:
        raise AuthenticationFailed("the ID token names no subject")
    amr = claims.get("amr")
    amr = tuple(str(a) for a in amr) if isinstance(amr, list) else ()
    kept = {k: claims[k] for k in ("email", "name", "preferred_username")
            if isinstance(claims.get(k), str)}
    return ExternalSubject(p.id, sub, ("oidc", *amr), kept)


def finish(p: Provider, pending: Pending, *, code, browser) -> ExternalSubject:
    """Exchange the code (with the PKCE verifier) and validate the ID token it brings."""
    if not (isinstance(browser, str) and hmac.compare_digest(browser.encode(),
                                                             pending.browser.encode())):
        raise AuthenticationFailed("this sign-in was started in another browser")
    if not isinstance(code, str) or not code or len(code) > 2048:
        raise AuthenticationFailed("the identity provider gave no code")
    meta = discover(p)
    form = urllib.parse.urlencode({"grant_type": "authorization_code", "code": code,
                                   "redirect_uri": pending.redirect_uri,
                                   "code_verifier": pending.verifier}).encode()
    basic = base64.b64encode(
        f"{urllib.parse.quote(p.client_id, safe='')}:"
        f"{urllib.parse.quote(p.client_secret, safe='')}".encode()).decode()
    answer = _get_json(meta["token_endpoint"], data=form, headers={
        "Content-Type": "application/x-www-form-urlencoded", "Authorization": f"Basic {basic}"})
    return validate(p, _claims(answer.get("id_token")), pending.nonce)


# -- the owner's settings form (owner-only; the secret is never read back) --------------------------

def _raw(brain) -> dict:
    try:
        raw = json.loads(providers_path(brain).read_text(encoding="utf-8"))
    except (OSError, ValueError):
        raw = None
    return raw if isinstance(raw, dict) and raw.get("format") == 1 else {"format": 1, "oidc": []}


def _write_raw(brain, raw: dict) -> None:
    path = providers_path(brain)
    path.parent.mkdir(parents=True, exist_ok=True)
    tmp = path.with_name(path.name + f".{os.getpid()}.tmp")
    fd = os.open(tmp, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
    with os.fdopen(fd, "w", encoding="utf-8") as out:
        out.write(json.dumps(raw, indent=1))
    if os.name != "nt":
        os.chmod(tmp, 0o600)
    os.replace(tmp, path)
    forget_discovery()


def save(brain, *, name: str, issuer: str, client_id: str, client_secret: str | None = None,
         label: str = "", redirect_uri: str | None = None) -> dict:
    """Add or change one provider. An empty secret keeps the one already saved."""
    name = (name or "").strip()
    if not name or len(name) > 40 or not all(c.isalnum() or c in "-_" for c in name):
        raise ValueError("a provider's name is 1 to 40 letters, digits, - or _")
    try:
        issuer = _usable_url((issuer or "").strip(), "the issuer").rstrip("/")
        if redirect_uri:
            _usable_url(redirect_uri.strip(), "the redirect address")
    except NotAvailable as e:
        raise ValueError(str(e)) from None
    if not (client_id or "").strip():
        raise ValueError("a client id is required")
    raw = _raw(brain)
    rows = [r for r in raw.get("oidc") or [] if isinstance(r, dict)]
    old = next((r for r in rows if r.get("name") == name), {})
    secret = client_secret or old.get("client_secret")
    if not secret and not old.get("client_secret_env"):
        raise ValueError("a client secret is required")
    row = {**old, "name": name, "label": (label or "").strip()[:60], "issuer": issuer,
           "client_id": client_id.strip()}
    if client_secret:
        row["client_secret"] = client_secret
        row.pop("client_secret_env", None)
    if redirect_uri:
        row["redirect_uri"] = redirect_uri.strip()
    raw["oidc"] = [r for r in rows if r.get("name") != name] + [row]
    _write_raw(brain, raw)
    return {k: row.get(k) for k in ("name", "label", "issuer", "client_id", "redirect_uri")}


def remove(brain, name: str) -> bool:
    raw = _raw(brain)
    rows = [r for r in raw.get("oidc") or [] if isinstance(r, dict)]
    kept = [r for r in rows if r.get("name") != name]
    if len(kept) == len(rows):
        return False
    raw["oidc"] = kept
    _write_raw(brain, raw)
    return True


def settings(brain) -> list[dict]:
    """Every configured provider as the settings form shows it: never the secret."""
    usable = load(brain)
    out = []
    for r in _raw(brain).get("oidc") or []:
        if isinstance(r, dict) and r.get("name"):
            out.append({"name": r.get("name"), "id": f"oidc:{r.get('name')}",
                        "label": r.get("label") or r.get("name"), "issuer": r.get("issuer"),
                        "client_id": r.get("client_id"), "redirect_uri": r.get("redirect_uri"),
                        "has_secret": bool(r.get("client_secret") or r.get("client_secret_env")),
                        "usable": r.get("name") in usable})
    return out
