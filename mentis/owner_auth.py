"""THE OWNER'S AUTHENTICATION for the owner-only HTTP operations (round 3 final, decision 4).

WHAT THIS IS FOR. An agent the owner dispatches runs as the same operating-system user as the
owner's server. Under Unrestricted Host it has a shell and the network. Until this module, every
owner JSON route trusted locality plus `X-Mentis-Client: 1` (`mentis.web.CLIENT_HEADER`): a
cross-site-request guard, not authentication. Any local process could send that header and act as
the owner. Owner-only operations now need a session obtained with the owner's passphrase.

WHAT IT IS NOT. It is HTTP authentication. It does NOT make the Brain safe from a process running
as the same Windows user: such a process can open the Brain through the Python spine with no HTTP
at all (`mentis.web._Handler._api` docstring, "THIS ROUTE IS NOT THE WORST PATH"), read the
browser's cookie store, read this server's memory, or rewrite the credential file below. Closing
those needs a separate OS principal for dispatched work (or the future container). Nothing here
claims more than: a request reaching an owner-only HTTP operation carries a session the owner's
passphrase produced.

THE CREDENTIAL. One JSON file per installation, never inside the Brain:

    MENTIS_OWNER_AUTH_FILE, if set (test rigs, rehearsal servers), else
    <brain>.owner-auth.json, the Brain folder's sibling
    (live: %LOCALAPPDATA%\\Mentis\\Mark-IV\\brain.owner-auth.json)

Beside the Brain rather than in it, because every Brain copy (backups, fixture copies, the rehearsal
Brain) copies the Brain folder: a copy must not inherit the owner's credential, and a server over a
copy at another path finds none until somebody sets one there. Beside it rather than one per
machine, because a development or rehearsal server must be able to have its own.

It holds the passphrase only as a slow salted hash (`hashlib.scrypt`), and the live sessions only
as SHA-256 digests with their expiry: the token itself is given to the client once and never kept.
Sessions are in the file (not only in memory) so a restart or a deploy does not log the owner out,
and so a test or rig can give a server it starts a session (`issue`) without a login round-trip.

SET IT (the owner, at a console; the passphrase is asked twice and never echoed):

    python -m mentis.owner_auth set --brain <brain folder>
    python -m mentis.owner_auth status --brain <brain folder>
    python -m mentis.owner_auth token --brain <brain folder>    # a bearer token for an owner tool
    python -m mentis.owner_auth revoke --brain <brain folder>   # end every session
    python -m mentis.owner_auth sessions --brain <brain folder> # every live session, by device
    python -m mentis.owner_auth revoke-session <id> --brain <brain folder>  # end one device's

`--passphrase-from-env NAME` reads it from an environment variable instead: FOR TEST FIXTURES AND
REHEARSAL RIGS ONLY, never for the owner's own credential.

ONE OWNER, SEVERAL DEVICES (server readiness). A session is a device's login, not a person: each
records the device it was given to (a label the client names, else a short summary of its
User-Agent), when it was created and when it was last used, and has a public `id` (a prefix of
its digest, never the token) by which ONE device's session is ended while every other keeps
working. Who the owner is does not change with the device; what an owner session may do is still
asked of governance under the owner's name. Nothing here is a second user.

A SERVER REACHED OVER A NETWORK (`exposure`): declared by binding a non-loopback address or by
naming the origin browsers use (`MENTIS_PUBLIC_ORIGIN=https://mentis.example.ts.net`). An exposed
server never honours trusted-local mode (refused at start, and ignored per request if the file is
switched to it later), gates every API read on an owner session as well as every write, and
refuses a write whose `Origin` is not its own. Over HTTPS (`MENTIS_PUBLIC_ORIGIN` with `https:`,
or `MENTIS_COOKIE_SECURE=1`) the session cookie is `Secure`. None of that changes a server bound
to loopback with no public origin, which is how both Windows installations run.
"""
from __future__ import annotations

import argparse
import contextlib
import datetime as _dt
import hashlib
import hmac
import json
import os
import pathlib
import secrets
import sys
import threading
import time

CREDENTIAL_ENV = "MENTIS_OWNER_AUTH_FILE"
#: A programmatic owner client's token, for the owner's own tools (`client_headers`).
TOKEN_ENV = "MENTIS_OWNER_TOKEN"
SUFFIX = ".owner-auth.json"
FORMAT = 1
#: The installation's explicit trusted-local mode (`Credential.trusted_local`).
TRUSTED_LOCAL = "trusted-local"
#: What a trusted-local installation records the owner as accepting, unless told otherwise.
TRUSTED_LOCAL_ACCEPTANCE = ("The owner runs this single-user installation locally and knowingly "
                            "accepts that processes running under the owner's OS account, "
                            "agents included, can act as the owner here. This is not a "
                            "sandbox.")
#: What `Credential.check_request` answers when the installation trusts its local owner.
TRUSTED_SESSION = {"kind": TRUSTED_LOCAL, "expires": float("inf")}

#: THE SERVER'S OWN SCHEDULED-ACTIVITY AUTHORITY (owner decision 2026-11-28: "a server-side
#: activity must use its own appropriately scoped authority and credentials rather than relying
#: on a browser session"). It is not an owner session and no browser ever holds it:
#:   the credential  a random token made in memory by the serving process (`scheduled_token`),
#:                   never written, never logged, gone with the process. Only that process's own
#:                   due runner presents it, over loopback (`mentis.magnet.due.front_door`).
#:   its scope       Magnet activation's two private steps and nothing else
#:                   (`scheduled_scope`), and there only for an operation the due runner derives
#:                   for a cadence slot, by the author the Magnet's own record names
#:                   (`mentis.magnet.activation`, `due_only`). Every other check on that path is
#:                   unchanged.
#:   its lifecycle   the server's, not a client's: logging out, ending every session, closing a
#:                   browser or turning off the device leaves it as it is.
#:   its revocation  explicit and durable: `python -m mentis.owner_auth scheduled revoke` (kept in
#:                   the credential file as `scheduled`, which a passphrase change keeps). Revoked,
#:                   no scheduled collection runs on any installation until `scheduled allow`.
SCHEDULED_ACTIVITY = "scheduled-activity"
SCHEDULED_SCOPE = "magnet-due"

COOKIE_PREFIX = "mentis_owner_"
LOGIN_PAGE = "/owner/login"
LOGIN_ROUTE = "/api/owner/login"
LOGOUT_ROUTE = "/api/owner/logout"
SESSION_INFO_ROUTE = "/api/owner/session"
#: GET: the live sessions, one per device (owner session required). POST {id}: end that one.
SESSIONS_ROUTE = "/api/owner/sessions"
SESSION_REVOKE_ROUTE = "/api/owner/sessions/revoke"

#: The origin browsers reach this server at, when it is reached over a network
#: (`https://mentis.example.ts.net`). Declares exposure; `https:` makes the cookie Secure.
PUBLIC_ORIGIN_ENV = "MENTIS_PUBLIC_ORIGIN"
#: `1`: mark the session cookie Secure even without a public origin (an HTTPS proxy in front).
COOKIE_SECURE_ENV = "MENTIS_COOKIE_SECURE"
#: How stale a session's `last_used` may get before a use writes it again.
LAST_USED_EVERY_S = 300.0
#: The public id of a session: this many hex characters of its digest.
SESSION_ID_LEN = 16

#: How long a session lasts from login. A browser session and a bearer token alike.
SESSION_TTL_S = 14 * 24 * 3600
#: The most live sessions one credential keeps; the oldest goes first.
MOST_SESSIONS = 64
MIN_PASSPHRASE = 12

#: scrypt at 2^15 x 8: about 32 MiB and a tenth of a second a try on this class of machine.
SCRYPT_N, SCRYPT_R, SCRYPT_P, SCRYPT_LEN = 2 ** 15, 8, 1, 32
SCRYPT_MAXMEM = 64 * 1024 * 1024

#: Failed logins: at most FAILS_ALLOWED in FAIL_WINDOW_S per credential, then refused until the
#: window has moved on. Per credential, not per client: every client here is loopback.
FAILS_ALLOWED = 5
FAIL_WINDOW_S = 300.0



#: How many scrypt verifications may run at once (each holds about 32 MiB).
SCRYPT_AT_ONCE = 2
_SCRYPT_SLOTS = threading.BoundedSemaphore(SCRYPT_AT_ONCE)

class NotConfigured(RuntimeError):
    """No owner passphrase is set for this installation."""


class Throttled(RuntimeError):
    def __init__(self, retry_after: int):
        super().__init__(f"too many failed logins: try again in {retry_after} s")
        self.retry_after = retry_after


class RefusedExposure(RuntimeError):
    """A server reached over a network was asked to run in trusted-local mode, or was given a
    public origin that is not one."""


def public_origin() -> str | None:
    """MENTIS_PUBLIC_ORIGIN as `scheme://host[:port]`, lower-cased, or None when unset. Raises
    RefusedExposure for anything else (a path, a query, credentials, another scheme)."""
    import urllib.parse
    raw = (os.environ.get(PUBLIC_ORIGIN_ENV) or "").strip()
    if not raw:
        return None
    u = urllib.parse.urlsplit(raw.rstrip("/"))
    if (u.scheme not in ("http", "https") or not u.hostname or u.username or u.password
            or u.path or u.query or u.fragment):
        raise RefusedExposure(f"{PUBLIC_ORIGIN_ENV}={raw!r} is not an origin "
                              "(scheme://host[:port], http or https)")
    try:
        port = u.port
    except ValueError:
        raise RefusedExposure(f"{PUBLIC_ORIGIN_ENV}={raw!r} has a bad port") from None
    host = u.hostname.lower()
    if ":" in host:
        host = f"[{host}]"
    default = {"http": 80, "https": 443}[u.scheme]
    return f"{u.scheme}://{host}" + (f":{port}" if port and port != default else "")


def public_host() -> str | None:
    """The host name of MENTIS_PUBLIC_ORIGIN (no port), which the Host check admits."""
    import urllib.parse
    try:
        origin = public_origin()
    except RefusedExposure:
        return None
    return urllib.parse.urlsplit(origin).hostname if origin else None


def is_loopback(host: str | None) -> bool:
    """`localhost` or a loopback IP literal (brackets allowed)."""
    import ipaddress
    value = (host or "").strip().strip("[]").lower()
    if value == "localhost" or value.endswith(".localhost"):
        return True
    try:
        ip = ipaddress.ip_address(value.split("%")[0])
    except ValueError:
        return False
    mapped = getattr(ip, "ipv4_mapped", None)
    return (mapped or ip).is_loopback


def exposure(bind_host: str | None = None) -> str | None:
    """Why this server counts as reached over a network, or None (loopback only): a public
    origin named in MENTIS_PUBLIC_ORIGIN, or a bind address that is not loopback (`0.0.0.0`
    and `::` included). Raises RefusedExposure for a malformed public origin."""
    origin = public_origin()
    if origin:
        return f"{PUBLIC_ORIGIN_ENV}={origin}"
    if bind_host is not None and not is_loopback(bind_host):
        return f"bound to {bind_host}"
    return None


def cookie_secure() -> bool:
    """Whether the session cookie is Secure: only by explicit configuration, never by a header a
    client or proxy sends."""
    if (os.environ.get(COOKIE_SECURE_ENV) or "").strip() == "1":
        return True
    try:
        origin = public_origin()
    except RefusedExposure:
        return False
    return bool(origin and origin.startswith("https://"))


def device_name(user_agent: str | None) -> str:
    """A short, human summary of a User-Agent ("Firefox on Linux"), or "" when none is told.
    A label for the owner to recognise a device by: not an identity and never checked."""
    ua = (user_agent or "").strip()
    if not ua:
        return ""
    low = ua.lower()
    browser = next((name for key, name in (
        ("edg/", "Edge"), ("opr/", "Opera"), ("firefox/", "Firefox"), ("chrome/", "Chrome"),
        ("chromium/", "Chromium"), ("safari/", "Safari"), ("curl/", "curl"),
        ("python", "Python")) if key in low), None)
    system = next((name for key, name in (
        ("android", "Android"), ("iphone", "iPhone"), ("ipad", "iPad"), ("windows", "Windows"),
        ("mac os", "macOS"), ("cros", "ChromeOS"), ("linux", "Linux")) if key in low), None)
    if browser and system:
        return f"{browser} on {system}"
    return browser or system or ua[:40]


def session_id(session: dict) -> str:
    return str(session.get("sha256", ""))[:SESSION_ID_LEN]


def credential_path(brain: str | os.PathLike) -> pathlib.Path:
    """Where this Brain's owner credential lives. See the module docstring."""
    named = os.environ.get(CREDENTIAL_ENV)
    if named:
        return pathlib.Path(named).resolve()
    b = pathlib.Path(brain).resolve()
    return b.parent / (b.name + SUFFIX)


def set_command(brain: str | os.PathLike | None = None) -> str:
    where = f' --brain "{brain}"' if brain else " --brain <brain folder>"
    return f"python -m mentis.owner_auth set{where}"


def _now() -> float:
    return time.time()


def _iso(t: float) -> str:
    return _dt.datetime.fromtimestamp(t, _dt.timezone.utc).isoformat(timespec="seconds")


def _digest(token: str) -> str:
    return hashlib.sha256(token.encode("utf-8", "surrogateescape")).hexdigest()


def _scrypt(passphrase: str, salt: bytes, n: int, r: int, p: int, dklen: int) -> bytes:
    return hashlib.scrypt(passphrase.encode("utf-8", "surrogateescape"), salt=salt, n=n, r=r,
                          p=p, dklen=dklen, maxmem=SCRYPT_MAXMEM)


class Credential:
    """One credential file. Reads follow the file (by mtime and size), so a passphrase set at the
    console takes effect without a restart; writes replace it whole."""

    def __init__(self, path: pathlib.Path):
        self.path = pathlib.Path(path)
        self._lock = threading.RLock()
        self._seen: tuple | None = None
        self._data: dict | None = None
        self._fails: list[float] = []
        self._scheduled_token: str | None = None

    # -- the server's scheduled-activity authority (SCHEDULED_ACTIVITY) -------------------------
    def scheduled_token(self) -> str:
        """This process's scheduled-activity credential, made once in memory. Never written."""
        with self._lock:
            if self._scheduled_token is None:
                self._scheduled_token = "sched-" + secrets.token_urlsafe(32)
            return self._scheduled_token

    def scheduled_state(self) -> dict:
        """{"allowed": bool, "at", "why"}: the owner's standing word on scheduled activity.
        Allowed unless the owner revoked it: scheduling a Magnet is the owner's authorization of
        its collection (owner decision 2026-11-28), and revocation is explicit."""
        d = self.data()
        if d is None:
            # FAILS CLOSED: no readable credential (missing, damaged, never set) means no
            # owner word can be read, so a revocation cannot be confirmed absent.
            return {"allowed": False, "at": None,
                    "why": "no readable owner credential on this installation"}
        said = d.get("scheduled")
        if isinstance(said, dict) and said.get("allowed") is False:
            return {"allowed": False, "at": said.get("at"), "why": said.get("why") or ""}
        return {"allowed": True, "at": (said or {}).get("at") if isinstance(said, dict) else None,
                "why": (said or {}).get("why", "") if isinstance(said, dict) else ""}

    def set_scheduled(self, allowed: bool, why: str = "") -> None:
        """Record the owner's word on scheduled activity (the console's `scheduled` action)."""
        with self._lock:
            d = self.data()
            if d is None:
                raise NotConfigured("this installation has no owner credential yet: set a "
                                    f"passphrase first ({set_command()})")
            d = json.loads(json.dumps(d))
            d["scheduled"] = {"allowed": bool(allowed), "at": _iso(_now()),
                              "why": str(why or "")[:200]}
            self._write(d)

    def scheduled_session(self, token) -> dict | None:
        """The scheduled-activity footing for a request presenting `token`, or None: the token
        must be this process's own and the owner must not have revoked scheduled activity. The
        caller limits it to `scheduled_scope` paths; nothing here makes it an owner session."""
        mine = self._scheduled_token
        if not (isinstance(token, str) and mine and hmac.compare_digest(token.encode(),
                                                                        mine.encode())):
            return None
        if not self.scheduled_state()["allowed"]:
            return None
        return {"kind": SCHEDULED_ACTIVITY, "scope": SCHEDULED_SCOPE, "expires": float("inf")}

    # -- the file ----------------------------------------------------------------------------
    def _stamp(self):
        try:
            st = self.path.stat()
        except OSError:
            return None
        return (st.st_mtime_ns, st.st_size)

    def data(self) -> dict | None:
        with self._lock:
            stamp = self._stamp()
            if stamp is None:
                self._seen, self._data = None, None
                return None
            if stamp != self._seen:
                try:
                    loaded = json.loads(self.path.read_text(encoding="utf-8"))
                except (OSError, ValueError):
                    loaded = None
                if not (isinstance(loaded, dict) and loaded.get("format") == FORMAT
                        and (isinstance(loaded.get("passphrase"), dict)
                             or loaded.get("mode") == TRUSTED_LOCAL)):
                    loaded = None
                self._seen, self._data = stamp, loaded
            return self._data

    def _write(self, data: dict) -> None:
        self.path.parent.mkdir(parents=True, exist_ok=True)
        tmp = self.path.with_name(self.path.name + f".{os.getpid()}.tmp")
        # READABLE BY THIS USER ALONE where the OS has modes (server readiness): it holds the
        # passphrase's hash, which another account could otherwise guess at offline. Windows
        # keeps the folder's ACL as before (the mode only sets the read-only bit there).
        fd = os.open(tmp, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
        with os.fdopen(fd, "w", encoding="utf-8") as out:
            out.write(json.dumps(data, indent=1))
        if os.name != "nt":
            os.chmod(tmp, 0o600)        # an old temporary file of this name kept its mode
        for attempt in range(20):
            try:
                os.replace(tmp, self.path)
                break
            except PermissionError:     # Windows: a reader has it open for a moment
                if attempt == 19:
                    with contextlib.suppress(OSError):
                        tmp.unlink()
                    raise
                time.sleep(0.05)
        self._seen, self._data = None, None

    def configured(self) -> bool:
        return self.data() is not None

    def trusted_local(self) -> bool:
        """THE INSTALLATION TRUSTS ITS LOCAL OWNER (owner decision 2026-11-11): set explicitly
        with `python -m mentis.owner_auth trust-local`, recorded with the owner's acceptance
        in this file. Exactly the value `trusted-local` counts; anything else (or no file) is
        not trusted. While it is set, every owner request the server admits (its Host check:
        this machine and the hosts MENTIS_ALLOWED_HOSTS names) is the owner's, with no
        passphrase or login. It is an accepted same-user risk, not a sandbox: worker grants,
        Permission Mode and Execution Mode are unchanged."""
        d = self.data()
        return bool(d) and d.get("mode") == TRUSTED_LOCAL and not isinstance(
            d.get("passphrase"), dict)

    def trust_local(self, accepted: str) -> None:
        """Set trusted-local mode, recording the owner's acceptance. Any passphrase and every
        session end; `set` (a passphrase) switches back to authenticated mode."""
        if not (accepted or "").strip():
            raise ValueError("say what the owner accepts")
        with self._lock:
            old = self.data() or {}
            self._write({
                "format": FORMAT,
                "about": "Mentis owner credential: this installation trusts its local owner "
                         "(no passphrase, no login). Not part of the Brain; never copied with it.",
                "install": old.get("install") or secrets.token_hex(6),
                "set_at": _iso(_now()),
                "mode": TRUSTED_LOCAL,
                "accepted": accepted.strip(),
                "trusts": "every owner request this server admits: this machine and the hosts "
                          "MENTIS_ALLOWED_HOSTS names",
                "sessions": [],
                # THE OWNER'S WORD ON SCHEDULED ACTIVITY OUTLIVES A NEW PASSPHRASE OR MODE: a
                # revocation is not undone by changing how the owner logs in.
                **({"scheduled": old["scheduled"]} if isinstance(old.get("scheduled"), dict)
                   else {}),
            })

    def install_id(self) -> str | None:
        d = self.data()
        return d.get("install") if d else None

    def cookie_name(self) -> str:
        """Per installation: a browser keeps cookies per host, not per port, so a development
        server's login on 127.0.0.1 must not replace DAY-TO-DAY's (or be taken for it)."""
        return COOKIE_PREFIX + (self.install_id() or "none")

    # -- the passphrase ------------------------------------------------------------------------
    def set_passphrase(self, passphrase: str) -> None:
        """Set or change it. Every session ends with the old passphrase."""
        if not isinstance(passphrase, str) or len(passphrase) < MIN_PASSPHRASE:
            raise ValueError(f"a passphrase is at least {MIN_PASSPHRASE} characters")
        salt = secrets.token_bytes(16)
        key = _scrypt(passphrase, salt, SCRYPT_N, SCRYPT_R, SCRYPT_P, SCRYPT_LEN)
        with self._lock:
            old = self.data() or {}
            self._write({
                "format": FORMAT,
                "about": "Mentis owner credential: a scrypt hash and session digests only. "
                         "Not part of the Brain; never copied with it.",
                "install": old.get("install") or secrets.token_hex(6),
                "set_at": _iso(_now()),
                "passphrase": {"scheme": "scrypt", "n": SCRYPT_N, "r": SCRYPT_R, "p": SCRYPT_P,
                               "salt": salt.hex(), "hash": key.hex()},
                "sessions": [],
                # THE OWNER'S WORD ON SCHEDULED ACTIVITY OUTLIVES A NEW PASSPHRASE OR MODE: a
                # revocation is not undone by changing how the owner logs in.
                **({"scheduled": old["scheduled"]} if isinstance(old.get("scheduled"), dict)
                   else {}),
            })

    def _verify(self, passphrase: str) -> bool:
        d = self.data()
        if d is None:
            raise NotConfigured(f"no owner passphrase is set: run {set_command()}")
        ph = d["passphrase"]
        try:
            got = _scrypt(passphrase, bytes.fromhex(ph["salt"]), int(ph["n"]), int(ph["r"]),
                          int(ph["p"]), len(bytes.fromhex(ph["hash"])))
        except (KeyError, ValueError, TypeError):
            return False
        return hmac.compare_digest(got, bytes.fromhex(ph["hash"]))

    def login(self, passphrase, *, kind: str, label: str = "", device: str = ""
              ) -> tuple[str, float]:
        """(token, expires) for the right passphrase. Raises NotConfigured, Throttled, or
        PermissionError for a wrong one."""
        if self.trusted_local():
            raise NotConfigured("this installation trusts its local owner: no login is needed")
        if not isinstance(passphrase, str) or not passphrase:
            raise PermissionError("a passphrase is required")
        # AN ATTEMPT COUNTS AS A FAILURE FROM THE MOMENT IT IS ADMITTED (round-3 final review
        # S2): checked and recorded under one lock, so N parallel logins get no more than
        # FAILS_ALLOWED guesses a window; a success withdraws its own mark. And at most
        # SCRYPT_AT_ONCE verifications run at once (each scrypt holds ~32 MiB).
        with self._lock:
            now = _now()
            self._fails = [t for t in self._fails if now - t < FAIL_WINDOW_S]
            if len(self._fails) >= FAILS_ALLOWED:
                raise Throttled(int(FAIL_WINDOW_S - (now - self._fails[0])) + 1)
            mark = now
            self._fails.append(mark)
        with _SCRYPT_SLOTS:
            ok = self._verify(passphrase)
        with self._lock:
            if not ok:
                raise PermissionError("that is not the owner's passphrase")
            self._fails.clear()
            return self.issue(kind=kind, label=label, device=device)

    # -- sessions ------------------------------------------------------------------------------
    def issue(self, *, kind: str, label: str = "", ttl_s: float = SESSION_TTL_S,
              device: str = "") -> tuple[str, float]:
        """A new session. Only its digest is kept. Called by `login`, and directly by the console
        command and test rigs that hold the file."""
        with self._lock:
            d = self.data()
            if d is None:
                raise NotConfigured(f"no owner passphrase is set: run {set_command()}")
            d = json.loads(json.dumps(d))
            now = _now()
            token = secrets.token_urlsafe(32)          # 256 bits
            expires = now + ttl_s
            live = [s for s in d.get("sessions") or [] if float(s.get("expires", 0)) > now]
            live.append({"sha256": _digest(token), "kind": kind, "label": str(label)[:80],
                         "device": str(device)[:80], "created": _iso(now),
                         "last_used": _iso(now), "expires": expires})
            d["sessions"] = live[-MOST_SESSIONS:]
            self._write(d)
            return token, expires

    def check_request(self, token, *, peer: str | None = None,
                      exposed: str | None = None) -> dict | None:
        """The owner's session for a request presenting `token` (or none): TRUSTED_SESSION when
        the installation trusts its local owner, else the live session `token` is.

        TRUSTED-LOCAL IS LOCAL (server readiness): honoured only on a server that is not
        `exposed` and for a request whose `peer` (the real caller, as the front tells it) is
        loopback, or unknown (a caller inside this process). Otherwise such an installation has
        no session to give, so the request is refused like any unauthenticated one."""
        if self.trusted_local():
            if exposed is None and (peer is None or is_loopback(peer)):
                return dict(TRUSTED_SESSION)
            return None
        found = self.check(token) if token else None
        if found is not None:
            self._touch(found)
        return found

    def _touch(self, session: dict) -> None:
        """Record that a session was used, at most every LAST_USED_EVERY_S, so a listing says
        which device is still in use without a write on every request."""
        now = _now()
        try:
            last = _dt.datetime.fromisoformat(str(session.get("last_used") or
                                                  session.get("created"))).timestamp()
        except (TypeError, ValueError):
            last = 0.0
        if now - last < LAST_USED_EVERY_S:
            return
        with self._lock:
            d = self.data()
            if d is None:
                return
            d = json.loads(json.dumps(d))
            for s in d.get("sessions") or []:
                if s.get("sha256") == session.get("sha256"):
                    s["last_used"] = _iso(now)
                    break
            else:
                return
            with contextlib.suppress(OSError):
                self._write(d)

    def sessions(self, current_token: str | None = None) -> list[dict]:
        """Every live session, oldest first, as the owner sees them: id, kind, label, device,
        created, last_used, expires, and whether it is the one presented. No digest, no token."""
        d = self.data()
        if d is None:
            return []
        now = _now()
        mine = _digest(current_token) if current_token else None
        out = []
        for s in d.get("sessions") or []:
            if float(s.get("expires", 0)) <= now:
                continue
            out.append({"id": session_id(s), "kind": s.get("kind"),
                        "label": s.get("label") or "", "device": s.get("device") or "",
                        "created": s.get("created"),
                        "last_used": s.get("last_used") or s.get("created"),
                        "expires": _iso(float(s.get("expires", 0))),
                        "current": bool(mine) and hmac.compare_digest(
                            mine, str(s.get("sha256", "")))})
        return out

    def revoke_id(self, sid) -> bool:
        """End the one session whose public id is `sid` (a whole id, never a shorter prefix)."""
        if not isinstance(sid, str) or len(sid) != SESSION_ID_LEN                 or not all(c in "0123456789abcdefABCDEF" for c in sid):
            # A whole hex id or nothing: `compare_digest` refuses non-ASCII text with a TypeError,
            # which was a 500 for the owner instead of "no such session".
            return False
        with self._lock:
            d = self.data()
            if d is None:
                return False
            d = json.loads(json.dumps(d))
            before = d.get("sessions") or []
            d["sessions"] = [s for s in before
                             if not hmac.compare_digest(sid.lower(), session_id(s))]
            if len(d["sessions"]) == len(before):
                return False
            self._write(d)
            return True

    def check(self, token) -> dict | None:
        """The live session `token` is, or None. Every stored digest is compared, in constant
        time each, whatever matched first."""
        if not isinstance(token, str) or not token or len(token) > 512:
            return None
        d = self.data()
        if d is None:
            return None
        want = _digest(token).encode()
        now = _now()
        found = None
        for s in d.get("sessions") or []:
            same = hmac.compare_digest(want, str(s.get("sha256", "")).encode())
            if same and float(s.get("expires", 0)) > now and found is None:
                found = s
        return found

    def revoke(self, token) -> bool:
        if not isinstance(token, str) or not token:
            return False
        with self._lock:
            d = self.data()
            if d is None:
                return False
            d = json.loads(json.dumps(d))
            want = _digest(token)
            before = d.get("sessions") or []
            d["sessions"] = [s for s in before
                             if not hmac.compare_digest(want, str(s.get("sha256", "")))]
            if len(d["sessions"]) == len(before):
                return False
            self._write(d)
            return True

    def revoke_all(self) -> int:
        with self._lock:
            d = self.data()
            if d is None:
                return 0
            d = json.loads(json.dumps(d))
            n = len(d.get("sessions") or [])
            d["sessions"] = []
            self._write(d)
            return n


_CREDENTIALS: dict[str, Credential] = {}
_CREDENTIALS_LOCK = threading.Lock()


def for_brain(brain: str | os.PathLike) -> Credential:
    """The one `Credential` this process holds for that Brain's file (so the failed-login count
    is shared by every request)."""
    path = credential_path(brain)
    with _CREDENTIALS_LOCK:
        c = _CREDENTIALS.get(str(path))
        if c is None:
            c = _CREDENTIALS[str(path)] = Credential(path)
        return c


# -- the request side ----------------------------------------------------------------------------

def presented_token(headers, cookie_name: str) -> tuple[str | None, str | None]:
    """(token, "bearer"|"cookie") from `Authorization: Bearer` or this installation's cookie."""
    auth = headers.get("Authorization") or ""
    if auth[:7].lower() == "bearer ":
        return auth[7:].strip() or None, "bearer"
    raw = headers.get_all("Cookie") if hasattr(headers, "get_all") else [headers.get("Cookie")]
    for line in raw or []:
        for part in str(line or "").split(";"):
            name, _, value = part.strip().partition("=")
            if name == cookie_name and value:
                return value.strip().strip('"'), "cookie"
    return None, None


def session_cookie(name: str, token: str, expires: float, secure: bool | None = None) -> str:
    """HttpOnly; SameSite=Strict; Path=/ (round 3 PLAN.md). `Secure` only when configured
    (`cookie_secure`: an https MENTIS_PUBLIC_ORIGIN or MENTIS_COOKIE_SECURE=1): by default this
    server is plain HTTP on loopback, where a Secure cookie would not be kept."""
    max_age = max(0, int(expires - _now()))
    flag = "; Secure" if (cookie_secure() if secure is None else secure) else ""
    return f"{name}={token}; HttpOnly; SameSite=Strict; Path=/; Max-Age={max_age}{flag}"


def cleared_cookie(name: str, secure: bool | None = None) -> str:
    flag = "; Secure" if (cookie_secure() if secure is None else secure) else ""
    return f"{name}=; HttpOnly; SameSite=Strict; Path=/; Max-Age=0{flag}"


def origin_refusal(origin: str | None, host: str | None, exposed: str | None,
                   host_allowed=None) -> str | None:
    """Why a state-changing request's `Origin` is refused, or None.

    No `Origin` (a tool, not a browser) is left to the other checks. `null` and anything that
    is not `scheme://authority` are refused. An origin whose authority is this request's own
    Host is same-origin. Else: on an exposed server only MENTIS_PUBLIC_ORIGIN itself is
    admitted; on a loopback server an origin whose host the Host check would admit is (a local
    development proxy on another port), and a foreign one is refused."""
    import urllib.parse
    if origin is None:
        return None
    value = origin.strip().lower()
    if value == "null":
        return "Origin null is not this interface"
    u = urllib.parse.urlsplit(value)
    if u.scheme not in ("http", "https") or not u.netloc or u.path or u.query or u.username:
        return f"Origin {origin!r} is not an origin"
    if host and u.netloc == host.strip().lower():
        return None
    try:
        mine = public_origin()
    except RefusedExposure:
        mine = None
    if mine and value.rstrip("/") == mine:
        return None
    if exposed is None and host_allowed is not None and host_allowed(u.netloc):
        return None
    return f"Origin {origin!r} is not this server's"


def required_answer(configured: bool, brain: str | None = None) -> dict:
    """The 401 body for an owner-only operation without valid owner authentication."""
    if configured:
        error = ("this is an owner operation: log in as the owner "
                 "(a local process or shell is not the owner)")
    else:
        error = ("this is an owner operation, and no owner passphrase is set for this "
                 f"installation: the owner sets one at a console with `{set_command(brain)}`, "
                 "then logs in")
    return {"error": error, "kind": "OwnerAuthRequired", "login": LOGIN_PAGE,
            "configured": configured}


def client_headers(token: str | None = None) -> dict:
    """`Authorization` for an owner tool: the token given, else MENTIS_OWNER_TOKEN, else none."""
    token = token or os.environ.get(TOKEN_ENV)
    return {"Authorization": f"Bearer {token}"} if token else {}


LOGIN_HTML = """<!doctype html>
<html lang="en"><head><meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<meta name="referrer" content="no-referrer">
<title>Mentis owner login</title>
<style>
 :root { color-scheme: light dark; font-family: system-ui, sans-serif; }
 body { margin: 0; min-height: 100vh; display: grid; place-items: center; }
 form { width: min(22rem, calc(100vw - 2rem)); display: grid; gap: .75rem; }
 h1 { font-size: 1.15rem; margin: 0; }
 p { margin: 0; font-size: .9rem; opacity: .8; }
 input, button { font: inherit; padding: .55rem .7rem; }
 #said { min-height: 1.2em; }
</style></head>
<body><form id="f" autocomplete="on">
<h1>Mentis: the owner</h1>
<p>__STATE__</p>
<input type="text" name="username" value="owner" autocomplete="username" hidden>
<input id="p" type="password" autocomplete="current-password" placeholder="Passphrase" required __DISABLED__>
<button __DISABLED__>Log in</button>
<p id="said" role="status"></p>
</form>
<script nonce="__NONCE__">
const f = document.getElementById('f'), said = document.getElementById('said');
function next() {
  const n = new URLSearchParams(location.search).get('next') || '/';
  return (n.startsWith('/') && !n.startsWith('//') && !n.startsWith('/\\\\')) ? n : '/';
}
f.addEventListener('submit', async (e) => {
  e.preventDefault();
  said.textContent = 'Checking\\u2026';
  try {
    const r = await fetch('/api/owner/login', {method: 'POST', credentials: 'same-origin',
      headers: {'Content-Type': 'application/json', 'X-Mentis-Client': '1'},
      body: JSON.stringify({passphrase: document.getElementById('p').value})});
    const b = await r.json().catch(() => ({}));
    if (r.ok) { location.replace(next()); return; }
    said.textContent = b.error || ('refused: ' + r.status);
  } catch (err) { said.textContent = 'could not reach Mentis: ' + err; }
});
</script></body></html>
"""


def login_page(configured: bool, brain: str | None, nonce: str, trusted: bool = False) -> bytes:
    import html
    if trusted:
        return login_page(True, brain, nonce).replace(
            b"Owner operations need the owner's passphrase.",
            b"This installation trusts its local owner: no login is needed.")
    state = ("Owner operations need the owner's passphrase." if configured else
             "No owner passphrase is set for this installation. At a console, run: "
             + html.escape(set_command(brain)))
    return (LOGIN_HTML.replace("__STATE__", state)
            .replace("__DISABLED__", "" if configured else "disabled")
            .replace("__NONCE__", nonce)).encode("utf-8")


def login_page_csp(nonce: str) -> str:
    return (f"default-src 'none'; script-src 'nonce-{nonce}'; style-src 'unsafe-inline'; "
            "connect-src 'self'; form-action 'none'; frame-ancestors 'none'; base-uri 'none'")


# -- the console --------------------------------------------------------------------------------

def _ask_new() -> str:
    import getpass
    first = getpass.getpass("New owner passphrase: ")
    if len(first) < MIN_PASSPHRASE:
        raise SystemExit(f"a passphrase is at least {MIN_PASSPHRASE} characters")
    if getpass.getpass("Again: ") != first:
        raise SystemExit("the two did not match; nothing was changed")
    return first


def main(argv=None) -> int:
    ap = argparse.ArgumentParser(prog="python -m mentis.owner_auth",
                                 description="The Mentis owner's passphrase and sessions.")
    ap.add_argument("action", choices=("set", "trust-local", "status", "token", "revoke",
                                       "sessions", "revoke-session", "scheduled"))
    ap.add_argument("session", nargs="?", help="revoke-session: the session's id (`sessions`); "
                                               "scheduled: status, revoke or allow")
    ap.add_argument("--why", default="", help="scheduled revoke|allow: the owner's reason, kept")
    ap.add_argument("--accept", default=TRUSTED_LOCAL_ACCEPTANCE,
                    help="trust-local: what the owner accepts (recorded in the file)")
    where = ap.add_mutually_exclusive_group()
    where.add_argument("--brain", help="the Brain folder the server serves")
    where.add_argument("--file", help="the credential file itself (overrides --brain)")
    ap.add_argument("--passphrase-from-env", metavar="NAME",
                    help="FIXTURES AND REHEARSAL RIGS ONLY: read the passphrase from this "
                         "environment variable instead of asking")
    ap.add_argument("--label", default="console", help="token: what the token is for")
    args = ap.parse_args(argv)
    if args.file:
        cred = Credential(pathlib.Path(args.file).resolve())
    elif args.brain or os.environ.get(CREDENTIAL_ENV):
        cred = Credential(credential_path(args.brain or "."))
    else:
        ap.error("name the Brain (--brain) or the credential file (--file)")

    def passphrase(new: bool) -> str:
        if args.passphrase_from_env:
            value = os.environ.get(args.passphrase_from_env)
            if not value:
                raise SystemExit(f"{args.passphrase_from_env} is not set")
            return value
        if new:
            return _ask_new()
        import getpass
        return getpass.getpass("Owner passphrase: ")

    if args.action == "status":
        d = cred.data()
        live = [s for s in (d or {}).get("sessions") or [] if s.get("expires", 0) > _now()]
        print(json.dumps({"file": str(cred.path), "configured": d is not None,
                          "mode": (TRUSTED_LOCAL if cred.trusted_local() else
                                   "authenticated" if d is not None else None),
                          "set_at": (d or {}).get("set_at"), "live_sessions": len(live),
                          "scheduled_activity": cred.scheduled_state()["allowed"]}))
        return 0
    if args.action == "trust-local":
        cred.trust_local(args.accept)
        print(f"{cred.path}: this installation now trusts its local owner (no passphrase, "
              "no login); every earlier session has ended. Switch back with `set`.")
        return 0
    if args.action == "set":
        cred.set_passphrase(passphrase(True))
        print(f"owner passphrase set in {cred.path}; every earlier session has ended")
        return 0
    if args.action == "revoke":
        print(f"{cred.revoke_all()} session(s) ended")
        return 0
    if args.action == "sessions":
        print(json.dumps({"file": str(cred.path), "sessions": cred.sessions()}, indent=1))
        return 0
    if args.action == "scheduled":
        what = args.session or "status"
        if what not in ("status", "revoke", "allow"):
            ap.error("scheduled takes status, revoke or allow")
        if what != "status":
            try:
                cred.set_scheduled(what == "allow", args.why)
            except NotConfigured as e:
                raise SystemExit(str(e)) from None
        state = cred.scheduled_state()
        print(json.dumps({"file": str(cred.path), "scheduled_activity": state}))
        if what == "revoke":
            print("scheduled activity revoked: no scheduled Magnet is collected on this "
                  "installation until `scheduled allow`; owner sessions are unchanged",
                  file=sys.stderr)
        return 0
    if args.action == "revoke-session":
        if not args.session:
            ap.error("revoke-session needs the session's id (see `sessions`)")
        if not cred.revoke_id(args.session):
            raise SystemExit(f"no live session has the id {args.session!r}; nothing was changed")
        print(f"session {args.session} ended; every other session is unchanged")
        return 0
    try:
        token, expires = cred.login(passphrase(False), kind="bearer", label=args.label,
                                    device="console")
    except (PermissionError, NotConfigured, Throttled) as e:
        raise SystemExit(str(e)) from None
    print(token)
    print(f"expires {_iso(expires)}; send it as `Authorization: Bearer <token>` "
          f"(owner tools read {TOKEN_ENV})", file=sys.stderr)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
