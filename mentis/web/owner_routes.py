"""THE OWNER'S SECURITY SETTINGS over HTTP (auth providers; `mentis.auth`, `mentis.owner_auth`).

Everything Quiet Chat's "Security" settings need, and the browser-only first run and OIDC sign-in:

    GET  /api/owner/security          the whole picture: mode, this device, other devices, execution
                                      nodes, sign-in methods (passphrase, MFA, OIDC), bindings
    POST /api/owner/sessions/others   sign out every other device
    POST /api/owner/passphrase        {current, code?, new}: change it (this device stays signed in)
    POST /api/owner/mfa/begin         {passphrase, code?} -> {secret, uri}
    POST /api/owner/mfa/confirm       {code} -> {recovery_codes}
    POST /api/owner/mfa/disable       {passphrase, code}
    POST /api/owner/mfa/recovery      {passphrase, code} -> {recovery_codes}
    POST /api/owner/nodes/pair        {label} -> {node, code, commands, expires}
    POST /api/owner/providers/save    {name, label, issuer, client_id, client_secret?, redirect_uri?,
                                       passphrase, code?}
    POST /api/owner/providers/remove  {name}
    POST /api/owner/oidc/link         {provider, passphrase, code?} -> {redirect}
    POST /api/owner/bindings/remove   {provider, subject}
    GET  /owner/setup, POST /api/owner/setup {setup_code, passphrase}: the first passphrase
    GET  /owner/oidc/start?provider=&next=, GET /owner/oidc/callback: OIDC sign-in

Every POST but setup passes the owner gate first (`_owner_refused`), like every owner write. What
changes how the owner signs in (passphrase, MFA, providers, bindings) also asks for the human's
proof afresh: a device session alone is never a human login (`auth.principals`). In trusted-local
mode there is no login, so those answer 409 and nothing changes; the device and node lists still
answer.
"""
from __future__ import annotations

import html
import secrets
import urllib.parse

from mentis import owner_auth
from mentis.auth import nodes as _nodes
from mentis.auth import oidc as _oidc
from mentis.auth.providers import SecondFactorRequired

SECURITY_ROUTE = "/api/owner/security"
SETUP_PAGE = "/owner/setup"
SETUP_ROUTE = "/api/owner/setup"
POST_ROUTES = frozenset({
    "/api/owner/sessions/others", "/api/owner/passphrase", "/api/owner/mfa/begin",
    "/api/owner/mfa/confirm", "/api/owner/mfa/disable", "/api/owner/mfa/recovery",
    "/api/owner/nodes/pair", "/api/owner/providers/save", "/api/owner/providers/remove",
    "/api/owner/oidc/link", "/api/owner/bindings/remove", SETUP_ROUTE})
GET_PAGES = frozenset({SETUP_PAGE, _oidc.START_PATH, _oidc.CALLBACK_PATH})
OIDC_COOKIE = "mentis_oidc_"

#: One set of OIDC logins in flight per process.
FLIGHTS = _oidc.Flights()
TRUSTED_ANSWER = {"error": "this installation trusts its local owner: there is no sign-in to "
                           "change here", "kind": "OwnerAuthTrustedLocal"}


def _origin(h) -> str:
    try:
        named = owner_auth.public_origin()
    except owner_auth.RefusedExposure:
        named = None
    if named:
        return named
    scheme = "https" if owner_auth.cookie_secure() else "http"
    return f"{scheme}://{h.headers.get('Host') or '127.0.0.1'}"


def _safe_next(value) -> str:
    n = value if isinstance(value, str) else "/"
    return n if n.startswith("/") and not n.startswith("//") and not n.startswith("/\\") else "/"


def _proof_failed(h, exc) -> None:
    if isinstance(exc, SecondFactorRequired):
        return h._send(401, {"error": str(exc), "kind": "OwnerSecondFactorRequired"})
    if isinstance(exc, owner_auth.Throttled):
        return h._send(429, {"error": str(exc), "kind": "OwnerAuthThrottled",
                             "retry_after": exc.retry_after},
                       headers=[("Retry-After", str(exc.retry_after))])
    if isinstance(exc, owner_auth.NotConfigured):
        return h._send(409, {"error": str(exc), "kind": "OwnerAuthNotConfigured"})
    if isinstance(exc, ValueError):
        return h._send(400, {"error": str(exc), "kind": "ValueError"})
    return h._send(401, {"error": str(exc), "kind": "OwnerAuthFailed"})


def security(h) -> None:
    """GET /api/owner/security: the owner's whole sign-in picture (an owner session required)."""
    cred, session, token, how = h._owner_session()
    if session is None:
        return h._send(401, owner_auth.required_answer(cred.configured(), h.state.path))
    rows = cred.sessions(token)
    held = _nodes.front_nodes(getattr(h, "front_at", None), getattr(h, "boot_secret", None))
    trusted = cred.trusted_local()
    providers = _oidc.settings(h.state.path)
    bound = [b for b in cred.bindings() if not b.get("implicit")]
    return h._send(200, {
        "mode": owner_auth.TRUSTED_LOCAL if trusted else "authenticated",
        "exposed": h.exposed is not None,
        "via": how,
        "current": (owner_auth.session_id(session)
                    if session.get("kind") != owner_auth.TRUSTED_LOCAL else None),
        "devices": [r for r in rows if r["principal"] == "device"],
        # Paired nodes from the credential, with whether each is linked and when it was last seen
        # from the front that holds the links (`auth.nodes.front_nodes`; `unknown` without one).
        "nodes": _nodes.with_status([r for r in rows if r["principal"] == "node"], held,
                                    owner_auth._now(), owner_auth._iso),
        # The front's word when it answered (it always lists node `local` with links on), else
        # this process's environment, which the launcher gave both.
        "node_links": _nodes.links_on() if held is None else bool(held),
        "passphrase": {"set": not trusted and cred.configured(),
                       "set_at": (cred.data() or {}).get("set_at")},
        "mfa": cred.mfa_state(),
        "providers": [{**p, "bound": [b for b in bound if b["provider"] == p["id"]]}
                      for p in providers],
    })


def _body_str(body, key):
    v = body.get(key) if isinstance(body, dict) else None
    return v if isinstance(v, str) else None


def post(h, path: str, body) -> None:
    """Every POST in POST_ROUTES (the owner gate has already admitted it, setup excepted)."""
    body = body if isinstance(body, dict) else {}
    if path == SETUP_ROUTE:
        return _setup(h, body)
    cred, session, token, _ = h._owner_session()
    if session is None:
        return h._send(401, owner_auth.required_answer(cred.configured(), h.state.path))
    trusted = session.get("kind") == owner_auth.TRUSTED_LOCAL
    holder = owner_auth.session_id(session) if not trusted else "trusted"
    passphrase, code = _body_str(body, "passphrase"), _body_str(body, "code")

    if path == "/api/owner/sessions/others":
        if trusted or not token:
            return h._send(409, TRUSTED_ANSWER)
        return h._send(200, {"ok": True, "ended": cred.revoke_all(keep_token=token)})
    if path == "/api/owner/nodes/pair":
        if not _nodes.links_on():
            return h._send(409, {"error": "node links are off on this server (it was not started "
                                          f"with {_nodes.LINKS_ENV}=1)", "kind": "NodeLinksOff"})
        node, secret, expires = cred.pair_node(_body_str(body, "label") or "")
        origin = _origin(h)
        code_ = _nodes.join_code(origin, secret)
        return h._send(200, {"ok": True, "node": node, "code": code_,
                             "commands": _nodes.commands(code_, origin),
                             "expires": owner_auth._iso(expires)})
    if path == "/api/owner/bindings/remove":
        gone = cred.unbind(_body_str(body, "provider") or "", _body_str(body, "subject") or "")
        return h._send(200 if gone else 404, {"ok": gone})
    if path == "/api/owner/providers/remove":
        if trusted:
            return h._send(409, TRUSTED_ANSWER)
        return h._send(200, {"ok": _oidc.remove(h.state.path, _body_str(body, "name") or "")})
    if trusted:
        return h._send(409, TRUSTED_ANSWER)
    try:
        if path == "/api/owner/passphrase":
            cred.change_passphrase(_body_str(body, "current"), code, _body_str(body, "new"))
            # Every device session ended with the old passphrase: this device gets a new one.
            kind = session.get("kind") if session.get("kind") in ("cookie", "bearer") else "cookie"
            new, expires = cred.issue(kind=kind, label=session.get("label") or "",
                                      device=session.get("device") or "")
            if kind == "bearer":
                return h._send(200, {"ok": True, "token": new})
            return h._send(200, {"ok": True}, headers=[("Set-Cookie", owner_auth.session_cookie(
                cred.cookie_name(), new, expires))])
        if path == "/api/owner/mfa/begin":
            secret, uri = cred.mfa_begin(passphrase, code, holder=holder)
            return h._send(200, {"ok": True, "secret": secret, "uri": uri})
        if path == "/api/owner/mfa/confirm":
            return h._send(200, {"ok": True,
                                 "recovery_codes": cred.mfa_confirm(code, holder=holder)})
        if path == "/api/owner/mfa/disable":
            cred.mfa_disable(passphrase, code)
            return h._send(200, {"ok": True})
        if path == "/api/owner/mfa/recovery":
            return h._send(200, {"ok": True, "recovery_codes": cred.mfa_recovery(passphrase, code)})
        if path == "/api/owner/providers/save":
            cred.prove(passphrase, code)
            saved = _oidc.save(h.state.path, name=_body_str(body, "name") or "",
                               issuer=_body_str(body, "issuer") or "",
                               client_id=_body_str(body, "client_id") or "",
                               client_secret=_body_str(body, "client_secret"),
                               label=_body_str(body, "label") or "",
                               redirect_uri=_body_str(body, "redirect_uri"))
            return h._send(200, {"ok": True, "provider": saved})
        if path == "/api/owner/oidc/link":
            p = _oidc.load(h.state.path).get((_body_str(body, "provider") or "")
                                             .removeprefix("oidc:"))
            if p is None:
                return h._send(404, {"error": "no such sign-in provider is configured",
                                     "kind": "NotFound"})
            cred.prove(passphrase, code)
            return _redirect_to_issuer(h, cred, p, "/", link=True, answer_json=True)
    except (PermissionError, owner_auth.NotConfigured, owner_auth.Throttled, ValueError) as exc:
        return _proof_failed(h, exc)
    except _oidc.AuthenticationFailed as exc:     # pragma: no cover - a PermissionError above
        return _proof_failed(h, exc)
    return h._send(404, {"error": "no such route", "kind": "NotFound"})


def _setup(h, body) -> None:
    cred = h._owner_credential()
    if cred.configured():
        return h._send(409, {"error": "this installation already has its owner credential: "
                                      "log in", "kind": "OwnerAuthConfigured"})
    try:
        cred.setup(_body_str(body, "setup_code"), _body_str(body, "passphrase"))
    except (PermissionError, owner_auth.NotConfigured, owner_auth.Throttled, ValueError) as exc:
        return _proof_failed(h, exc)
    new, expires = cred.issue(kind="cookie", label="first run",
                              device=owner_auth.device_name(h.headers.get("User-Agent")))
    return h._send(200, {"ok": True}, headers=[("Set-Cookie", owner_auth.session_cookie(
        cred.cookie_name(), new, expires))])


# -- pages -------------------------------------------------------------------------------------

def _page(h, code: int, title: str, inner: str, script: str = "") -> None:
    nonce = secrets.token_urlsafe(16)
    body = f"""<!doctype html><html lang="en"><head><meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<meta name="referrer" content="no-referrer"><title>{html.escape(title)}</title>
<style>:root {{ color-scheme: light dark; font-family: system-ui, sans-serif; }}
body {{ margin: 0; min-height: 100vh; display: grid; place-items: center; }}
main, form {{ width: min(24rem, calc(100vw - 2rem)); display: grid; gap: .75rem; }}
h1 {{ font-size: 1.15rem; margin: 0; }} p {{ margin: 0; font-size: .9rem; }}
input, button {{ font: inherit; padding: .55rem .7rem; }} code {{ word-break: break-all; }}
</style></head><body>{inner}
{f'<script nonce="{nonce}">{script}</script>' if script else ''}</body></html>"""
    return h._send(code, raw=body.encode("utf-8"), ctype="text/html; charset=utf-8",
                   headers=[("Content-Security-Policy", owner_auth.login_page_csp(nonce)),
                            ("X-Frame-Options", "DENY"), ("X-Content-Type-Options", "nosniff"),
                            ("Referrer-Policy", "no-referrer")])


SETUP_SCRIPT = """
const f = document.getElementById('f'), said = document.getElementById('said');
const q = new URLSearchParams(location.search).get('code');
if (q) document.getElementById('s').value = q;
f.addEventListener('submit', async (e) => {
  e.preventDefault();
  const a = document.getElementById('p').value, b = document.getElementById('p2').value;
  if (a !== b) { said.textContent = 'The two passphrases differ.'; return; }
  said.textContent = 'Setting it\\u2026';
  const r = await fetch('/api/owner/setup', {method: 'POST', credentials: 'same-origin',
    headers: {'Content-Type': 'application/json', 'X-Mentis-Client': '1'},
    body: JSON.stringify({setup_code: document.getElementById('s').value.trim(), passphrase: a})});
  const j = await r.json().catch(() => ({}));
  if (r.ok) { location.replace('/'); return; }
  said.textContent = j.error || ('refused: ' + r.status);
});
"""


def setup_page(h) -> None:
    cred = h._owner_credential()
    if cred.configured():
        return _page(h, 200, "Mentis is set up", "<main><h1>Mentis is set up</h1><p>This "
                     "installation already has its owner. <a href=\"/owner/login\">Log in</a>."
                     "</p></main>")
    return _page(h, 200, "Set up Mentis", f"""<form id="f">
<h1>Welcome to Mentis</h1>
<p>Choose the passphrase you will sign in with (at least {owner_auth.MIN_PASSPHRASE} characters).
The setup code is in the link you were given, or in this server's log.</p>
<input id="s" type="text" autocomplete="off" placeholder="Setup code" aria-label="Setup code" required>
<input type="text" name="username" value="owner" autocomplete="username" hidden>
<input id="p" type="password" autocomplete="new-password" placeholder="New passphrase" minlength="{owner_auth.MIN_PASSPHRASE}" required>
<input id="p2" type="password" autocomplete="new-password" placeholder="The same again" required>
<button>Set passphrase and sign in</button>
<p id="said" role="status"></p></form>""", SETUP_SCRIPT)


def _redirect_to_issuer(h, cred, p, next_path, *, link=False, answer_json=False) -> None:
    redirect_uri = p.redirect_uri or (_origin(h) + _oidc.CALLBACK_PATH)
    url, browser = _oidc.start(p, FLIGHTS, redirect_uri=redirect_uri, next_path=next_path,
                               link=link)
    # LAX, NOT STRICT: the callback is a top-level navigation from the issuer's site, on which a
    # Strict cookie is not sent. It binds the sign-in to this browser, for ten minutes, only.
    flag = "; Secure" if owner_auth.cookie_secure() else ""
    cookie = (f"{OIDC_COOKIE}{cred.install_id() or 'none'}={browser}; HttpOnly; SameSite=Lax; "
              f"Path={_oidc.CALLBACK_PATH}; Max-Age={int(_oidc.PENDING_TTL_S)}{flag}")
    if answer_json:
        return h._send(200, {"ok": True, "redirect": url}, headers=[("Set-Cookie", cookie)])
    return h._send(302, {"redirect": url}, headers=[("Location", url), ("Set-Cookie", cookie)])


def oidc_start(h, query: dict) -> None:
    cred = h._owner_credential()
    if cred.trusted_local():
        return _page(h, 200, "No sign-in needed", "<main><h1>No sign-in needed</h1><p>This "
                     "installation trusts its local owner.</p></main>")
    if not cred.configured():
        return _page(h, 409, "Set up first", "<main><h1>Mentis is not set up</h1><p>Set the "
                     f"owner's passphrase first: <a href=\"{SETUP_PAGE}\">set up</a>.</p></main>")
    p = _oidc.load(h.state.path).get((query.get("provider") or [""])[0])
    if p is None:
        return _page(h, 404, "Unknown sign-in", "<main><h1>No such sign-in</h1><p>That provider "
                     "is not configured here. <a href=\"/owner/login\">Back</a>.</p></main>")
    try:
        return _redirect_to_issuer(h, cred, p, _safe_next((query.get("next") or ["/"])[0]))
    except _oidc.AuthenticationFailed as exc:
        return _page(h, 502, "Sign-in unavailable", f"<main><h1>Sign-in is unavailable</h1>"
                     f"<p>{html.escape(str(exc))}</p></main>")


def _browser_cookie(h, cred) -> str | None:
    name = f"{OIDC_COOKIE}{cred.install_id() or 'none'}"
    for line in h.headers.get_all("Cookie") or []:
        for part in str(line).split(";"):
            k, _, v = part.strip().partition("=")
            if k == name and v:
                return v
    return None


def oidc_callback(h, query: dict) -> None:
    cred = h._owner_credential()
    one = lambda k: (query.get(k) or [None])[0]        # noqa: E731
    pending = FLIGHTS.take(one("state"))
    if pending is None:
        return _page(h, 400, "Sign-in expired", "<main><h1>That sign-in has expired</h1><p>"
                     "<a href=\"/owner/login\">Start again</a>.</p></main>")
    if one("error"):
        return _page(h, 401, "Sign-in refused", "<main><h1>The sign-in was refused</h1><p>"
                     f"{html.escape(str(one('error_description') or one('error')))}</p></main>")
    p = _oidc.load(h.state.path).get(pending.provider)
    clear = (f"{OIDC_COOKIE}{cred.install_id() or 'none'}=; HttpOnly; SameSite=Lax; "
             f"Path={_oidc.CALLBACK_PATH}; Max-Age=0")
    try:
        if p is None:
            raise _oidc.AuthenticationFailed("that provider is no longer configured")
        subject = _oidc.finish(p, pending, code=one("code"), browser=_browser_cookie(h, cred))
    except _oidc.AuthenticationFailed as exc:
        return _page(h, 401, "Sign-in failed", "<main><h1>The sign-in did not complete</h1>"
                     f"<p>{html.escape(str(exc))}</p><p><a href=\"/owner/login\">Start again</a>"
                     "</p></main>")
    who = subject.claims.get("email") or subject.claims.get("name") or subject.subject
    if pending.link:
        from mentis.auth import bindings as _bindings
        import json as _json
        with cred._write_lock:
            d = _json.loads(_json.dumps(cred.data()))
            cred._write(_bindings.bind(d, subject.provider, subject.subject,
                                       label=str(who)[:80], at=owner_auth._iso(owner_auth._now())))
    try:
        new, expires = cred.session_for(subject, kind="cookie", label=p.label or p.name,
                                        device=owner_auth.device_name(h.headers.get("User-Agent")))
    except owner_auth.Unbound:
        return _page(h, 403, "Not linked", "<main><h1>This sign-in is not linked</h1><p>"
                     f"{html.escape(str(who))} signed in with {html.escape(p.label or p.name)}, "
                     "but that account is not linked to this Mentis. Sign in with your "
                     "passphrase, then link it under Security, Sign-in methods.</p>"
                     "<p><a href=\"/owner/login\">Sign in</a></p></main>")
    except owner_auth.NotConfigured as exc:
        return _page(h, 409, "No sign-in needed", f"<main><p>{html.escape(str(exc))}</p></main>")
    # A 200 PAGE THAT NAVIGATES, NOT A REDIRECT: the session cookie is SameSite=Strict, and a
    # redirect chain begun on the issuer's site would not send it on the first page.
    target = html.escape(pending.next)
    nonce_script = f"location.replace({_json_str(pending.next)});"
    return _page_with_cookies(h, f"<main><h1>Signed in</h1><p><a href=\"{target}\">Continue"
                              "</a></p></main>", nonce_script,
                              [owner_auth.session_cookie(cred.cookie_name(), new, expires), clear])


def _json_str(s: str) -> str:
    import json
    return json.dumps(s).replace("<", "\\u003c")


def _page_with_cookies(h, inner, script, cookies) -> None:
    nonce = secrets.token_urlsafe(16)
    body = (f"<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><title>Signed in"
            f"</title></head><body>{inner}<script nonce=\"{nonce}\">{script}</script></body>"
            "</html>").encode("utf-8")
    return h._send(200, raw=body, ctype="text/html; charset=utf-8",
                   headers=[("Content-Security-Policy", owner_auth.login_page_csp(nonce)),
                            ("Referrer-Policy", "no-referrer"),
                            *[("Set-Cookie", c) for c in cookies]])


def get_page(h, path: str, query: dict) -> None:
    if path == SETUP_PAGE:
        return setup_page(h)
    if path == _oidc.START_PATH:
        return oidc_start(h, query)
    return oidc_callback(h, query)


def login_page_args(h) -> dict:
    """What the login page shows beyond the passphrase: the code field and the OIDC buttons."""
    cred = h._owner_credential()
    return {"mfa": cred.mfa_state()["enabled"],
            "providers": [p.public() for p in _oidc.load(h.state.path).values()]}


def parse_query(raw: str) -> dict:
    return urllib.parse.parse_qs(raw or "", keep_blank_values=False)
