"""`python -m mentis.web` stops cleanly on SIGTERM, as it does on Ctrl-C (POSIX).

SIGTERM is what `systemctl stop`, `kill` and `mentis-launch --foreground` send. Before, it ended
the process at once: `.mentis.serve.json` stayed behind and the store was never closed. Now the
server takes it as Ctrl-C: it says `Mentis stopped`, exits 0, and the serve claim is gone.
Windows stops Python by `taskkill` of its tree, so this is skipped there.
"""

from __future__ import annotations

import os
import pathlib
import signal
import socket
import subprocess
import sys
import time
import urllib.request

import pytest

pytestmark = pytest.mark.skipif(sys.platform == "win32", reason="POSIX signals")

REPO = pathlib.Path(__file__).resolve().parent.parent


def free_port() -> int:
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


def test_sigterm_closes_the_brain_and_exits_0(tmp_path):
    brain = tmp_path / "brain"
    env = {**os.environ, "PYTHONUNBUFFERED": "1", "MENTIS_MARS_COMMAND": "mars-not-here stdio"}
    made = subprocess.run([sys.executable, "-m", "mentis.bootstrap", str(brain), "--owner", "dev",
                           "--no-tour"], cwd=REPO, env=env, capture_output=True, text=True,
                          timeout=300)
    assert made.returncode == 0, made.stderr
    port = free_port()
    server = subprocess.Popen([sys.executable, "-m", "mentis.web", str(brain), "--port", str(port),
                               "--workspace", str(tmp_path)], cwd=REPO, env=env,
                              stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
    try:
        deadline = time.monotonic() + 120
        while True:
            assert server.poll() is None, server.communicate()[0]
            try:
                with urllib.request.urlopen(f"http://127.0.0.1:{port}/api/server", timeout=2):
                    break
            except OSError:
                assert time.monotonic() < deadline, "never answered"
                time.sleep(0.2)
        assert (brain / ".mentis.serve.json").exists()
        server.send_signal(signal.SIGTERM)
        out, _ = server.communicate(timeout=60)
    finally:
        if server.poll() is None:
            server.kill()
    assert server.returncode == 0, out
    assert "Mentis stopped" in out
    assert not (brain / ".mentis.serve.json").exists(), "the serve claim is given up"
