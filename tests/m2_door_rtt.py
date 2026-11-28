"""Measure the write door's round trip: `python -m tests.m2_door_rtt`.

On a new Brain copy behind a real front: begin+commit of an empty transaction,
one `SELECT 1` inside a transaction, one act appended, and the same act through
a local `Store`. Prints microseconds (p50/p95) per thing. Removes everything."""

from __future__ import annotations

import json
import os
import shutil
import statistics
import tempfile
import time
from pathlib import Path

from tests import test_m2_writer_parity as parity
from tests.m2_front import Front


def _q(xs):
    xs = sorted(xs)
    return {"p50": round(xs[len(xs) // 2]), "p95": round(xs[int(len(xs) * 0.95)])}


def main(n=2000):
    from mentis.api import create_corpus
    work = Path(tempfile.mkdtemp(prefix="m2-rtt-"))
    try:
        src = work / "src"
        c = create_corpus(str(src))
        getattr(c, "close", lambda: None)()
        local, door = parity._copy(src / "corpus.db", work / "l"), parity._copy(src / "corpus.db", work / "d")
        from mentis.spine.store import Store
        out = {}
        s = Store(str(local), access="write")
        t = []
        for k in range(n):
            a = time.perf_counter()
            s.append_operational({"id": f"opr-aa{k:010x}", "at": 1.5, "actor": "o", "act": "probe"})
            t.append((time.perf_counter() - a) * 1e6)
        s.close()
        out["local: one act"] = _q(t)
        front = Front(door).start()
        os.environ.update(front.env())
        try:
            s = Store(str(door), access="write")
            for name, body in [
                ("door: empty transaction", lambda k: None),
                ("door: one SELECT 1 inside", lambda k: s._conn.execute("SELECT 1").fetchone()),
                ("door: one act", lambda k: s.append_operational(
                    {"id": f"opr-bb{k:010x}", "at": 1.5, "actor": "o", "act": "probe"})),
            ]:
                t = []
                for k in range(n):
                    a = time.perf_counter()
                    with s.write():
                        body(k)
                    t.append((time.perf_counter() - a) * 1e6)
                out[name] = _q(t)
            s.close()
        finally:
            front.kill()
            for k in ("MENTIS_WRITE_DOOR", "MENTIS_WRITE_DOOR_AT"):
                os.environ.pop(k, None)
        print(json.dumps(out, indent=1))
        return out
    finally:
        shutil.rmtree(work, ignore_errors=True)


if __name__ == "__main__":
    main()
