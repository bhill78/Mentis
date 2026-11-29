"""Execution nodes, increment 1 (DEPLOYMENT-TOPOLOGIES.md): Python's side.

A node's run cut off with its link is answered with MARS's `interrupted` kind, which
`MarsExecution` reads as `error_kind = "interrupted"` (so the run ends `interrupted`, as one cut
off with the front does). When the front says a node is back with runs owed recovery
(`_mentis/node` `linked`, `recover: true`), the recovery a returning front gets runs once. A node's
credential in the owner file is never an owner session. The end-to-end cases are
`crates/mentis-server/tests/exec_nodes.rs`.
"""

from __future__ import annotations

import asyncio
import hashlib
import json
import threading

from acp import RequestError

from mentis.execution.mars import MarsExecution, _MarsClient
from mentis import owner_auth


def test_a_node_s_interrupted_answer_reads_as_interrupted():
    exc = RequestError(-32603, "the execution node node-a went away while this run was in it",
                       {"mars": {"kind": "interrupted"}, "mentis/node": "node-a"})
    kind, message, _ = MarsExecution._error_from_exception(exc)
    assert kind == "interrupted"
    assert "node-a" in message


def _client(called):
    execution = MarsExecution([], relay=("http://127.0.0.1:9/private/mars", "s"))
    done = threading.Event()

    def relinked():
        called.append(1)
        done.set()
    execution.on_relinked = relinked
    return execution, _MarsClient(execution), done


def test_a_node_back_with_runs_owed_runs_recovery_once():
    called = []
    execution, client, done = _client(called)
    try:
        asyncio.run(client.ext_notification(
            "mentis/node", {"node": "node-a", "state": "linked", "recover": True}))
        assert done.wait(5)
        assert called == [1]
        # A node linking with nothing owed, a node going, and other words: nothing runs.
        for params in ({"node": "node-a", "state": "linked", "recover": False},
                       {"node": "node-a", "state": "gone", "sessions": ["s"]},
                       {"node": "node-a", "state": "linked", "recover": "yes"}):
            asyncio.run(client.ext_notification("mentis/node", params))
        asyncio.run(client.ext_notification("mentis/other", {"recover": True}))
        assert called == [1]
    finally:
        execution.close()


def test_a_node_credential_is_never_an_owner_session(tmp_path):
    token = "ab" * 32
    file = tmp_path / "brain.owner-auth.json"
    node_entry = {"sha256": hashlib.sha256(token.encode()).hexdigest(), "kind": "node",
                  "node": "node-a", "label": "devbox", "expires": 4e9}
    file.write_text(json.dumps({"format": 1, "install": "t", "mode": "trusted-local",
                                "sessions": [node_entry]}), encoding="utf-8")
    cred = owner_auth.Credential(file)
    # Even an entry whose digest is a bearer token's own (the Rust side domain-separates it, so
    # this cannot happen) is skipped because it is a node's.
    assert cred.check(token) is None
