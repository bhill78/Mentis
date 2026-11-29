"""THE FOUR PRINCIPAL CLASSES and the credential kinds that belong to each.

The owner credential file's `sessions` list holds two classes of stored credential, told apart by
`kind` alone:

    device  `cookie` (a browser's session) and `bearer` (an owner tool's device token): each is the
            owner's session on one device, issued after a human proved themselves to a provider.
    node    `node` (an execution node's link token, written by the Rust server's pairing, with a
            domain-separated digest): it opens that node's link and is NEVER an owner session.

Anything else in that list (a kind this build does not know, or none) is no session at all: an
unknown kind fails closed. Humans have no stored token (a human is proved afresh, by a provider),
and agents' grants live in the Brain's grant model, never here.
"""
from __future__ import annotations

HUMAN = "human"
DEVICE = "device"
NODE = "node"
AGENT = "agent"

#: The kinds of a device session: the only stored credentials that are owner sessions.
DEVICE_KINDS = frozenset({"cookie", "bearer"})
#: An execution node's link token (`crates/mentis-server/src/mars/links.rs`).
NODE_KIND = "node"


def principal_of(entry) -> str | None:
    """DEVICE, NODE or None for one `sessions` entry."""
    kind = entry.get("kind") if isinstance(entry, dict) else None
    if kind in DEVICE_KINDS:
        return DEVICE
    if kind == NODE_KIND:
        return NODE
    return None


def is_device_session(entry) -> bool:
    """Whether this stored credential may stand for the owner on a device (an owner session)."""
    return principal_of(entry) == DEVICE
