"""EXECUTION NODES' PAIRING CODES, issued from the owner's settings (the browser), in the exact form
the Rust server's pairing writes them (`crates/mentis-server/src/mars/links.rs`, branch exec-nodes):

    node_pairing: [{"sha256": sha256("mentis-node-pairing\\0" + secret), "node": "node-<12 hex>",
                    "label", "created", "expires": now + 600}]
    join code:    "mnp1." + hex(server origin) + "." + secret (64 hex)

The node redeems it at the Rust front (`POST /api/node/pair`), which writes the node's token as a
`kind: "node"` entry; this module only issues the code. A node credential is never an owner session
(`mentis.auth.principals`). Node links are on only where the front runs with MENTIS_NODE_LINKS=1.
"""
from __future__ import annotations

import hashlib
import os
import secrets

PAIRING_TTL_S = 600.0
CODE_PREFIX = "mnp1"
CODE_DOMAIN = "mentis-node-pairing\0"
LINKS_ENV = "MENTIS_NODE_LINKS"


def links_on() -> bool:
    return (os.environ.get(LINKS_ENV) or "").strip().lower() in ("1", "on", "yes", "true")


def code_digest(secret: str) -> str:
    return hashlib.sha256((CODE_DOMAIN + secret).encode()).hexdigest()


def join_code(origin: str, secret: str) -> str:
    return f"{CODE_PREFIX}.{origin.encode().hex()}.{secret}"


def new_pairing(label: str, now: float, iso) -> tuple[dict, str, str]:
    """(the `node_pairing` entry to keep, the node id, the secret to show once)."""
    node = "node-" + secrets.token_hex(6)
    secret = secrets.token_hex(32)
    label = (label or "").strip()[:80] or node
    entry = {"sha256": code_digest(secret), "node": node, "label": label, "created": iso(now),
             "expires": now + PAIRING_TTL_S}
    return entry, node, secret


def commands(code: str, origin: str) -> list[str]:
    """What the owner runs on the new machine (the same binary as the server)."""
    return [f"mentis-server node join {code} --token-file ~/.mentis/node.token",
            f"mentis-server node --server {origin} --token-file ~/.mentis/node.token"]
