"""`POST /private/grants/session` (M3): the Rust front hands Python a session grant it minted in its
write job, and `/drop` gives one back (`web._adopt_session_privately`, `Authority.adopt_session`).

A real server on a fresh Brain, started as a front starts it (a boot secret in its environment).
"""

from __future__ import annotations

import json
import os
import socket
import subprocess
import sys
import time

import pytest

from mentis.api import create_corpus
from mentis.session_identity import host_label

SECRET = "s" * 43
PATH = "/private/grants/session"


def _free_port() -> int:
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


def _http(port, method, path, body=None, headers=None):
    data = json.dumps(body).encode() if body is not None else b""
    lines = [f"{method} {path} HTTP/1.1", f"Host: 127.0.0.1:{port}", "Connection: close",
             f"Content-Length: {len(data)}", "Content-Type: application/json"]
    lines += [f"{k}: {v}" for k, v in (headers or {}).items()]
    with socket.create_connection(("127.0.0.1", port), timeout=30) as sock:
        sock.sendall("\r\n".join(lines).encode("latin-1") + b"\r\n\r\n" + data)
        got = b""
        while True:
            more = sock.recv(65536)
            if not more:
                break
            got += more
    head, _, rest = got.partition(b"\r\n\r\n")
    return int(head.split(b" ")[1]), rest


@pytest.fixture
def server(tmp_path):
    brain = tmp_path / "brain"
    create_corpus(str(brain)).close()
    port = _free_port()
    env = {**os.environ, "MENTIS_BOOT_SECRET": SECRET, "PYTHONDONTWRITEBYTECODE": "1"}
    proc = subprocess.Popen(
        [sys.executable, "-m", "mentis.web", str(brain), "--port", str(port),
         "--mars", "no-mars-here", "--workspace", str(tmp_path),
         "--answers-at", f"http://127.0.0.1:{_free_port()}"],
        env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    try:
        for _ in range(300):
            try:
                if _http(port, "GET", "/api/server")[0] == 200:
                    break
            except OSError:
                time.sleep(0.1)
        else:
            raise AssertionError("the server did not answer")
        yield port, brain
    finally:
        proc.kill()
        proc.wait(timeout=30)


def test_the_front_hands_python_a_session_grant(server):
    port, brain = server
    secret = {"X-Mentis-Boot-Secret": SECRET}
    ask = {"token": "a" * 43, "execution": "00000000-0000-4000-8000-000000000001",
           "participant": "ent-000000000001", "runtime": "claude", "host": "H",
           "host_defaulted": False, "corpus": None}
    # Only for the front that started it.
    assert _http(port, "POST", PATH, ask)[0] == 403
    assert _http(port, "POST", PATH, ask, {"X-Mentis-Boot-Secret": "x"})[0] == 403
    # Refused as Python would not have minted it.
    assert _http(port, "POST", PATH, {**ask, "corpus": str(brain.parent / "other")},
                 secret) == (409, b'{"ok": false, "why": "another corpus"}')
    assert _http(port, "POST", PATH, {**ask, "host_defaulted": True,
                                      "host": "not-" + host_label()}, secret)[0] == 409
    assert _http(port, "POST", PATH, {**ask, "host_defaulted": True, "token": "c" * 43,
                                      "execution": "E-here", "host": host_label()},
                 secret) == (200, b'{"ok": true}')
    assert _http(port, "POST", PATH, {"token": 3}, secret)[0] == 400
    # Held: it answers the agent door as the route's own grant does.
    assert _http(port, "POST", PATH, {**ask, "corpus": str(brain)}, secret) == (200, b'{"ok": true}')
    assert _http(port, "POST", PATH, {**ask, "token": "b" * 43}, secret)[0] == 409, \
        "an execution a live grant holds"
    status, body = _http(port, "POST", "/api/worker", {"op": "kinds", "args": {}},
                         {"X-Mentis-Worker": "a" * 43})
    assert status == 200, body
    # Given back, it is no grant.
    assert _http(port, "POST", PATH + "/drop", {"token": "a" * 43}, secret) == (200, b'{"ok": true}')
    status, _ = _http(port, "POST", "/api/worker", {"op": "kinds", "args": {}},
                      {"X-Mentis-Worker": "a" * 43})
    assert status != 200
