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

from mentis.auth import bindings as _bindings
from mentis.auth import principals as _principals
from mentis.auth import providers as _providers
from mentis.auth import totp as _totp
from mentis.auth.providers import AuthenticationFailed, SecondFactorRequired  # noqa: F401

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
SCRYPT_MAXMEM = _providers.SCRYPT_MAXMEM

#: Failed logins: at most FAILS_ALLOWED in FAIL_WINDOW_S per credential, then refused until the
#: window has moved on. Per credential, not per client: every client here is loopback.
FAILS_ALLOWED = 5
FAIL_WINDOW_S = 300.0



#: How many scrypt verifications may run at once (each holds about 32 MiB).
SCRYPT_AT_ONCE = 2
_SCRYPT_SLOTS = threading.BoundedSemaphore(SCRYPT_AT_ONCE)

#: What a passphrase change or a switch of mode keeps: the owner's word on scheduled activity,
#: the binding table, the local provider's MFA, and every credential that is not a device session
#: (execution nodes' tokens and pending pairing codes are not the human's login).
KEPT_ACROSS_LOGIN_CHANGES = ("scheduled", "bindings", "mfa", "node_pairing")
#: An MFA enrolment begun and not yet confirmed lasts this long (in memory only).
ENROL_TTL_S = 600.0
MFA_ISSUER = "Mentis"


class Unbound(PermissionError):
    """A provider proved a subject that is bound to no Mentis identity here."""

    def __init__(self, subject):
        super().__init__(f"{subject.provider} subject {subject.subject!r} is not bound to this "
                         "installation's owner")
        self.subject = subject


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


_scrypt = _providers.scrypt


def _kept(old: dict) -> tuple[dict, list]:
    """What `set_passphrase` and `trust_local` carry over (KEPT_ACROSS_LOGIN_CHANGES)."""
    out = {k: old[k] for k in KEPT_ACROSS_LOGIN_CHANGES if k in old}
    others = [s for s in old.get("sessions") or []
              if isinstance(s, dict) and not _principals.is_device_session(s)]
    return out, others


#: How far past a credential file's modification time a reading must have been taken to be kept
#: while its (time, size) is unchanged (the front's `owner::SETTLED`).
SETTLED_NS = 2_000_000_000


class _CredentialWriteLock:
    """Cross-process sidecar lock shared with native credential and Links writers."""
    def __init__(self, credential: pathlib.Path, local: threading.RLock):
        self.path = credential.with_name(credential.name + ".lock")
        self.local, self.owner, self.depth, self.file = local, None, 0, None

    def __enter__(self):
        self.local.acquire()
        ident = threading.get_ident()
        if self.owner == ident:
            self.depth += 1
            return self
        try:
            self.path.parent.mkdir(parents=True, exist_ok=True)
            fd = os.open(self.path, os.O_RDWR | os.O_CREAT, 0o600)
            self.file = os.fdopen(fd, "r+b", buffering=0)
            if os.fstat(fd).st_size == 0:
                self.file.write(b"\0"); self.file.flush(); os.fsync(fd)
            self.file.seek(0)
            if os.name == "nt":
                import msvcrt
                msvcrt.locking(fd, msvcrt.LK_LOCK, 1)
            else:
                import fcntl
                fcntl.flock(fd, fcntl.LOCK_EX)
            self.owner, self.depth = ident, 1
            return self
        except BaseException:
            if self.file is not None: self.file.close()
            self.file = None
            self.local.release()
            raise

    def __exit__(self, typ, value, traceback):
        try:
            self.depth -= 1
            if self.depth == 0:
                fd = self.file.fileno(); self.file.seek(0)
                if os.name == "nt":
                    import msvcrt
                    msvcrt.locking(fd, msvcrt.LK_UNLCK, 1)
                else:
                    import fcntl
                    fcntl.flock(fd, fcntl.LOCK_UN)
                self.file.close(); self.file = None; self.owner = None
        finally:
            self.local.release()

    def held_here(self):
        return self.owner == threading.get_ident() and self.depth > 0


class Credential:
    """One credential file. Reads follow the file (by mtime and size), so a passphrase set at the
    console takes effect without a restart; writes replace it whole."""

    def __init__(self, path: pathlib.Path):
        self.path = pathlib.Path(path)
        self._lock = threading.RLock()
        self._write_lock = _CredentialWriteLock(self.path, self._lock)
        self._seen: tuple | None = None
        self._data: dict | None = None
        self._read_at: int | None = None
        self._fails: list[float] = []
        self._scheduled_token: str | None = None
        #: MFA enrolments begun and not yet confirmed: holder -> (secret, expires). Memory only.
        self._enrolling: dict[str, tuple[str, float]] = {}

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
        with self._write_lock:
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
            read_at = time.time_ns()
            stamp = self._stamp()
            if stamp is None:
                self._seen, self._data = None, None
                return None
            # RACILY CLEAN ONLY (secverify area 4): filesystems stamp with a coarse clock (ext4 on
            # Linux 6.12: 98% of back-to-back rewrites share st_mtime_ns), so a rewrite in the
            # same tick at the same size -- one session ended, another begun -- keeps the stamp.
            # A reading is kept only once it was taken well after the stamp's time.
            if (stamp != self._seen or self._read_at is None
                    or self._read_at - stamp[0] < SETTLED_NS):
                try:
                    loaded = json.loads(self.path.read_text(encoding="utf-8"))
                except (OSError, ValueError):
                    loaded = None
                if not (isinstance(loaded, dict) and loaded.get("format") == FORMAT
                        and (isinstance(loaded.get("passphrase"), dict)
                             or loaded.get("mode") == TRUSTED_LOCAL)):
                    loaded = None
                self._seen, self._data, self._read_at = stamp, loaded, read_at
            return self._data

    def _write(self, data: dict) -> None:
        if not self._write_lock.held_here():
            raise RuntimeError("credential writes require the shared writer lock")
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
        with self._write_lock:
            old = self.data() or {}
            kept, others = _kept(old)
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
                # EVERY DEVICE SESSION ENDS; a node's token is not a human's login and stays.
                "sessions": others,
                # THE OWNER'S WORD ON SCHEDULED ACTIVITY OUTLIVES A NEW PASSPHRASE OR MODE (a
                # revocation is not undone by changing how the owner logs in), and so do the
                # bindings, the MFA enrolment and pending node pairings.
                **kept,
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
        with self._write_lock:
            old = self.data() or {}
            kept, others = _kept(old)
            self._write({
                "format": FORMAT,
                "about": "Mentis owner credential: a scrypt hash and session digests only. "
                         "Not part of the Brain; never copied with it.",
                "install": old.get("install") or secrets.token_hex(6),
                "set_at": _iso(_now()),
                "passphrase": {"scheme": "scrypt", "n": SCRYPT_N, "r": SCRYPT_R, "p": SCRYPT_P,
                               "salt": salt.hex(), "hash": key.hex()},
                "sessions": others,
                **kept,
            })

    def _verify(self, passphrase: str) -> bool:
        d = self.data()
        if d is None:
            raise NotConfigured(f"no owner passphrase is set: run {set_command()}")
        return _providers.passphrase_matches(d, passphrase)

    # -- the local provider: the human's proof -------------------------------------------------
    def prove(self, passphrase, code=None):
        """THE HUMAN PROVES THEMSELVES to the local provider: the passphrase, and a code from the
        authenticator (or a recovery code) when MFA is on. A device session is never this proof:
        nothing here reads a token. Throttled per credential (FAILS_ALLOWED in FAIL_WINDOW_S).
        Returns the `ExternalSubject`. Raises NotConfigured, Throttled, SecondFactorRequired, or
        AuthenticationFailed (a PermissionError) for a wrong passphrase or code."""
        if self.trusted_local():
            raise NotConfigured("this installation trusts its local owner: no login is needed")
        d = self.data()
        if d is None:
            raise NotConfigured(f"no owner passphrase is set: run {set_command()}")
        if not isinstance(passphrase, str) or not passphrase:
            raise AuthenticationFailed("a passphrase is required")
        if _providers.mfa_of(d) is not None and not (isinstance(code, str) and code.strip()):
            # Asked before anything is checked: no guess is spent and nothing is revealed.
            raise SecondFactorRequired("this installation asks for a code from your "
                                       "authenticator app (or a recovery code) as well")
        # AN ATTEMPT COUNTS AS A FAILURE FROM THE MOMENT IT IS ADMITTED (round-3 final review
        # S2): checked and recorded under one lock, so N parallel logins get no more than
        # FAILS_ALLOWED guesses a window; a success withdraws its own mark. And at most
        # SCRYPT_AT_ONCE verifications run at once (each scrypt holds ~32 MiB).
        with self._lock:
            now = _now()
            self._fails = [t for t in self._fails if now - t < FAIL_WINDOW_S]
            if len(self._fails) >= FAILS_ALLOWED:
                raise Throttled(int(FAIL_WINDOW_S - (now - self._fails[0])) + 1)
            self._fails.append(now)
        with _SCRYPT_SLOTS:
            try:
                subject, changes = _providers.local_proof(d, passphrase, code, _now())
            except SecondFactorRequired:
                raise AuthenticationFailed("that passphrase and code are not the owner's") \
                    from None
        with self._write_lock:
            self._fails.clear()
            if changes:
                self._spend_second_factor(changes)
        return subject

    def _spend_second_factor(self, changes: dict) -> None:
        """A TOTP step or a recovery code is good once: written before the proof is used."""
        d = self.data()
        if d is None or _providers.mfa_of(d) is None:
            return
        d = json.loads(json.dumps(d))
        if "last_step" in changes:
            d["mfa"]["totp"]["last_step"] = int(changes["last_step"])
        if "spend" in changes:
            d["mfa"]["recovery"] = [x for x in d["mfa"].get("recovery") or []
                                    if x != changes["spend"]]
        self._write(d)

    def login(self, passphrase, *, kind: str, label: str = "", device: str = "",
              code=None) -> tuple[str, float]:
        """(token, expires) for the right passphrase (and code, when MFA is on): the local
        provider's proof, bound to the owner, given to a device as a session. Raises
        NotConfigured, Throttled, SecondFactorRequired, or PermissionError for a wrong one."""
        subject = self.prove(passphrase, code)
        return self.session_for(subject, kind=kind, label=label, device=device)

    def session_for(self, subject, *, kind: str, label: str = "", device: str = ""
                    ) -> tuple[str, float]:
        """A DEVICE SESSION for a human a provider proved: only if the binding table resolves the
        subject to the owner (raises Unbound otherwise). Authority is not decided here."""
        if kind not in _principals.DEVICE_KINDS:
            raise ValueError(f"{kind!r} is not a device session's kind")
        if self.trusted_local():
            raise NotConfigured("this installation trusts its local owner: no login is needed")
        identity = _bindings.resolve(self.data(), subject)
        if identity != _bindings.OWNER:
            raise Unbound(subject)
        return self.issue(kind=kind, label=label, device=device, provider=subject.provider,
                          amr=subject.amr, subject=subject.subject)

    # -- sessions ------------------------------------------------------------------------------
    def issue(self, *, kind: str, label: str = "", ttl_s: float = SESSION_TTL_S,
              device: str = "", provider: str = _providers.LOCAL,
              amr: tuple = (), subject: str = _providers.LOCAL_SUBJECT) -> tuple[str, float]:
        """A new device session. Only its digest is kept. Called by `login`, and directly by the
        console command and test rigs that hold the file."""
        if kind not in _principals.DEVICE_KINDS:
            raise ValueError(f"{kind!r} is not a device session's kind")
        with self._write_lock:
            d = self.data()
            if d is None:
                raise NotConfigured(f"no owner passphrase is set: run {set_command()}")
            d = json.loads(json.dumps(d))
            now = _now()
            token = secrets.token_urlsafe(32)          # 256 bits
            expires = now + ttl_s
            rows = [s for s in d.get("sessions") or [] if float(s.get("expires", 0)) > now]
            devices = [s for s in rows if _principals.is_device_session(s)]
            others = [s for s in rows if not _principals.is_device_session(s)]
            devices.append({"sha256": _digest(token), "kind": kind, "label": str(label)[:80],
                            "device": str(device)[:80], "created": _iso(now),
                            "last_used": _iso(now), "expires": expires,
                            "identity": _bindings.OWNER, "provider": str(provider)[:80],
                            "subject": str(subject)[:255],
                            "amr": [str(a)[:20] for a in amr][:6]})
            # THE OLDEST DEVICE SESSION GOES FIRST past MOST_SESSIONS; a node's token is never
            # pushed out by the owner's logins.
            d["sessions"] = others + devices[-MOST_SESSIONS:]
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
        with self._write_lock:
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
        """Every live stored credential, oldest first, as the owner sees them: id, kind,
        principal (`device` or `node`), label, device, provider (a device's) or node (a node's),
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
            principal = _principals.principal_of(s)
            if principal is None:
                continue
            row = {"id": session_id(s), "kind": s.get("kind"), "principal": principal,
                   "label": s.get("label") or "", "device": s.get("device") or "",
                   "created": s.get("created"),
                   "last_used": s.get("last_used") or s.get("created"),
                   "expires": _iso(float(s.get("expires", 0))),
                   "current": bool(mine) and principal == _principals.DEVICE
                   and hmac.compare_digest(mine, str(s.get("sha256", "")))}
            if principal == _principals.DEVICE:
                row["provider"] = s.get("provider") or _providers.LOCAL
            else:
                row["node"] = s.get("node")
            out.append(row)
        return out

    def revoke_id(self, sid) -> bool:
        """End the one session whose public id is `sid` (a whole id, never a shorter prefix)."""
        if not isinstance(sid, str) or len(sid) != SESSION_ID_LEN \
                or not all(c in "0123456789abcdefABCDEF" for c in sid):
            # A whole hex id or nothing: `compare_digest` refuses non-ASCII text with a TypeError,
            # which was a 500 for the owner instead of "no such session".
            return False
        with self._write_lock:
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
        """The live DEVICE SESSION `token` is, or None. Every stored digest is compared, in
        constant time each, whatever matched first. A node's token, or any credential of a kind
        that is not a device session's, is never an owner session (`auth.principals`)."""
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
            # AN EXECUTION NODE'S CREDENTIAL (`kind: "node"`, written by the Rust server's
            # pairing) OPENS ITS NODE LINK AND NOTHING ELSE: never an owner session. Only a device
            # kind is one (`auth.principals`), and a node's digest is domain-separated besides.
            if (same and _principals.is_device_session(s) and float(s.get("expires", 0)) > now
                    and found is None):
                found = s
        return found

    def revoke(self, token) -> bool:
        """End the device session `token` is (a logout)."""
        if not isinstance(token, str) or not token:
            return False
        with self._write_lock:
            d = self.data()
            if d is None:
                return False
            d = json.loads(json.dumps(d))
            want = _digest(token)
            before = d.get("sessions") or []
            d["sessions"] = [s for s in before
                             if not (_principals.is_device_session(s)
                                     and hmac.compare_digest(want, str(s.get("sha256", ""))))]
            if len(d["sessions"]) == len(before):
                return False
            self._write(d)
            return True

    def revoke_all(self, keep_token: str | None = None) -> int:
        """End every device session (but the one `keep_token` is, when given). Execution nodes'
        tokens are not the owner's logins and are ended one by one (`revoke_id`)."""
        keep = _digest(keep_token) if keep_token else None
        with self._write_lock:
            d = self.data()
            if d is None:
                return 0
            d = json.loads(json.dumps(d))
            before = d.get("sessions") or []
            d["sessions"] = [s for s in before if not _principals.is_device_session(s)
                             or (keep and hmac.compare_digest(keep, str(s.get("sha256", ""))))]
            n = len(before) - len(d["sessions"])
            self._write(d)
            return n

    # -- the local provider's optional MFA (TOTP, RFC 6238; off by default) --------------------
    def mfa_state(self) -> dict:
        d = self.data()
        mfa = _providers.mfa_of(d) if d else None
        return {"available": bool(d) and not self.trusted_local(),
                "enabled": mfa is not None,
                "enrolled": mfa["totp"].get("enrolled") if mfa else None,
                "recovery_left": len(mfa.get("recovery") or []) if mfa else 0}

    def mfa_begin(self, passphrase, code=None, *, holder: str = "console") -> tuple[str, str]:
        """Begin enrolment: (secret, otpauth URI) to show once. Needs the human's proof afresh
        (the passphrase, and the current code if MFA is already on): a device session alone
        never changes how the owner signs in. Nothing is written until `mfa_confirm`."""
        self.prove(passphrase, code)
        secret = _totp.new_secret()
        account = f"owner ({self.install_id() or 'this installation'})"
        with self._lock:
            now = _now()
            self._enrolling = {k: v for k, v in self._enrolling.items() if v[1] > now}
            self._enrolling[str(holder)] = (secret, now + ENROL_TTL_S)
        return secret, _totp.provisioning_uri(secret, account, MFA_ISSUER)

    def mfa_confirm(self, code, *, holder: str = "console") -> list[str]:
        """Confirm enrolment with a code from the app: MFA is on from now, and the recovery
        codes (shown once, kept as digests) are returned. PermissionError for a wrong code."""
        with self._write_lock:
            held = self._enrolling.get(str(holder))
            now = _now()
            if held is None or held[1] <= now:
                raise PermissionError("no enrolment is in progress here: begin again")
            step = _totp.matching_step(held[0], code, now)
            if step is None:
                raise PermissionError("that code is not the one the authenticator shows now")
            d = self.data()
            if d is None:
                raise NotConfigured(f"no owner passphrase is set: run {set_command()}")
            d = json.loads(json.dumps(d))
            codes = _totp.new_recovery_codes()
            d["mfa"] = {"totp": {"secret": held[0], "algorithm": _totp.ALGORITHM,
                                 "digits": _totp.DIGITS, "period": _totp.PERIOD,
                                 "enrolled": _iso(now), "last_step": step},
                        "recovery": [_totp.recovery_digest(c) for c in codes]}
            self._write(d)
            self._enrolling.pop(str(holder), None)
            return codes

    def mfa_disable(self, passphrase, code) -> None:
        """Turn MFA off: the passphrase and a current code (or a recovery code)."""
        if not self.mfa_state()["enabled"]:
            return
        self.prove(passphrase, code)
        with self._write_lock:
            d = json.loads(json.dumps(self.data()))
            d.pop("mfa", None)
            self._write(d)

    def mfa_recovery(self, passphrase, code) -> list[str]:
        """New recovery codes (the old ones stop working): the passphrase and a current code."""
        if not self.mfa_state()["enabled"]:
            raise NotConfigured("two-step sign-in is not on for this installation")
        self.prove(passphrase, code)
        with self._write_lock:
            d = json.loads(json.dumps(self.data()))
            codes = _totp.new_recovery_codes()
            d["mfa"]["recovery"] = [_totp.recovery_digest(c) for c in codes]
            self._write(d)
            return codes

    # -- first run: setting the passphrase from a browser ---------------------------------------
    def setup_code(self) -> str | None:
        """FIRST RUN ON A SERVER WITH NO CREDENTIAL: a one-time setup code, made once per process,
        printed in the server's log and kept beside the credential (`<file>.setup`, this user
        only) so whoever installed the server can hand the owner a URL with it. Whoever holds it
        may set the owner's passphrase once (`setup`); with a credential set there is none."""
        if self.configured():
            return None
        with self._lock:
            if getattr(self, "_setup", None) is None:
                self._setup = secrets.token_urlsafe(18)
                where = self.setup_path()
                with contextlib.suppress(OSError):
                    where.parent.mkdir(parents=True, exist_ok=True)
                    fd = os.open(where, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
                    with os.fdopen(fd, "w", encoding="utf-8") as out:
                        out.write(self._setup + "\n")
            return self._setup

    def setup_path(self) -> pathlib.Path:
        return self.path.with_name(self.path.name + ".setup")

    def setup(self, code, passphrase) -> None:
        """Set the first passphrase with the setup code. Throttled like a login. Raises
        NotConfigured (already set up, or trusted-local), Throttled, PermissionError, ValueError."""
        if self.configured():
            raise NotConfigured("this installation already has its owner credential")
        with self._write_lock:
            now = _now()
            self._fails = [t for t in self._fails if now - t < FAIL_WINDOW_S]
            if len(self._fails) >= FAILS_ALLOWED:
                raise Throttled(int(FAIL_WINDOW_S - (now - self._fails[0])) + 1)
            mine = getattr(self, "_setup", None)
            if not (isinstance(code, str) and mine
                    and hmac.compare_digest(code.strip().encode(), mine.encode())):
                self._fails.append(now)
                raise PermissionError("that is not this server's setup code")
            self.set_passphrase(passphrase)
            self._fails.clear()
            self._setup = None
            with contextlib.suppress(OSError):
                self.setup_path().unlink()

    def change_passphrase(self, current, code, new: str) -> None:
        """The owner changes the passphrase: the current one (and a code, with MFA) afresh. Every
        device session ends, as with `set`; the caller gives the device it came from a new one."""
        if not isinstance(new, str) or len(new) < MIN_PASSPHRASE:
            raise ValueError(f"a passphrase is at least {MIN_PASSPHRASE} characters")
        self.prove(current, code)
        self.set_passphrase(new)

    # -- execution nodes (`auth.nodes`) ----------------------------------------------------------
    def pair_node(self, label: str = "") -> tuple[str, str, float]:
        """A one-time pairing code for a new execution node: (node id, secret, expires)."""
        from mentis.auth import nodes as _nodes
        with self._write_lock:
            d = self.data()
            if d is None:
                raise NotConfigured(f"no owner credential is set: run {set_command()}")
            d = json.loads(json.dumps(d))
            now = _now()
            entry, node, secret = _nodes.new_pairing(label, now, _iso)
            codes = [c for c in d.get("node_pairing") or []
                     if isinstance(c, dict) and float(c.get("expires", 0)) > now]
            d["node_pairing"] = codes + [entry]
            self._write(d)
            return node, secret, entry["expires"]

    # -- the binding table (`auth.bindings`) ---------------------------------------------------
    def bindings(self) -> list[dict]:
        return _bindings.listing(self.data())

    def bind(self, passphrase, provider: str, subject: str, *, label: str = "",
             code=None) -> None:
        """Bind an external subject to the owner: the human's proof afresh, at a console."""
        self.prove(passphrase, code)
        with self._write_lock:
            d = json.loads(json.dumps(self.data()))
            self._write(_bindings.bind(d, provider, subject, label=label, at=_iso(_now())))

    def unbind(self, provider: str, subject: str) -> bool:
        """Remove a binding (an owner act at a console). Device sessions it gave end with it."""
        with self._write_lock:
            d = self.data()
            if d is None:
                return False
            d, gone = _bindings.unbind(json.loads(json.dumps(d)), provider, subject)
            if gone:
                d["sessions"] = [s for s in d.get("sessions") or []
                                 if not (_principals.is_device_session(s)
                                         and s.get("provider") == provider
                                         and s.get("subject") == subject)]
                self._write(d)
            return gone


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
 .or { text-align: center; }
 a.provider { display: block; text-align: center; padding: .55rem .7rem; border: 1px solid; border-radius: 4px; color: inherit; text-decoration: none; }
</style></head>
<body><form id="f" autocomplete="on">
<h1>Mentis: the owner</h1>
<p>__STATE__</p>
<input type="text" name="username" value="owner" autocomplete="username" hidden>
<input id="p" type="password" autocomplete="current-password" placeholder="Passphrase" required __DISABLED__>
<input id="c" type="text" inputmode="numeric" autocomplete="one-time-code" placeholder="Code from your authenticator app (or a recovery code)" aria-label="Code" __MFA__>
<button __DISABLED__>Log in</button>
<p id="said" role="status"></p>
__PROVIDERS__
</form>
<script nonce="__NONCE__">
const f = document.getElementById('f'), said = document.getElementById('said');
function next() {
  const n = new URLSearchParams(location.search).get('next') || '/';
  return (n.startsWith('/') && !n.startsWith('//') && !n.startsWith('/\\\\')) ? n : '/';
}
for (const a of document.querySelectorAll('a.provider')) a.href += '&next=' + encodeURIComponent(next());
f.addEventListener('submit', async (e) => {
  e.preventDefault();
  said.textContent = 'Checking\\u2026';
  const c = document.getElementById('c');
  const body = {passphrase: document.getElementById('p').value};
  if (c.value.trim()) body.code = c.value.trim();
  try {
    const r = await fetch('/api/owner/login', {method: 'POST', credentials: 'same-origin',
      headers: {'Content-Type': 'application/json', 'X-Mentis-Client': '1'},
      body: JSON.stringify(body)});
    const b = await r.json().catch(() => ({}));
    if (r.ok) { location.replace(next()); return; }
    if (b.kind === 'OwnerSecondFactorRequired') { c.hidden = false; c.focus(); }
    said.textContent = b.error || ('refused: ' + r.status);
  } catch (err) { said.textContent = 'could not reach Mentis: ' + err; }
});
</script></body></html>
"""


def login_page(configured: bool, brain: str | None, nonce: str, trusted: bool = False,
               mfa: bool = False, providers=()) -> bytes:
    """The login page: the local provider's passphrase (and the code field, shown when MFA is
    on or the server asks for one), and one sign-in link per configured OIDC provider."""
    import html
    if trusted:
        return login_page(True, brain, nonce).replace(
            b"Owner operations need the owner's passphrase.",
            b"This installation trusts its local owner: no login is needed.")
    state = ("Owner operations need the owner's passphrase." if configured else
             "No owner passphrase is set for this installation yet. "
             '<a href="/owner/setup">Set it up here</a> with the setup code, or at a console '
             "run: " + html.escape(set_command(brain)))
    links = "".join(
        f'<a class="provider" href="{html.escape(p["start"])}">Sign in with '
        f'{html.escape(p["label"])}</a>' for p in providers) if configured else ""
    if links:
        links = '<p class="or">or</p>' + links
    return (LOGIN_HTML.replace("__STATE__", state)
            .replace("__MFA__", "" if mfa else "hidden")
            .replace("__PROVIDERS__", links)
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
                                       "sessions", "revoke-session", "scheduled", "mfa",
                                       "bind", "unbind", "bindings"))
    ap.add_argument("session", nargs="?", help="revoke-session: the session's id (`sessions`); "
                                               "scheduled: status, revoke or allow; "
                                               "mfa: status, enrol, off or recovery; "
                                               "bind/unbind: the provider (oidc:<name>)")
    ap.add_argument("subject", nargs="?", help="bind/unbind: the subject the provider names")
    ap.add_argument("--code-from-env", metavar="NAME",
                    help="FIXTURES ONLY: read the authenticator code from this variable")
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

    def code(prompt="Code from your authenticator app (or a recovery code): "):
        if args.code_from_env:
            return os.environ.get(args.code_from_env) or ""
        if not cred.mfa_state()["enabled"]:
            return None
        import getpass
        return getpass.getpass(prompt)

    def proven(run):
        try:
            return run()
        except (PermissionError, NotConfigured, Throttled, ValueError) as e:
            raise SystemExit(str(e)) from None

    if args.action == "mfa":
        what = args.session or "status"
        if what not in ("status", "enrol", "off", "recovery"):
            ap.error("mfa takes status, enrol, off or recovery")
        if what == "enrol":
            secret, uri = proven(lambda: cred.mfa_begin(passphrase(False), code()))
            print(f"Add this to your authenticator app:\n  {uri}\n  (or type the key: {secret})")
            if args.code_from_env:
                confirm = os.environ.get(args.code_from_env) or ""
            else:
                confirm = input("Then type the code it shows: ")
            codes = proven(lambda: cred.mfa_confirm(confirm))
            print("Two-step sign-in is on. Recovery codes (each works once; keep them safe):")
            for c in codes:
                print("  " + c)
        elif what == "off":
            proven(lambda: cred.mfa_disable(passphrase(False), code()))
            print("two-step sign-in is off: the passphrase alone signs in")
        elif what == "recovery":
            codes = proven(lambda: cred.mfa_recovery(passphrase(False), code()))
            print("New recovery codes (the earlier ones no longer work):")
            for c in codes:
                print("  " + c)
        print(json.dumps({"file": str(cred.path), "mfa": cred.mfa_state()}))
        return 0
    if args.action == "bindings":
        print(json.dumps({"file": str(cred.path), "bindings": cred.bindings()}, indent=1))
        return 0
    if args.action in ("bind", "unbind"):
        if not (args.session and args.subject):
            ap.error(f"{args.action} needs the provider (oidc:<name>) and the subject")
        if args.action == "bind":
            proven(lambda: cred.bind(passphrase(False), args.session, args.subject,
                                     label=args.label if args.label != "console" else "",
                                     code=code()))
            print(f"{args.session} subject {args.subject!r} now signs in as this installation's "
                  "owner")
        elif not cred.unbind(args.session, args.subject):
            raise SystemExit("no such binding; nothing was changed")
        else:
            print("binding removed; the device sessions it gave have ended")
        return 0
    if args.action == "status":
        d = cred.data()
        live = [s for s in (d or {}).get("sessions") or [] if s.get("expires", 0) > _now()]
        print(json.dumps({"file": str(cred.path), "configured": d is not None,
                          "mode": (TRUSTED_LOCAL if cred.trusted_local() else
                                   "authenticated" if d is not None else None),
                          "set_at": (d or {}).get("set_at"), "live_sessions": len(live),
                          "scheduled_activity": cred.scheduled_state()["allowed"],
                          "mfa": cred.mfa_state()["enabled"]}))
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
                                    device="console", code=code())
    except (PermissionError, NotConfigured, Throttled) as e:
        raise SystemExit(str(e)) from None
    print(token)
    print(f"expires {_iso(expires)}; send it as `Authorization: Bearer <token>` "
          f"(owner tools read {TOKEN_ENV})", file=sys.stderr)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
