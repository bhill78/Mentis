"""Row K under M1: what the front knows of run state, as MARS's parent. `R1-acceptance.md`, "K",
governed by `docs/rust/contracts/live-snapshot.md`, whose M1 section says what replaced the poll of
`/private/live`: the front holds run state itself (`mars::runs::Runs`), fed by the ACP it relays and
by the dispatcher's `_mentis/live`, so its pulse is always fresh and nothing asks Python for it.

These show the system keeps that: a live change moves the live half and a durable write doesn't;
Python suspended or killed never makes the pulse stale or unavailable; and the front never asks
Python for live state, which `Gate` would see, standing where `door_recorder` does, as the front's
`--upstream`. "Suspended" is the whole process tree, by `NtSuspendProcess`.
"""

from __future__ import annotations

import json
import pathlib
import shutil
import threading
import time

import pytest

from tests.front.pair import (CLIENT, PORT, REAL_MARS, Pair, advance, ask, conversation_named,
                              post_json, rows, terminate, wait_gone)
from tools.r1 import common, door_recorder

PRIVATE_PORT = PORT + 10000
#: Past both of the poller's old bounds, stale at 2 s and unavailable at 10 s.
PAST_THE_OLD_BOUNDS_S = 12.0
#: What `test_r4_2_views` still takes from here: the poller's idle bound, as it was.
IDLE_S = 9.0


@pytest.fixture
def copy(brain_seed, tmp_path) -> pathlib.Path:
    brain = tmp_path / "brain"
    shutil.copytree(brain_seed, brain)
    return brain


@pytest.fixture
def pair(copy):
    with Pair(copy) as running:
        yield running


class _Counted(door_recorder._Carry):
    """`door_recorder`'s carrying, counting every request for `/private/live`."""

    def _carry(self) -> None:
        if self.path.split("?")[0] == "/private/live":
            self.server.gate.polled()
        super()._carry()

    do_GET = do_POST = do_OPTIONS = do_HEAD = do_PUT = do_DELETE = _carry


class Gate:
    """Stands between the front and Python, and counts what asks Python for live state."""

    def __init__(self, python_port: int = PRIVATE_PORT):
        self._lock = threading.Lock()
        self.polls = 0
        self._server = door_recorder._Server(("127.0.0.1", 0), _Counted)
        self._server.python_port = python_port
        self._server.gate = self
        self._server.recorder = self
        self.url = f"http://127.0.0.1:{self._server.server_port}"
        self._thread = threading.Thread(target=self._server.serve_forever, daemon=True)

    def answered(self, *_) -> None:
        pass

    def polled(self) -> None:
        with self._lock:
            self.polls += 1

    @property
    def count(self) -> int:
        with self._lock:
            return self.polls

    def __enter__(self) -> Gate:
        self._thread.start()
        return self

    def __exit__(self, *exc) -> None:
        self._server.shutdown()
        self._server.server_close()
        self._thread.join(timeout=10)


# -- looking at pulses --------------------------------------------------------------------------


class Pulse:
    def __init__(self, answer):
        assert answer.status == 200, answer
        self.doc = answer.json
        self.token = self.doc["token"]
        self.durable, self.hash = self.token.split("/")
        self.live = self.doc.get("live")
        self.state = self.live["state"] if self.live else "fresh"
        self.at = time.monotonic()


def pulse(port: int) -> Pulse:
    return Pulse(ask(port, "GET", "/api/pulse", headers=CLIENT, wait=10.0))


def until(port: int, wanted, limit: float, every: float = 0.05) -> Pulse:
    """Pulses until one is wanted. A failure names what was seen."""
    deadline = time.monotonic() + limit
    seen = None
    while time.monotonic() < deadline:
        seen = pulse(port)
        if wanted(seen):
            return seen
        time.sleep(every)
    raise AssertionError(f"not within {limit} s; last was {seen and seen.doc}")


def is_fresh(seen: Pulse) -> bool:
    return seen.live is None


def is_stale(seen: Pulse) -> bool:
    return seen.state == "stale"


def is_unavailable(seen: Pulse) -> bool:
    return seen.state == "unavailable"


def _front_binary(words: list[str]) -> str:
    if "--front" in words:
        return words[words.index("--front") + 1]
    return str(pathlib.Path(words[0]).with_name("mentis-server.exe"))


def _clean_env() -> dict:
    import os
    return {k: v for k, v in os.environ.items() if not k.upper().startswith("MENTIS")}


def fresh_pulse(port: int) -> Pulse:
    return until(port, is_fresh, 15)


def durable_position(brain) -> str:
    return ".".join(str(n) for n in advance(brain))


def owner_of(brain) -> str:
    return rows(brain, "SELECT id FROM entry WHERE def_name='participant' "
                       "AND json_extract(body,'$.alias')='@r1-owner'")[0][0]


def post(pair, words: str, port: int | None = None) -> None:
    conversation = conversation_named(pair.brain, "R1 known conversation")
    got = post_json(port or pair.port, "/fluid/api/posts",
                    {"conversation": conversation, "author": owner_of(pair.brain), "text": words},
                    CLIENT)
    assert got.status == 200, got


def kill_python(pair) -> None:
    """The real server first, as `Pair.kill_python`. A venv's stub then ends on its own, and
    Windows refuses to terminate a process that is already ending, so that isn't a failure."""
    tree = _tree_of(pair)
    for pid in reversed(tree):
        try:
            terminate(pid)
        except OSError:
            assert wait_gone(pid), f"{pid} couldn't be killed and is still there"
    assert all(wait_gone(pid) for pid in tree)


def _tree_of(pair) -> list[int]:
    from tests.front.pair import process_tree
    return process_tree(pair.python_pid)


#: The Python that can run the repository's scripted backend, and the backend's name to MARS.
MARS_PYTHON = r"C:\Work\MARS-venv\Scripts\python.exe"
SCRIPTED_RUNTIME = "k1-scripted"


def scripted_mars(where: pathlib.Path) -> dict:
    """What it takes for a real run on this server with no logged-in runtime: real MARS, with the
    scripted ACP backend the repository's own tests use, `tests/fakes/mars_acp_agent.py`.

    Nothing else moves Python's live state from outside it. On `workload-no-mars-here` a dispatch
    ends in `RuntimeNotPresent` before a run opens, and R1 adds no hook to Python."""
    (where / "mars-data").mkdir()
    backends = where / "backends.json"
    agent = common.REPO / "tests" / "fakes" / "mars_acp_agent.py"
    backends.write_text(json.dumps({"backends": [
        {"id": SCRIPTED_RUNTIME, "command": [MARS_PYTHON, str(agent)],
         "permissions": "forwarded"}]}), encoding="utf-8")
    return {"MARS_BACKENDS_FILE": str(backends), "MARS_DATA_DIR": str(where / "mars-data")}


def dispatch_something(pair) -> None:
    """Something that moves a run this Python holds: a turn asked of an agent."""
    conversation = conversation_named(pair.brain, "R1 known conversation")
    agent = rows(pair.brain, "SELECT id FROM entry WHERE def_name='participant' "
                             "AND json_extract(body,'$.alias')='@r1-agent'")[0][0]
    got = post_json(pair.port, "/fluid/api/posts", {
        "conversation": conversation, "author": owner_of(pair.brain),
        "text": "row K: a live change", "action": "ask-participant", "addressed_to": [agent],
        "dispatch": [{"participant": agent, "runtime": SCRIPTED_RUNTIME}]}, CLIENT)
    assert got.status == 200, got
    assert got.json["dispatched"] == 1, got


class Reader:
    """A reader as `apps/fluid-web/src/fluid/identity/activity.ts` is: it keeps the last token and
    rereads when `moved(prev, next)` says the live half changed. Its first token isn't a reread."""

    def __init__(self):
        self.token: str | None = None
        self.rereads = 0

    def hears(self, seen: Pulse) -> None:
        if self.token is not None and self.token != seen.token:
            before, after = self.token.split("/"), seen.token.split("/")
            if before[0] == after[0] and before[1] != after[1]:
                self.rereads += 1
        self.token = seen.token


# -- K under M1 -----------------------------------------------------------------------------------


def test_k1_a_live_change_moves_the_live_half_and_a_durable_write_does_not(copy):
    with Pair(copy, mars=f"{REAL_MARS}", env=scripted_mars(copy.parent)) as pair:
        first = fresh_pulse(pair.port)
        assert len(first.hash) == 12 and first.hash != "unavailable"
        position = first.durable

        post(pair, "row K: a durable write is not a live change")
        again = until(pair.port, lambda seen: seen.durable != position, 10)
        assert is_fresh(again)
        assert again.hash == first.hash

        dispatch_something(pair)
        moved = until(pair.port, lambda seen: seen.hash != first.hash, 60)
        assert is_fresh(moved)
        assert moved.hash != "unavailable"


def test_k4_suspended_the_durable_half_answers_throughout(pair):
    fresh_pulse(pair.port)
    position = durable_position(pair.brain)
    pair.suspend_python()
    try:
        deadline = time.monotonic() + 5
        count = 0
        while time.monotonic() < deadline:
            seen = pulse(pair.port)
            assert seen.durable == position
            assert seen.durable == durable_position(pair.brain)
            count += 1
            time.sleep(0.1)
        assert count >= 20, count
    finally:
        pair.resume_python()


def test_k5_suspended_the_pulse_stays_fresh_and_keeps_its_live_half(pair):
    first = fresh_pulse(pair.port)
    pair.suspend_python()
    try:
        deadline = time.monotonic() + PAST_THE_OLD_BOUNDS_S
        count = 0
        while time.monotonic() < deadline:
            seen = pulse(pair.port)
            assert is_fresh(seen), seen.doc
            assert seen.hash == first.hash, "nothing live moved"
            count += 1
            time.sleep(0.1)
        assert count >= 50, count
    finally:
        pair.resume_python()
    assert pulse(pair.port).hash == first.hash


def test_k9_killed_the_pulse_stays_fresh_and_its_live_half_moves_at_most_once(pair):
    first = fresh_pulse(pair.port)
    kill_python(pair)
    hashes = [first.hash]
    deadline = time.monotonic() + 3
    while time.monotonic() < deadline:
        seen = pulse(pair.port)
        assert is_fresh(seen), seen.doc
        if seen.hash != hashes[-1]:
            hashes.append(seen.hash)
        time.sleep(0.05)
    # What a dispatcher said goes with its relay connection, once; nothing else moves.
    assert len(hashes) <= 2, hashes
    assert "unavailable" not in hashes


def test_k15_one_reread_per_live_change_and_none_for_python_suspended(pair):
    fresh_pulse(pair.port)
    reader = Reader()
    reader.hears(pulse(pair.port))
    pair.suspend_python()
    try:
        deadline = time.monotonic() + PAST_THE_OLD_BOUNDS_S
        while time.monotonic() < deadline:
            reader.hears(pulse(pair.port))
            time.sleep(0.1)
    finally:
        pair.resume_python()
    for _ in range(10):
        reader.hears(pulse(pair.port))
        time.sleep(0.05)
    assert reader.rereads == 0


def test_k17_the_front_never_asks_python_for_live_state(copy):
    with Gate() as gate, Pair(copy, upstream=gate.url) as pair:
        deadline = time.monotonic() + 3
        while time.monotonic() < deadline:
            assert is_fresh(pulse(pair.port))
            time.sleep(0.05)
        post(pair, "row K: still nothing asks for live state")
        fresh_pulse(pair.port)
        assert gate.count == 0, "the front asked Python for live state"
