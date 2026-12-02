"""R4.1's routes on a backup-API copy of the real Brain, against Python itself.

One real Python and one real front share the copy. Python is `mentis.web`'s own server, run by
`tools/r4/live_python.py`, whose control port writes through Python's own writer what no route
lets a test write: a run started after the server's start, and a Conversation. Between them is `routes_diff.Relay`: what it saw
go up is whether the front forwarded, and `blocked` makes it a Python that isn't answering. What
the dispatcher holds live is told to the front on its MARS relay (`tests/front/live_relay.py`), as
Python's dispatcher tells it (M1), which is the only way to name a live row Python's copy doesn't
hold. The front holds what it is told, so its live state is always fresh: there is no poll to go
stale, be discarded or be in flight.

The ids, names and open runs in these tests are the copy's own. Every comparison is the whole wire
answer, key order included.
"""
from __future__ import annotations

import json
import os
import pathlib
import socket
import sqlite3
import subprocess
import sys
import time

import pytest

from tests.front import live_relay
from tests.front.pair import CLIENT, SPARE_PORTS, Answer, _template, exchange, request, rows
from tools.r1 import common
from tools.r4 import routes_diff

PY, RELAY, FRONT, CONTROL = SPARE_PORTS[0], SPARE_PORTS[1], SPARE_PORTS[2], SPARE_PORTS[3]
SECRET = "r41-routes"

LISTS = "/api/conversations"
#: What reads no live field, for "its durable siblings go on".
DURABLE = ("/fluid/api/latest?limit=3", "/fluid/api/participants?limit=3",
           "/fluid/api/needs-you/items", "/fluid/api/collections/stream?limit=3")


class World:
    def __init__(self, brain, relay, told):
        self.brain, self.relay, self.told = brain, relay, told
        self.control = socket.create_connection(("127.0.0.1", CONTROL)).makefile("rwb")

    def do(self, **ask):
        self.control.write(json.dumps(ask).encode() + b"\n")
        self.control.flush()
        got = json.loads(self.control.readline())
        assert "error" not in got, got
        return got["ok"]

    def fetch(self, port, target) -> Answer:
        return Answer(exchange(port, request("GET", target, headers=CLIENT), wait=60))

    def python(self, target) -> Answer:
        return self.fetch(PY, target)

    def front(self, target) -> tuple[Answer, bool]:
        self.relay.take()
        got = self.fetch(FRONT, target)
        return got, target in self.relay.take()

    def pulse(self) -> dict:
        return self.fetch(FRONT, "/api/pulse").json

    def tell(self, *, active=(), runs=(), instances=()) -> None:
        """What the dispatcher holds live, told whole: `active` rows as `active_executions` gave
        them, and `runs` as `run_observations` rows, of which the front is told the dispatched
        members."""
        self.told.tell({"instances": [list(i) for i in instances],
                        "runs": [live_relay.dispatched(r) for r in runs], "active": list(active),
                        "draining": None, "dispatches_held": 0})

    def answered_same(self, target) -> Answer:
        ours, forwarded = self.front(target)
        theirs = self.python(target)
        assert not forwarded, f"{target} was forwarded"
        assert ours.comparable == theirs.comparable, target
        return ours

    def forwarded_same(self, target) -> Answer:
        theirs = self.python(target)
        ours, forwarded = self.front(target)
        assert forwarded, f"{target} was not forwarded"
        assert ours.comparable == theirs.comparable, target
        return ours

    def durable_siblings_answer(self) -> None:
        for target in DURABLE:
            self.answered_same(target)

    def move_the_record(self) -> None:
        """A real write, through Python: a Conversation, so a list changes too."""
        owner = rows(self.brain, "SELECT id FROM entry WHERE def_name='participant' AND "
                                 "json_extract(body,'$.about')='the owner' ORDER BY seq LIMIT 1")[0][0]
        assert self.do(do="conversation", name="R4.1 moved", by=owner)


@pytest.fixture(scope="module")
def world(tmp_path_factory):
    brain = tmp_path_factory.mktemp("r41") / "brain"
    routes_diff.copy_brain(common.master_dir(), brain)
    common.current_schema(brain)  # the master is recorded at schema 1; this code opens only its own
    env = {k: v for k, v in os.environ.items() if not k.upper().startswith("MENTIS")}
    env.update(MENTIS_BOOT_SECRET=SECRET, PYTHONDONTWRITEBYTECODE="1", PYTHONIOENCODING="utf-8")
    env.pop("PYTHONPATH", None)
    run = brain.parent / "run"
    run.mkdir()
    (run / "ws").mkdir(exist_ok=True)
    script = pathlib.Path(routes_diff.__file__).with_name("live_python.py")
    python = subprocess.Popen([sys.executable, str(script), str(brain), "--port", str(PY), "--control",
                               str(CONTROL), "--workspace", str(run / "ws")],
                              cwd=common.REPO, env=env, stdout=open(run / "py.log", "ab"),
                              stderr=subprocess.STDOUT)
    relay = routes_diff.Relay(RELAY, PY)
    front = told = None
    try:
        routes_diff.wait_port(PY, process=python)
        words = _template()
        binary = pathlib.Path(words[0]).with_name("mentis-server.exe")
        front = subprocess.Popen([str(binary), str(brain), "--host", "127.0.0.1", "--port", str(FRONT),
                                  "--upstream", f"http://127.0.0.1:{RELAY}", "--dist", str(run),
                                  "--mars", live_relay.STAND_IN, "--workspace", str(run / "ws")],
                                 env=env, stdout=open(run / "front.log", "ab"), stderr=subprocess.STDOUT)
        routes_diff.wait_port(FRONT, process=front)
        told = live_relay.Told(FRONT, SECRET)
        yield World(brain, relay, told)
    finally:
        relay.close()
        if told is not None:
            told.close()
        for process in (front, python):
            if process is not None:
                subprocess.run(["taskkill", "/T", "/F", "/PID", str(process.pid)], capture_output=True,
                               check=False)
                process.wait(timeout=30)


@pytest.fixture(autouse=True)
def calm(world):
    world.tell()
    world.relay.blocked = False
    yield
    world.tell()
    world.relay.blocked = False


# -- what is held on the copy --------------------------------------------------------------------


def busiest(world) -> tuple[str, str, str]:
    """A Conversation with something in it, and a real participant and their alias."""
    conversation = rows(world.brain, "SELECT link_to FROM entry WHERE link_relation='in-conversation' "
                                     "GROUP BY link_to ORDER BY COUNT(*) DESC LIMIT 1")[0][0]
    participant, alias = rows(world.brain, """SELECT id, json_extract(body,'$.alias') FROM entry
        WHERE def_name='participant' AND family='entry' AND link_relation IS NULL
        AND json_extract(body,'$.about')<>'the owner' ORDER BY seq LIMIT 1""")[0]
    return conversation, participant, alias


def execution(conversation, participant) -> dict:
    return {"reference": "live-r41", "participant": participant, "conversation": conversation,
            "runtime": "claude", "persona": None, "for_expectation": None}


def an_open_run(world) -> dict:
    """A run the record holds open and Python holds nothing of. A server's start ends every run it
    finds open, so it is started after, through Python's own writer, by the copy's own participant
    in the copy's busiest Conversation, on its latest Turn there."""
    conversation, participant, _ = busiest(world)
    turn = rows(world.brain, "SELECT link_from FROM entry WHERE link_relation='in-conversation' "
                             "AND link_to=? ORDER BY seq DESC LIMIT 1", conversation)[0][0]
    started = world.do(do="start", participant=participant, conversation=conversation, turn=turn,
                       instance="instance-r41", runtime="claude")
    db = sqlite3.connect(f"file:{(world.brain / 'corpus.db').as_posix()}?mode=ro", uri=True)
    db.row_factory = sqlite3.Row
    try:
        return dict(db.execute("SELECT id,execution,actor,conversation,turn,at FROM operational "
                               "WHERE id=?", (started,)).fetchone())
    finally:
        db.close()


def observation(run: dict) -> dict:
    return {"run": run["id"], "instance": run["execution"], "opened_at": run["at"],
            "performing_since": run["at"], "last_event": None, "ended_at": None, "stop": None,
            "outcome": None, "permission": None, "permissions": [], "activity": "Reading",
            "activity_at": run["at"], "running": True}


def with_row(body: bytes, conversation: str, change) -> bytes:
    doc = json.loads(body)
    assert json.dumps(doc).encode() == body, "Python's own answer is this dump, so a change to it is"
    for row in doc["conversations"]:
        if row["id"] == conversation:
            change(row)
    return json.dumps(doc).encode()


# -- parity --------------------------------------------------------------------------------------


def test_every_family_on_the_wire(world):
    """The differential's requests, sampled; `tools/r4/routes_diff.py run` asks more for a report."""
    db = sqlite3.connect(f"file:{(world.brain / 'corpus.db').as_posix()}?mode=ro", uri=True)
    corpus = routes_diff.Corpus(db, 4, world.python)
    answered = {}
    try:
        for family in routes_diff.EVERY:
            seen = set()
            for target in corpus.family(family):
                if target in seen:
                    continue
                seen.add(target)
                world.pulse()
                theirs = world.python(target)
                ours, forwarded = world.front(target)
                assert ours.comparable == theirs.comparable, target
                answered[family] = answered.get(family, 0) + (not forwarded)
    finally:
        db.close()
    # Each of these has a case Rust answers. A response set's state and its list are Python's.
    assert set(routes_diff.EVERY) - set(answered) <= {"response-sets", "response-set"}, answered


def test_a_fresh_empty_snapshot_answers_every_live_route_exactly(world):
    world.answered_same(LISTS)
    conversation, _, _ = busiest(world)
    world.answered_same(f"/fluid/api/conversations?ids={conversation}")
    world.answered_same("/fluid/api/conversations?activity=1&limit=24")


def test_a_fresh_execution_is_counted_exactly(world):
    conversation, participant, _ = busiest(world)
    world.tell(active=[execution(conversation, participant)])
    ours, forwarded = world.front(LISTS)
    assert not forwarded
    wanted = with_row(world.python(LISTS).body, conversation,
                      lambda row: row.update(live_executions=1))
    assert ours.body == wanted


def test_a_fresh_execution_is_a_worker_exactly(world):
    conversation, participant, _ = busiest(world)
    alias = next(p["alias"] for p in world.python("/fluid/api/participants?limit=500").json["participants"]
                 if p["id"] == participant)
    world.tell(active=[execution(conversation, participant)])
    target = f"/fluid/api/conversations?ids={conversation}"
    ours, forwarded = world.front(target)
    assert not forwarded
    worker = {"run": None, "participant": participant, "alias": alias.lstrip("@"), "turn": None,
              "since": None}
    wanted = with_row(world.python(target).body, conversation,
                      lambda row: row.update(working=1, workers=[worker]))
    assert ours.body == wanted


def test_a_held_open_run_is_a_worker_exactly(world):
    run = an_open_run(world)
    try:
        world.tell(runs=[observation(run)], instances=[(run["execution"], "busy")])
        target = f"/fluid/api/conversations?ids={run['conversation']}"
        ours, forwarded = world.front(target)
        assert not forwarded
        alias = next(p["alias"] for p in
                     world.python("/fluid/api/participants?limit=500").json["participants"]
                     if p["id"] == run["actor"])
        worker = {"run": run["id"], "participant": run["actor"], "alias": alias.lstrip("@"),
                  "turn": run["turn"], "since": run["at"]}
        wanted = with_row(world.python(target).body, run["conversation"],
                          lambda row: row.update(working=1, workers=[worker]))
        assert ours.body == wanted
    finally:
        world.tell()
        world.do(do="interrupt", run=run["id"])


LIVE_ROUTES = (LISTS, "/fluid/api/conversations?activity=1&limit=7")


# -- what the front holds is its own -------------------------------------------------------------


def test_python_not_answering_the_live_routes_are_still_the_fronts_exactly(world):
    """What replaced "unavailable past ten seconds": the front's live state is its own, so a Python
    that isn't answering takes nothing from a live route Rust answers, nor from its durable siblings."""
    conversation, participant, _ = busiest(world)
    world.tell(active=[execution(conversation, participant)])
    # The durable siblings the front answers on this copy; one it forwards is Python's anyway.
    durable = [target for target in DURABLE if not world.front(target)[1]]
    assert durable, "the front answers none of the durable siblings"
    world.relay.blocked = True
    held = {}
    for target in (*LIVE_ROUTES, *durable):
        got, forwarded = world.front(target)
        assert got.status == 200, (target, got)
        assert not forwarded, target
        held[target] = got
    assert next(r for r in held[LISTS].json["conversations"]
                if r["id"] == conversation)["live_executions"] == 1
    world.relay.blocked = False
    assert held[LISTS].body == with_row(world.python(LISTS).body, conversation,
                                        lambda row: row.update(live_executions=1))
    for target in durable:
        assert held[target].comparable == world.python(target).comparable, target


def test_what_a_dispatcher_said_goes_with_its_relay_connection(world):
    """What replaced the discarded snapshot: a dispatcher that goes (its relay connection closed)
    takes what it said with it, and a new one's word is what is held."""
    conversation, participant, _ = busiest(world)
    gone = live_relay.Told(FRONT, SECRET)
    try:
        gone.tell({"instances": [], "runs": [], "active": [execution(conversation, participant)]})
        ours, forwarded = world.front(LISTS)
        assert not forwarded
        assert next(r for r in ours.json["conversations"]
                    if r["id"] == conversation)["live_executions"] == 1
    finally:
        gone.close()
    deadline = time.monotonic() + 10
    while True:
        ours, forwarded = world.front(LISTS)
        if next(r for r in ours.json["conversations"] if r["id"] == conversation)["live_executions"] == 0:
            break
        assert time.monotonic() < deadline, "what the closed connection said is still held"
        time.sleep(0.05)
    for target in LIVE_ROUTES:
        world.answered_same(target)


# -- coherence -----------------------------------------------------------------------------------


def test_a_moved_record_whose_overlay_changes_nothing_does_not_forward(world):
    for target in LIVE_ROUTES:
        world.move_the_record()
        world.answered_same(target)


def test_the_dispatchers_end_is_answered_at_once(world):
    """What replaced the correcting reread after the end window: no poll is older than the record,
    so the count the dispatcher tells is answered as it is told, before and after its end."""
    conversation, participant, _ = busiest(world)
    world.tell(active=[execution(conversation, participant)])
    ours, forwarded = world.front(LISTS)
    assert not forwarded
    assert next(r for r in ours.json["conversations"] if r["id"] == conversation)["live_executions"] == 1
    world.move_the_record()
    world.tell()
    ours = world.answered_same(LISTS)
    assert next(r for r in ours.json["conversations"] if r["id"] == conversation)["live_executions"] == 0


def test_nothing_was_written_by_reading(world):
    query = ("SELECT (SELECT MAX(seq) FROM entry), (SELECT MAX(seq) FROM operational),"
             " (SELECT MAX(seq) FROM delivery)")
    before = rows(world.brain, query)
    for target in (*LIVE_ROUTES, *DURABLE):
        world.fetch(FRONT, target)
    assert rows(world.brain, query) == before
