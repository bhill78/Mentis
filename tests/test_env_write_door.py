"""The release tool's out-of-process backup takes the write door when the environment's front
holds the writer (`mentis_env.write_door_env`, `tools/env/snapshot.py`).

- No `launch.json`, or a front without the door: nothing is added, so Python's local `Store`
  backs up as before.
- A front with the door: the door's address and the boot secret, read from `launch.json` once the
  door has answered. With them, `mentis.brain backup` is the writer's stepped copy, which holds no
  snapshot across the copy: it verifies, and with the front gone the same backup fails rather than
  quietly copying another way.

The front is the real `mentis-server` (`tests/m2_front.py`) on a Brain COPY, removed afterwards.
"""

from __future__ import annotations

import json
import os
import pathlib
import sqlite3
import subprocess
import sys

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parents[1] / "tools" / "env"))
import mentis_env as me  # noqa: E402

from tests import test_m2_writer_parity as parity  # noqa: E402
from tests.m2_front import Front, free_port  # noqa: E402

REPO = pathlib.Path(__file__).resolve().parents[1]


def _brain(tmp_path):
    from mentis.api import create_corpus
    src = tmp_path / "source"
    c = create_corpus(str(src))
    getattr(c, "close", lambda: None)()
    return parity._copy(src / "corpus.db", tmp_path / "brain")


def _launch(run_dir: pathlib.Path, port: int, secret: str) -> dict:
    run_dir.mkdir(parents=True, exist_ok=True)
    (run_dir / "launch.json").write_text(json.dumps(
        {"public_host": "127.0.0.1", "public_port": port, "secret": secret}), "utf-8")
    return {"run_dir": str(run_dir)}


def _backup(brain, dest, env) -> subprocess.CompletedProcess:
    clean = {k: v for k, v in os.environ.items() if not k.startswith("MENTIS_WRITE_DOOR")}
    return subprocess.run([sys.executable, "-m", "mentis.brain", "backup", str(brain), "--dest",
                           str(dest), "--portable"], cwd=REPO, env={**clean, **env},
                          capture_output=True, text=True, timeout=600)


def test_no_front_or_no_door_adds_nothing(tmp_path):
    assert me.write_door_env({"run_dir": str(tmp_path / "none")}) == {}
    # something answers on the port, but it is no door (nothing listens: a dead port)
    assert me.write_door_env(_launch(tmp_path / "run", free_port(), "s")) == {}


def test_a_front_with_the_door_is_named_and_the_backup_goes_through_it(tmp_path):
    brain = _brain(tmp_path)
    front = Front(brain).start()
    try:
        env = me.write_door_env(_launch(tmp_path / "run", front.port, front.secret))
        assert env == {"MENTIS_WRITE_DOOR": "rust", "MENTIS_WRITE_DOOR_AT": front.at,
                       "MENTIS_BOOT_SECRET": front.secret}
        # a wrong secret is no door
        assert me.write_door_env(_launch(tmp_path / "bad", front.port, "wrong")) == {}
        got = _backup(brain, tmp_path / "b1", env)
        assert got.returncode == 0, got.stderr[-800:]
        db = tmp_path / "b1" / "corpus.db"
        c = sqlite3.connect(f"file:{db.as_posix()}?mode=ro", uri=True)
        try:
            assert c.execute("PRAGMA integrity_check").fetchone()[0] == "ok"
        finally:
            c.close()
    finally:
        front.kill()
    # the same backup with the front gone fails: it went through the door, never around it
    got = _backup(brain, tmp_path / "b2", env)
    assert got.returncode != 0
    assert "write door" in (got.stderr + got.stdout)
