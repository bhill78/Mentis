"""THE BINDING TABLE: an external subject to the one stable Mentis identity.

Kept in the owner credential file (beside the Brain, never in it) as `bindings`:
`[{"provider", "subject", "identity", "label", "created"}]`. The local provider's subject is bound
to the owner by construction and needs no row, so every existing credential file is unchanged.

Only the owner identity (`OWNER`) can be bound in this release. A second person is a Participant
with their own authority in the model; until governance can say what such a person may do, binding
anyone else would mint authority outside the model, which a provider must never do.
Binding is an owner act at a console, behind the passphrase (`python -m mentis.owner_auth bind`):
a device session alone never adds a way in.
"""
from __future__ import annotations

from mentis.auth.providers import LOCAL, LOCAL_SUBJECT, ExternalSubject

#: The stable identity of this installation's owner.
OWNER = "owner"
MOST_BINDINGS = 32


def resolve(data: dict | None, subject: ExternalSubject) -> str | None:
    """The Mentis identity `subject` is bound to, or None (unbound: no session)."""
    if subject.provider == LOCAL:
        return OWNER if subject.subject == LOCAL_SUBJECT else None
    for row in (data or {}).get("bindings") or []:
        if (isinstance(row, dict) and row.get("provider") == subject.provider
                and row.get("subject") == subject.subject):
            return row.get("identity") if row.get("identity") == OWNER else None
    return None


def bind(data: dict, provider: str, subject: str, *, identity: str = OWNER, label: str = "",
         at: str = "") -> dict:
    """A copy of `data` with (provider, subject) bound to `identity`."""
    if identity != OWNER:
        raise ValueError("only the owner can be bound in this release")
    if provider == LOCAL or not provider.startswith("oidc:"):
        raise ValueError(f"{provider!r} is not a provider a subject can be bound for")
    subject = str(subject or "").strip()
    if not subject or len(subject) > 255:
        raise ValueError("a subject is 1 to 255 characters")
    out = dict(data)
    rows = [r for r in out.get("bindings") or []
            if not (r.get("provider") == provider and r.get("subject") == subject)]
    if len(rows) >= MOST_BINDINGS:
        raise ValueError(f"at most {MOST_BINDINGS} bindings")
    rows.append({"provider": provider, "subject": subject, "identity": identity,
                 "label": str(label)[:80], "created": at})
    out["bindings"] = rows
    return out


def unbind(data: dict, provider: str, subject: str) -> tuple[dict, bool]:
    out = dict(data)
    before = out.get("bindings") or []
    out["bindings"] = [r for r in before
                       if not (r.get("provider") == provider and r.get("subject") == subject)]
    return out, len(out["bindings"]) != len(before)


def listing(data: dict | None) -> list[dict]:
    rows = [{"provider": LOCAL, "subject": LOCAL_SUBJECT, "identity": OWNER,
             "label": "the owner's passphrase", "implicit": True}]
    for r in (data or {}).get("bindings") or []:
        if isinstance(r, dict):
            rows.append({k: r.get(k) for k in ("provider", "subject", "identity", "label",
                                               "created")})
    return rows
