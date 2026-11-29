"""TIME-BASED ONE-TIME PASSWORDS (RFC 6238 over RFC 4226), for the local provider's optional MFA.

Standard library only: HMAC and base32 are all TOTP needs, and no maintained TOTP package is in the
runtime's dependencies (adding one for forty lines would be a new pin in the self-contained
installer for no gain). The RFC 6238 Appendix B vectors are the tests (`tests/test_auth_totp.py`).

What enrolment uses is what every authenticator app reads from an `otpauth://` URI: HMAC-SHA1,
6 digits, a 30 s period, a 160-bit secret. Verification admits the step before and after the current
one (clock drift) and refuses any step at or before the last one accepted, so a code is good once.

RECOVERY CODES are 80 random bits each, shown once, kept only as SHA-256 digests, and used once.
"""
from __future__ import annotations

import base64
import hashlib
import hmac
import secrets
import struct
import urllib.parse

DIGITS = 6
PERIOD = 30
ALGORITHM = "SHA1"
SECRET_BYTES = 20
#: Steps either side of now that are accepted (RFC 6238 §5.2: "at most one time step").
WINDOW = 1
RECOVERY_COUNT = 10
_RECOVERY_ALPHABET = "abcdefghjkmnpqrstuvwxyz23456789"   # no 0/o, 1/l/i
_RECOVERY_CHARS = 16                                     # 16 x log2(31) ~ 79 bits

_HASHES = {"SHA1": hashlib.sha1, "SHA256": hashlib.sha256, "SHA512": hashlib.sha512}


def new_secret() -> str:
    """A fresh shared secret, base32 without padding (what authenticator apps accept)."""
    return base64.b32encode(secrets.token_bytes(SECRET_BYTES)).decode("ascii").rstrip("=")


def secret_bytes(secret_b32: str) -> bytes:
    s = "".join(str(secret_b32).split()).upper()
    return base64.b32decode(s + "=" * (-len(s) % 8))


def hotp(key: bytes, counter: int, digits: int = DIGITS, algorithm: str = ALGORITHM) -> str:
    """RFC 4226 §5.3: HMAC of the 8-byte big-endian counter, dynamically truncated."""
    mac = hmac.new(key, struct.pack(">Q", counter), _HASHES[algorithm]).digest()
    offset = mac[-1] & 0x0F
    value = struct.unpack(">I", mac[offset:offset + 4])[0] & 0x7FFFFFFF
    return str(value % (10 ** digits)).zfill(digits)


def step_at(t: float, period: int = PERIOD) -> int:
    return int(t // period)


def code_at(secret_b32: str, t: float, *, digits: int = DIGITS, period: int = PERIOD,
            algorithm: str = ALGORITHM) -> str:
    return hotp(secret_bytes(secret_b32), step_at(t, period), digits, algorithm)


def matching_step(secret_b32: str, code, t: float, *, last_step: int | None = None,
                  digits: int = DIGITS, period: int = PERIOD, algorithm: str = ALGORITHM,
                  window: int = WINDOW) -> int | None:
    """The step `code` is good for at time `t`, or None. Every step in the window is computed and
    compared in constant time; a step at or before `last_step` (already used) never matches."""
    if not isinstance(code, str):
        return None
    code = "".join(code.split())
    if len(code) != digits or not code.isdigit():
        return None
    key = secret_bytes(secret_b32)
    now = step_at(t, period)
    found = None
    for step in range(now - window, now + window + 1):
        same = hmac.compare_digest(hotp(key, step, digits, algorithm), code)
        if same and step >= 0 and (last_step is None or step > last_step) and found is None:
            found = step
    return found


def provisioning_uri(secret_b32: str, account: str, issuer: str) -> str:
    """The `otpauth://totp/...` URI an authenticator app reads (as a QR code or a link)."""
    label = urllib.parse.quote(f"{issuer}:{account}", safe="")
    query = urllib.parse.urlencode({"secret": secret_b32, "issuer": issuer,
                                    "algorithm": ALGORITHM, "digits": DIGITS,
                                    "period": PERIOD})
    return f"otpauth://totp/{label}?{query}"


def new_recovery_codes(n: int = RECOVERY_COUNT) -> list[str]:
    out = []
    for _ in range(n):
        raw = "".join(secrets.choice(_RECOVERY_ALPHABET) for _ in range(_RECOVERY_CHARS))
        out.append("-".join(raw[i:i + 4] for i in range(0, _RECOVERY_CHARS, 4)))
    return out


def normal_recovery(code) -> str | None:
    """A recovery code as typed (any case, spaces or dashes), or None if it cannot be one."""
    if not isinstance(code, str):
        return None
    raw = "".join(c for c in code.lower() if c not in " -\t")
    if len(raw) != _RECOVERY_CHARS or any(c not in _RECOVERY_ALPHABET for c in raw):
        return None
    return raw


def recovery_digest(code) -> str | None:
    raw = normal_recovery(code)
    return hashlib.sha256(("mentis-recovery\0" + raw).encode()).hexdigest() if raw else None
