"""THE PROVIDER BOUNDARY: what every authentication method gives back, and the local provider.

A provider's whole job is `ExternalSubject`: which provider vouched (`provider`), for whom in its own
namespace (`subject`), and how (`amr`, RFC 8176 method references). It says nothing about who that
is in Mentis (`bindings` does) or what they may do (the existing authority model does).
"""
from __future__ import annotations

import dataclasses
import hashlib
import hmac

from mentis.auth import totp

LOCAL = "local"
#: The local provider's one subject: the holder of this installation's passphrase.
LOCAL_SUBJECT = "owner"


@dataclasses.dataclass(frozen=True)
class ExternalSubject:
    provider: str
    subject: str
    amr: tuple[str, ...] = ()
    #: Informative claims (name, email) for a listing; never used to decide anything.
    claims: dict = dataclasses.field(default_factory=dict, compare=False)


class AuthenticationFailed(PermissionError):
    """The proof offered is not good. Says nothing about which part was wrong."""


class SecondFactorRequired(PermissionError):
    """The local provider has MFA on and no code was offered: ask for one (nothing was checked)."""


SCRYPT_MAXMEM = 64 * 1024 * 1024


def scrypt(passphrase: str, salt: bytes, n: int, r: int, p: int, dklen: int) -> bytes:
    return hashlib.scrypt(passphrase.encode("utf-8", "surrogateescape"), salt=salt, n=n, r=r,
                          p=p, dklen=dklen, maxmem=SCRYPT_MAXMEM)


def passphrase_matches(data: dict, passphrase: str) -> bool:
    """The stored scrypt record against `passphrase`, in constant time. False for a damaged one."""
    ph = data.get("passphrase") if isinstance(data, dict) else None
    try:
        got = scrypt(passphrase, bytes.fromhex(ph["salt"]), int(ph["n"]), int(ph["r"]),
                     int(ph["p"]), len(bytes.fromhex(ph["hash"])))
        return hmac.compare_digest(got, bytes.fromhex(ph["hash"]))
    except (KeyError, ValueError, TypeError):
        return False


def mfa_of(data: dict) -> dict | None:
    """The local provider's enrolled TOTP record, or None (MFA off: the default)."""
    mfa = data.get("mfa") if isinstance(data, dict) else None
    if isinstance(mfa, dict) and isinstance(mfa.get("totp"), dict) and mfa["totp"].get("secret"):
        return mfa
    return None


def second_factor(mfa: dict, code, now: float) -> tuple[str, dict] | None:
    """("otp", changes) for a good TOTP code, ("recovery", changes) for an unused recovery code,
    else None. `changes` is what the caller writes back (the step used; the code spent)."""
    t = mfa["totp"]
    step = totp.matching_step(t["secret"], code, now, last_step=t.get("last_step"))
    if step is not None:
        return "otp", {"last_step": step}
    want = totp.recovery_digest(code)
    if want is None:
        return None
    kept = [str(d) for d in mfa.get("recovery") or []]
    hit = None
    for d in kept:
        if hmac.compare_digest(want, d) and hit is None:
            hit = d
    if hit is None:
        return None
    return "recovery", {"spend": hit}


def local_proof(data: dict, passphrase, code, now: float) -> tuple[ExternalSubject, dict]:
    """THE LOCAL PROVIDER: the owner's passphrase, and a second factor when MFA is enrolled.

    Returns (subject, changes to write: `last_step` or `spend`). Raises SecondFactorRequired when
    MFA is on and no code was given (before anything is checked, so it reveals nothing about the
    passphrase), AuthenticationFailed for any wrong part."""
    if not isinstance(passphrase, str) or not passphrase:
        raise AuthenticationFailed("a passphrase is required")
    mfa = mfa_of(data)
    if mfa is not None and not (isinstance(code, str) and code.strip()):
        raise SecondFactorRequired("this installation asks for a code from your authenticator "
                                   "app (or a recovery code) as well as the passphrase")
    ok = passphrase_matches(data, passphrase)
    if mfa is None:
        if not ok:
            raise AuthenticationFailed("that is not the owner's passphrase")
        return ExternalSubject(LOCAL, LOCAL_SUBJECT, ("pwd",)), {}
    second = second_factor(mfa, code, now)
    if not ok or second is None:
        raise AuthenticationFailed("that passphrase and code are not the owner's")
    how, changes = second
    return ExternalSubject(LOCAL, LOCAL_SUBJECT, ("pwd", how, "mfa")), changes
