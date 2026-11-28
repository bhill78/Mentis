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

import pytest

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


def pytest_configure(config):
    if writedoor.enabled():
        writedoor.ADDRESS_FOR = _address_for
        os.environ["MENTIS_BOOT_SECRET"] = SECRET


@pytest.fixture(autouse=True)
def _door_fronts_end_with_their_test():
    yield
    if not writedoor.enabled():
        return
    with _lock:
        fronts = list(_fronts.values())
        _fronts.clear()
    for f in fronts:
        f.kill()
