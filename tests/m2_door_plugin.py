"""Run ordinary Store tests with every write through the Rust write door.

    MENTIS_WRITE_DOOR=rust pytest -p tests.m2_door_plugin -n 0 tests/test_x.py

Each Brain a test writes gets its own front (`tests/m2_front.py`), started the
first time a Store opens a transaction on it and stopped at the session's end,
so every Store transaction in those tests is the front writer's. Without
`MENTIS_WRITE_DOOR=rust` this plugin does nothing.
"""

from __future__ import annotations

import os
import threading

from mentis.spine import writedoor
from tests.m2_front import Front

import secrets

_fronts: dict[str, Front] = {}
#: one secret for every front of the session, so the environment names it once
SECRET = secrets.token_hex(16)
_lock = threading.Lock()


def _address_for(root) -> str:
    key = os.path.realpath(root)
    with _lock:
        front = _fronts.get(key)
        if front is None or front.proc is None or front.proc.poll() is not None:
            front = _fronts[key] = Front(key, secret=SECRET).start()
        # a process the test starts (a server, a crashing child) writes the Brain the test
        # last wrote, through the same front
        os.environ["MENTIS_WRITE_DOOR_AT"] = front.at
        return front.at


def _stop_front(root):
    """What the owner does before an import, a restore or a migration:
    stop Mentis. Here, the test's front for that Brain."""
    with _lock:
        front = _fronts.pop(os.path.realpath(str(root)), None)
    if front is not None:
        front.stop()


def pytest_configure(config):
    if writedoor.enabled():
        writedoor.ADDRESS_FOR = _address_for
        os.environ["MENTIS_BOOT_SECRET"] = SECRET
        from mentis.spine import brainlock
        is_open, exclusive = brainlock.is_open, brainlock.exclusive

        def is_open_now(root, *a, **kw):
            _stop_front(root)
            return is_open(root, *a, **kw)

        def exclusive_now(root, *a, **kw):
            _stop_front(root)
            return exclusive(root, *a, **kw)
        brainlock.is_open, brainlock.exclusive = is_open_now, exclusive_now


def pytest_unconfigure(config):
    # every front ends with the session: a module's fixtures may keep a Brain
    # across tests, and a process a test starts writes through its front
    with _lock:
        fronts = list(_fronts.values())
        _fronts.clear()
    for f in fronts:
        f.stop()
