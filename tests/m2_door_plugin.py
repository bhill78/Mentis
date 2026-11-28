"""Run ordinary Store tests with every write through the Rust write door.

    MENTIS_WRITE_DOOR=rust pytest -p tests.m2_door_plugin -n 0 tests/test_x.py

Each Brain a test writes gets its own front (`tests/m2_front.py`), started the
first time a Store opens a transaction on it and stopped at the session's end,
so every Store transaction in those tests is the front writer's. Without
`MENTIS_WRITE_DOOR=rust` this plugin does nothing.
"""

from __future__ import annotations

import json
import os
import tempfile
import threading

from mentis.spine import writedoor
from tests.m2_front import Front

import secrets

_fronts: dict[str, Front] = {}
#: one secret for every front of the session, so the environment names it once
SECRET = secrets.token_hex(16)
_lock = threading.RLock()
_starting = threading.local()


_MAP: dict[str, str] = {}
_MAP_FILE = os.path.join(tempfile.gettempdir(), f"m2-door-fronts-{os.getpid()}.json")


def _address_for(root) -> str:
    key = writedoor._key(root)
    with _lock:
        front = _fronts.get(key)
        if front is None or front.proc is None or front.proc.poll() is not None:
            _starting.on = True              # the front's own Popen is not a child's
            try:
                front = _fronts[key] = Front(key, secret=SECRET).start()
            finally:
                _starting.on = False
            # a process the test starts (a server, a crashing child) finds its Brain's
            # front in the map `MENTIS_WRITE_DOOR_AT=@<file>` names
            _MAP[key] = front.at
            with open(_MAP_FILE, "w", encoding="utf-8") as fh:
                json.dump(_MAP, fh)
        return front.at


def _stop_front(root):
    """What the owner does before an import, a restore or a migration:
    stop Mentis. Here, the test's front for that Brain."""
    with _lock:
        front = _fronts.pop(writedoor._key(root), None)
    if front is not None:
        front.stop()


def pytest_configure(config):
    if writedoor.enabled():
        writedoor.ADDRESS_FOR = _address_for
        os.environ["MENTIS_BOOT_SECRET"] = SECRET
        os.environ["MENTIS_WRITE_DOOR_AT"] = "@" + _MAP_FILE
        from mentis.spine import brainlock
        is_open, exclusive = brainlock.is_open, brainlock.exclusive

        def is_open_now(root, *a, **kw):
            _stop_front(root)
            return is_open(root, *a, **kw)

        def exclusive_now(root, *a, **kw):
            _stop_front(root)
            return exclusive(root, *a, **kw)
        brainlock.is_open, brainlock.exclusive = is_open_now, exclusive_now
        # A PROCESS A TEST STARTS on a Brain (a server, a crashing child) finds a
        # front for it: one is started for each Brain directory its arguments name
        import subprocess
        real_init = subprocess.Popen.__init__

        def popen_with_fronts(self, args, *a, **kw):
            if getattr(_starting, "on", False):
                return real_init(self, args, *a, **kw)
            for arg in (args if isinstance(args, (list, tuple)) else [args]):
                try:
                    if os.path.isfile(os.path.join(str(arg), "corpus.db")):
                        _address_for(str(arg))
                except (OSError, RuntimeError):
                    pass
            return real_init(self, args, *a, **kw)
        subprocess.Popen.__init__ = popen_with_fronts


def pytest_unconfigure(config):
    # every front ends with the session: a module's fixtures may keep a Brain
    # across tests, and a process a test starts writes through its front
    with _lock:
        fronts = list(_fronts.values())
        _fronts.clear()
    for f in fronts:
        f.stop()
