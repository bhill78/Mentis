"""What a dispatcher tells a front holding MARS, for a test to tell it (M1).

The front holds live run state itself (`docs/rust/contracts/live-snapshot.md`, M1): what MARS
reports it observes from the ACP it relays, and what only the dispatcher knows it is told as one
`_mentis/live` notification on the relay, `POST /private/mars` with `Upgrade: mentis-acp`. `Told`
is one such relay connection, held open: closing it takes what it said with it, as a dispatcher's
going does.

`tell` is the dispatcher's whole state (`MentisService.live_dispatch`'s shape: `instances`, `runs`
with each run's dispatched members only, `active` for what was `active_executions`, and optionally
`draining` and `dispatches_held`). It returns once the front has taken it: a `_mentis/` request the front answers
itself is sent after it on the same connection, and the front reads one connection's lines in
order. `session` opens a session through the relay, which is what makes a run's `running` true.

The front's `--mars` has to be a command that starts, since a relay connection starts MARS:
`STAND_IN` is the repository's scripted ACP agent.
"""

from __future__ import annotations

import itertools
import json
import pathlib
import socket
import sys
import threading
import time

REPO = pathlib.Path(__file__).resolve().parents[2]
#: The front's `--mars` for a test that tells it live state: the scripted ACP agent
#: `crates/mentis-server/tests/mars_relay.rs` uses, on this interpreter, which has `acp`.
STAND_IN = f"{sys.executable} {REPO / 'tests' / 'fakes' / 'mars_acp_agent.py'}"
RELAY_PATH = "/private/mars"
SECRET_HEADER = "X-Mentis-Boot-Secret"


def empty() -> dict:
    """A dispatcher holding nothing live."""
    return {"instances": [], "runs": [], "active": []}


def dispatched(observation: dict) -> dict:
    """A run's dispatched members, from a row shaped as `run_observations` gives it: what the front
    is told. Its events, `activity` and `running` are what the front observes itself."""
    keep = ("run", "instance", "opened_at", "performing_since", "ended_at", "stop", "outcome",
            "consent_applied", "tooling")
    row = {k: observation[k] for k in keep if k in observation}
    row["permissions"] = list(observation.get("permissions") or [])
    return row


class Told:
    """One relay connection to the front on `port`, held open until `close`."""

    def __init__(self, port: int, secret: str, *, host: str = "127.0.0.1", limit: float = 30.0):
        self._sock = socket.create_connection((host, port), timeout=limit)
        self._sock.sendall((f"POST {RELAY_PATH} HTTP/1.1\r\nHost: {host}:{port}\r\n"
                            f"{SECRET_HEADER}: {secret}\r\nUpgrade: mentis-acp\r\n"
                            "Connection: Upgrade\r\nContent-Length: 0\r\n\r\n").encode("latin-1"))
        head = b""
        while not head.endswith(b"\r\n\r\n"):
            got = self._sock.recv(1)
            if not got:
                break
            head += got
        status = head.split(b"\r\n", 1)[0].decode("latin-1", "replace")
        if " 101 " not in f"{status} ":
            rest = b""
            try:
                self._sock.settimeout(1)
                rest = self._sock.recv(2000)
            except OSError:
                pass
            self._sock.close()
            raise AssertionError(f"the relay was refused: {status} {rest!r}")
        self._sock.settimeout(None)
        self._ids = itertools.count(1)
        self._lock = threading.Condition()
        self._answers: dict = {}
        self.messages: list[dict] = []
        self._open = True
        self._initialized = False
        self._reader = threading.Thread(target=self._read, daemon=True)
        self._reader.start()

    # -- the connection ---------------------------------------------------------------------------

    def _read(self) -> None:
        stream = self._sock.makefile("rb")
        try:
            for line in stream:
                try:
                    message = json.loads(line)
                except ValueError:
                    continue
                with self._lock:
                    self.messages.append(message)
                    if "id" in message and "method" not in message:
                        self._answers[message["id"]] = message
                    self._lock.notify_all()
        except OSError:
            pass
        finally:
            with self._lock:
                self._open = False
                self._lock.notify_all()

    def send(self, message: dict) -> None:
        self._sock.sendall(json.dumps(message).encode() + b"\n")

    def ask(self, method: str, params: dict | None = None, limit: float = 30.0) -> dict:
        ident = next(self._ids)
        self.send({"jsonrpc": "2.0", "id": ident, "method": method, "params": params or {}})
        deadline = time.monotonic() + limit
        with self._lock:
            while ident not in self._answers:
                left = deadline - time.monotonic()
                assert self._open, f"the relay closed before {method} was answered"
                assert left > 0, f"{method} was not answered in {limit} s"
                self._lock.wait(left)
            return self._answers.pop(ident)

    # -- what a dispatcher does -------------------------------------------------------------------

    def tell(self, state: dict | str) -> None:
        """The dispatcher's whole state, replacing what was told before; returns once taken. A
        `str` is sent as it is, as `live_dispatch` made it."""
        text = state if isinstance(state, str) else json.dumps(state)
        self.send({"jsonrpc": "2.0", "method": "_mentis/live", "params": {"text": text}})
        said = self.ask("_mentis/taken")
        assert "error" in said, f"the front answers a _mentis/ request itself: {said}"

    def session(self, instance: str, cwd: str) -> str:
        """A session opened through the relay for `instance`: MARS runs it until `close`."""
        if not self._initialized:
            init = self.ask("initialize", {"protocolVersion": 1})
            assert "result" in init, init
            self._initialized = True
        opened = self.ask("session/new", {"cwd": cwd, "mcpServers": [],
                                          "_meta": {"mentis/instance": instance}})
        assert "result" in opened, opened
        return opened["result"]["sessionId"]

    def close(self) -> None:
        try:
            self._sock.shutdown(socket.SHUT_RDWR)
        except OSError:
            pass
        self._sock.close()
        self._reader.join(timeout=10)

    def __enter__(self) -> Told:
        return self

    def __exit__(self, *exc) -> None:
        self.close()
