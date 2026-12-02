"""M2: Python's `Store` writing through the one write door (the front's Rust writer).

- Byte parity: the 522-transaction parity corpus (`test_m2_writer_parity.sequence`)
  applied by `Store` writing locally into one copy, and by `Store` writing through the
  door into another. Every table equal, history included; both verifiers accept.
- The same exceptions as a local `Store`, and nothing left of a failed write.
- No fallback: with the setting on and no door, a write fails and nothing is written.
- The front killed mid-transaction, and under load: every acknowledged write is there,
  every failed one isn't, nothing torn; a new front takes over.
- A lost commit answer is confirmed, never "maybe".
- Retry after a lost response, with op keys (owner, 2026-11-28): (a) cancelled before
  its commit, the retry commits once; (b) committed and the answer lost, the retry is
  replayed and writes nothing; (c) without a key, a resend is a second write, as today.
- Python writers in several processes share the one writer fairly.

Brain copies only (backup API from a read-only connection), removed afterwards. The front
is the real `mentis-server` (`tests/m2_front.py`).
"""

from __future__ import annotations

import json
import os
import shutil
import sqlite3
import statistics
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path

import pytest

from tests import test_m2_writer_parity as parity
from tests.m2_front import Front

REPO = Path(__file__).resolve().parent.parent


@pytest.fixture
def base(tmp_path):
    """The copy everything starts from: of `MENTIS_M2_BRAIN`, else a new Brain."""
    src = tmp_path / "source"
    given = os.environ.get("MENTIS_M2_BRAIN")
    if given:
        parity._copy(Path(given) / "corpus.db", src)
    else:
        from mentis.api import create_corpus
        c = create_corpus(str(src))
        getattr(c, "close", lambda: None)()
    return src


def _copy(base: Path, to: Path) -> Path:
    return parity._copy(base / "corpus.db", to)


@pytest.fixture
def door_env(monkeypatch):
    """Point Stores opened after this at `front`."""
    def point(front: Front):
        for k, v in front.env().items():
            monkeypatch.setenv(k, v)
    yield point


def _store(root):
    from mentis.conversation.erasure import Guard
    from mentis.spine.store import Store
    s = Store(str(root), access="write")
    s.write_guard = Guard(s)
    return s


def _group(s, tag: str, k: int):
    """One transaction: an entry, a delivery, an act naming it."""
    e = f"ent-dd{tag}{k:08x}"[:16]
    with s.write():
        s.append_entry({"id": e, "family": "entry",
                        "definition": {"name": "contribution", "version": 1},
                        "body": {"parts": [{"type": "text", "text": f"k {k}"}]},
                        "attributed_to": "owner", "written_by": "m2-door",
                        "recorded_at": 1795000000.25 + k})
        s.append_delivery({"id": f"dlv-dd{tag}{k:08x}"[:16], "execution": f"exe-{k:012x}",
                           "mechanism": "mcp", "at": 1795000000.5 + k,
                           "material": {"turn": e}, "operation_ok": True})
        s.append_operational({"id": f"opr-dd{tag}{k:08x}"[:16], "at": 1795000000.75 + k,
                              "actor": "owner", "act": "turn-said", "turn": e,
                              "about": [e], "detail": {"k": k}})
    return e


def _held(root, tag: str) -> dict:
    c = sqlite3.connect(f"file:{(Path(root) / 'corpus.db').as_posix()}?mode=ro", uri=True)
    try:
        out = {}
        for t in ("entry", "operational", "delivery"):
            for (i,) in c.execute(f"SELECT id FROM {t} WHERE id GLOB '???-dd{tag}*'"):
                out.setdefault(i[4:], set()).add(t)
        return out
    finally:
        c.close()


# -- parity ------------------------------------------------------------------------

def test_store_through_the_door_writes_what_store_writes_locally(base, tmp_path,
                                                                 monkeypatch, door_env):
    local, door = _copy(base, tmp_path / "local"), _copy(base, tmp_path / "door")
    txs = parity.sequence(parity.conversations_in(base / "corpus.db"), groups=500)
    assert len(txs) == 522
    monkeypatch.delenv("MENTIS_WRITE_DOOR", raising=False)
    local_answers = parity.apply_python(local, txs)
    front = Front(door).start()
    try:
        door_env(front)
        door_answers = parity.apply_python(door, txs)
    finally:
        front.kill()
    monkeypatch.delenv("MENTIS_WRITE_DOOR", raising=False)
    assert door_answers == local_answers
    assert parity.digests(local / "corpus.db") == parity.digests(door / "corpus.db"), \
        parity.first_difference(local / "corpus.db", door / "corpus.db")
    for root in (local, door):
        assert parity.verify_python(root)["intact"]
        assert parity.verify_rust(root)["intact"]


# -- errors and refusals -------------------------------------------------------------

def test_a_failed_write_raises_as_store_does_and_leaves_nothing(base, tmp_path, door_env):
    root = _copy(base, tmp_path / "b")
    front = Front(root).start()
    try:
        door_env(front)
        s = _store(root)
        try:
            e = _group(s, "a0", 1)
            with pytest.raises(sqlite3.IntegrityError) as dup:
                _group(s, "a0", 1)
            assert "UNIQUE constraint failed" in str(dup.value) \
                or "append-only" in str(dup.value)
            with pytest.raises(sqlite3.IntegrityError):
                with s.write():
                    s.append_operational({"id": "opr-has/slash", "at": 1.0, "actor": "o",
                                          "act": "probe"})
            with pytest.raises(RuntimeError):
                with s.write():
                    s.append_operational({"id": "opr-dda0ffffffff", "at": 1.0,
                                          "actor": "o", "act": "probe"})
                    raise RuntimeError("the caller's own failure")
            held = _held(root, "a0")
            assert list(held) == [e[4:]] and held[e[4:]] == {"entry", "operational",
                                                              "delivery"}
            # the local connection cannot write: there is no second writer
            with pytest.raises(sqlite3.OperationalError):
                s._conn._real.execute("INSERT INTO scratch_setting VALUES ('x', 'y')")
        finally:
            s.close()
    finally:
        front.kill()


def test_no_door_means_no_write_and_no_fallback(base, tmp_path, monkeypatch):
    from mentis.spine.writedoor import WriteDoorUnavailable
    root = _copy(base, tmp_path / "b")
    before = parity.digests(root / "corpus.db")
    monkeypatch.setenv("MENTIS_WRITE_DOOR", "rust")
    monkeypatch.setenv("MENTIS_WRITE_DOOR_AT", f"127.0.0.1:{_dead_port()}")
    s = _store(root)
    try:
        with pytest.raises(WriteDoorUnavailable):
            _group(s, "b0", 1)
    finally:
        s.close()
    assert parity.digests(root / "corpus.db") == before


def test_a_front_serving_another_brain_refuses_the_write(base, tmp_path, door_env):
    from mentis.spine.writedoor import WriteDoorUnavailable
    served, other = _copy(base, tmp_path / "served"), _copy(base, tmp_path / "other")
    # another Brain entirely: a new one, with its own corpus id
    from mentis.api import create_corpus
    other_brain = tmp_path / "new"
    c = create_corpus(str(other_brain))
    getattr(c, "close", lambda: None)()
    front = Front(served).start()
    try:
        door_env(front)
        before = (parity.digests(served / "corpus.db"),
                  parity.digests(other_brain / "corpus.db"))
        s = _store(other_brain)
        try:
            with pytest.raises(WriteDoorUnavailable, match="another Brain"):
                _group(s, "f0", 1)
        finally:
            s.close()
        assert (parity.digests(served / "corpus.db"),
                parity.digests(other_brain / "corpus.db")) == before
    finally:
        front.kill()


def _dead_port() -> int:
    from tests.m2_front import free_port
    return free_port()


# -- the front killed ----------------------------------------------------------------

def test_front_killed_inside_a_transaction_fails_it_cleanly(base, tmp_path, door_env):
    from mentis.spine.writedoor import WriteDoorUnavailable
    root = _copy(base, tmp_path / "b")
    front = Front(root).start()
    door_env(front)
    s = _store(root)
    try:
        with pytest.raises(WriteDoorUnavailable):
            with s.write():
                s.append_operational({"id": "opr-ddc000000001", "at": 1.0, "actor": "o",
                                      "act": "probe"})
                front.kill()
                s.append_operational({"id": "opr-ddc000000002", "at": 1.0, "actor": "o",
                                      "act": "probe"})
        assert _held(root, "c0") == {}
        with pytest.raises(WriteDoorUnavailable):
            _group(s, "c0", 3)                 # restarting: fails, never a second writer
        front.start(front.port)
        _group(s, "c0", 4)
        assert list(_held(root, "c0")) == ["ddc000000004"]
    finally:
        s.close()
        front.kill()


def test_front_killed_under_load_loses_nothing_acknowledged(base, tmp_path, door_env):
    from mentis.spine.writedoor import WriteDoorUnavailable
    root = _copy(base, tmp_path / "b")
    front = Front(root).start()
    door_env(front)
    s = _store(root)
    acked, failed, other = [], [], []
    stop = threading.Event()

    def write():
        k = 0
        while not stop.is_set() and k < 3000:
            try:
                _group(s, "d0", k)
                acked.append(k)
            except WriteDoorUnavailable:
                failed.append(k)
            except Exception as e:                       # noqa: BLE001
                other.append(repr(e))
            k += 1

    t = threading.Thread(target=write)
    t.start()
    try:
        for _ in range(3):
            time.sleep(0.4)
            front.kill()
            time.sleep(0.1)
            front.start(front.port)
        time.sleep(0.3)
    finally:
        stop.set()
        t.join()
        s.close()
        front.kill()
    assert not other, other[:3]
    held = _held(root, "d0")
    torn = [k for k, ts in held.items() if len(ts) != 3]
    assert not torn
    have = {int(k[4:], 16) for k in held}
    assert set(acked) <= have, "an acknowledged write is missing"
    assert not (set(failed) & have), "a write reported failed is in the record"
    assert failed, "the kills were not seen"
    assert parity.verify_python(root)["intact"] and parity.verify_rust(root)["intact"]


# -- a lost commit answer, and retries ------------------------------------------------

def _keyed(corpus, cv, key, n, log):
    from mentis import opkeys

    def run(call):
        aid = cv.record_act(actor="owner", act="m2-probe", detail={"n": call["n"]})
        log.append(aid)
        return {"act": aid}

    args = {"n": n} if key is None else {"n": n, "op_key": key}
    if key is None:
        return run(args)
    return opkeys.keyed(corpus, cv, participant="owner", op="m2_probe", args=args, run=run)


def _probes(root) -> list:
    c = sqlite3.connect(f"file:{(Path(root) / 'corpus.db').as_posix()}?mode=ro", uri=True)
    try:
        return [json.loads(d)["n"] for (d,) in c.execute(
            "SELECT detail FROM operational WHERE act = 'm2-probe' ORDER BY seq")]
    finally:
        c.close()


def test_retry_after_a_lost_response(base, tmp_path, door_env, monkeypatch):
    from mentis.api import conversations, open_corpus
    from mentis.spine.writedoor import WriteDoorUnavailable
    root = _copy(base, tmp_path / "b")
    front = Front(root).start()
    door_env(front)
    corpus = open_corpus(str(root), access="write")
    cv = conversations(corpus)
    log: list = []
    try:
        # (a) CANCELLED BEFORE ITS COMMIT: the front dies inside the transaction
        from mentis import opkeys
        real = opkeys.remember

        def dies_first(*a, **kw):
            front.kill()
            return real(*a, **kw)
        monkeypatch.setattr(opkeys, "remember", dies_first)
        with pytest.raises(WriteDoorUnavailable):
            _keyed(corpus, cv, "key-a", 1, log)
        monkeypatch.setattr(opkeys, "remember", real)
        assert _probes(root) == []
        front.start(front.port)
        first = _keyed(corpus, cv, "key-a", 1, log)
        again = _keyed(corpus, cv, "key-a", 1, log)
        assert again["replayed"] is True and again["act"] == first["act"]
        assert _probes(root) == [1], "the retry committed exactly once"
        front.kill()

        # (b) COMMITTED, ITS ANSWER LOST: the probe front closes before answering a commit
        lossy = Front(root, probe=True, secret=front.secret,
                      env={"MENTIS_WRITE_DOOR_PROBE_LOSE_COMMIT": "1"}).start(front.port)
        got = _keyed(corpus, cv, "key-b", 2, log)      # confirmed from the record
        lossy.kill()
        front.start(front.port)
        retried = _keyed(corpus, cv, "key-b", 2, log)
        assert retried["replayed"] is True and retried["act"] == got["act"]
        assert _probes(root) == [1, 2], "the replay wrote nothing"

        # (c) WITHOUT A KEY a resend is a new write, as it is today
        _keyed(corpus, cv, None, 3, log)
        _keyed(corpus, cv, None, 3, log)
        assert _probes(root) == [1, 2, 3, 3]
    finally:
        getattr(corpus, "close", lambda: None)()
        front.kill()


def test_a_lost_commit_answer_is_confirmed_not_guessed(base, tmp_path, door_env):
    root = _copy(base, tmp_path / "b")
    front = Front(root, probe=True, env={"MENTIS_WRITE_DOOR_PROBE_LOSE_COMMIT": "1"}).start()
    door_env(front)
    s = _store(root)
    try:
        for k in range(20):
            _group(s, "e0", k)       # every commit's answer is lost; each is confirmed
    finally:
        s.close()
        front.kill()
    held = _held(root, "e0")
    assert len(held) == 20 and all(len(t) == 3 for t in held.values())


# -- several Python writers, one writer ------------------------------------------------

WRITER = r"""
import json, os, sys, time
sys.path.insert(0, sys.argv[1])
from mentis.spine.store import Store
root, tag, secs, gate = sys.argv[2], sys.argv[3], float(sys.argv[4]), sys.argv[5]
s = Store(root, access="write")
# A common start: every writer is open before any writes, so each one's window is the same window.
open(os.path.join(gate, "ready-" + tag), "w").close()
waited = time.monotonic() + 300
while not os.path.exists(os.path.join(gate, "go")):
    if time.monotonic() > waited:
        sys.exit("no start signal")
    time.sleep(0.001)
lat, n, errors = [], 0, 0
until = time.monotonic() + secs
while time.monotonic() < until:
    t = time.perf_counter()
    e = f"ent-dd{tag}{n:08x}"
    try:
        with s.write():
            s.append_entry({"id": e, "family": "entry", "definition": {"name": "contribution", "version": 1},
                            "body": {"parts": [{"type": "text", "text": "x"}]}, "attributed_to": "o",
                            "recorded_at": time.time()})
            s.append_delivery({"id": f"dlv-dd{tag}{n:08x}", "execution": f"exe-{n:012x}", "mechanism": "mcp",
                               "at": time.time(), "material": {"turn": e}, "operation_ok": True})
            s.append_operational({"id": f"opr-dd{tag}{n:08x}", "at": time.time(), "actor": "o",
                                  "act": "turn-said", "turn": e, "about": [e], "detail": {}})
        lat.append((time.perf_counter() - t) * 1e6)
    except Exception as exc:
        errors += 1
    n += 1
s.close()
print(json.dumps({"commits": len(lat), "errors": errors, "lat": lat}))
"""


def _run_writers(root, n, secs, env):
    """`n` writer processes for `secs` each, from one common start. Without it each writer's window
    began when its own interpreter had started, so on Windows (slow process start) the first and the
    last ran partly alone and their larger shares read as unfairness of the door (RC 63747944)."""
    gate = Path(tempfile.mkdtemp(prefix="m2-gate-"))
    procs = [subprocess.Popen([sys.executable, "-c", WRITER, str(REPO), str(root),
                               f"{(n << 4) + p:02x}", str(secs), str(gate)],
                              env={**os.environ, **env}, stdout=subprocess.PIPE, text=True)
             for p in range(n)]
    try:
        until = time.monotonic() + 300
        while len(list(gate.glob("ready-*"))) < n:
            assert all(p.poll() is None for p in procs), "a writer ended before the start"
            assert time.monotonic() < until, "the writers never all opened"
            time.sleep(0.01)
    finally:
        (gate / "go").touch()
    out = [json.loads(p.communicate()[0]) for p in procs]
    shutil.rmtree(gate, ignore_errors=True)
    return out


def _summary(out):
    lat = sorted(x for o in out for x in o["lat"])
    q = lambda p: round(lat[min(len(lat) - 1, int(p * (len(lat) - 1)))]) if lat else 0
    shares = [o["commits"] for o in out]
    return {"commits": sum(shares), "shares": shares, "errors": sum(o["errors"] for o in out),
            "p50_us": q(0.5), "p95_us": q(0.95), "p99_us": q(0.99),
            "max_us": round(lat[-1]) if lat else 0,
            "fairness_min_over_max": round(min(shares) / max(shares), 2) if max(shares) else 0}


def test_python_writers_through_the_door_share_it_fairly(base, tmp_path):
    secs = float(os.environ.get("M2_DOOR_SECONDS", "4"))
    local_root, door_root = _copy(base, tmp_path / "local"), _copy(base, tmp_path / "door")
    plain = {k: v for k, v in os.environ.items() if not k.startswith("MENTIS_WRITE_DOOR")}
    results = {}
    for n in (1, 4, 8):
        os.environ.clear()
        os.environ.update(plain)
        results[f"local x{n}"] = _summary(_run_writers(local_root, n, secs, {}))
        front = Front(door_root).start()
        try:
            results[f"door x{n}"] = _summary(_run_writers(door_root, n, secs, front.env()))
        finally:
            front.kill()
    os.environ.clear()
    os.environ.update(plain)
    out = os.environ.get("M2_DOOR_OUT")
    if out:
        Path(out).write_text(json.dumps(results, indent=1), encoding="utf-8")
    print(json.dumps(results, indent=1))
    for name, r in results.items():
        assert r["errors"] == 0, (name, r)
    assert results["door x8"]["fairness_min_over_max"] >= 0.5, results["door x8"]
    for root in (local_root, door_root):
        assert parity.verify_python(root)["intact"] and parity.verify_rust(root)["intact"]
