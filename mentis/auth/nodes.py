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


# -- the front's view of the nodes (exec-nodes: `GET /private/nodes`, `POST /private/node/revoke`) --
#
# ONE CREDENTIAL MODEL: the owner credential file holds a node's token digest (`kind: "node"`),
# written by the front's pairing and listed here; WHETHER A NODE IS LINKED is the front's alone,
# since it holds the link. Python asks it over loopback with the boot secret, as every private route
# is asked, and only behind a front that holds MARS (`MENTIS_MARS_RELAY`). Nothing here is kept:
# each Security read asks once, with a short timeout, and a front that doesn't answer leaves the
# status unknown, never guessed.

FRONT_ASK_S = 2.0
SECRET_HEADER = "X-Mentis-Boot-Secret"


def _ask_front(front_at: str, secret: str, method: str, path: str) -> tuple[int, dict] | None:
    import http.client
    import json
    import urllib.parse
    split = urllib.parse.urlsplit(front_at)
    if split.scheme != "http" or not split.hostname:
        return None
    conn = http.client.HTTPConnection(split.hostname, split.port or 80, timeout=FRONT_ASK_S)
    try:
        conn.request(method, path, b"" if method == "POST" else None,
                     {SECRET_HEADER: secret, "Content-Length": "0"} if method == "POST"
                     else {SECRET_HEADER: secret})
        answer = conn.getresponse()
        raw = answer.read(1 << 20)
        try:
            body = json.loads(raw.decode("utf-8")) if raw else {}
        except (UnicodeDecodeError, ValueError):
            body = {}
        return answer.status, body if isinstance(body, dict) else {}
    except OSError:
        return None
    finally:
        conn.close()


def front_nodes(front_at: str | None, secret: str | None) -> dict | None:
    """The front's nodes by id (`linked`, `linked_at`, `gone_at`, `sessions`), `{}` when node links
    are off there, or None when there is no front to ask or it didn't answer."""
    if not front_at or not secret:
        return None
    got = _ask_front(front_at, secret, "GET", "/private/nodes")
    if got is None:
        return None
    status, body = got
    if status == 404:
        return {}
    if status != 200:
        return None
    out = {}
    for row in body.get("nodes") or []:
        if not isinstance(row, dict) or not isinstance(row.get("node"), str):
            continue
        known = row.get("known") if isinstance(row.get("known"), dict) else {}
        out[row["node"]] = {"linked": bool(row.get("linked")),
                            "linked_at": known.get("linked_at"),
                            "gone_at": known.get("gone_at"),
                            "sessions": row.get("sessions")}
    return out


def with_status(rows: list[dict], held: dict | None, now: float, iso) -> list[dict]:
    """Each paired node's row with what the front says of it: `status` is `linked`, `not linked`
    or `unknown` (no front answered), and `last_seen` is now while linked, else when its link
    went (or came, if it never went), else None."""
    out = []
    for row in rows:
        row = dict(row)
        seen = None if held is None else held.get(row.get("node") or "")
        if held is None:
            row["status"], row["last_seen"] = "unknown", None
        elif seen is None:
            row["status"], row["last_seen"] = "not linked", None
        elif seen["linked"]:
            row["status"], row["last_seen"] = "linked", iso(now)
        else:
            at = seen.get("gone_at") or seen.get("linked_at")
            row["status"] = "not linked"
            row["last_seen"] = iso(float(at)) if isinstance(at, (int, float)) else None
        if seen is not None and isinstance(seen.get("sessions"), list):
            row["runs"] = len(seen["sessions"])
        out.append(row)
    return out


def front_revoke(front_at: str | None, secret: str | None, node: str) -> bool:
    """Ask the front to end `node`'s tokens AND cut its link now. False when there is no front, node
    links are off there, or it refused: the caller then ends the token in the file itself."""
    import urllib.parse
    if not front_at or not secret or not node:
        return False
    got = _ask_front(front_at, secret, "POST",
                     "/private/node/revoke?node=" + urllib.parse.quote(node, safe=""))
    return got is not None and got[0] == 200
