"""A Rust front serving one Brain COPY's write door, for the M2 door tests.

The real `mentis-server` binary, with `MENTIS_WRITE_DOOR=rust` and a boot
secret, on a free loopback port. Its upstream is a port nothing listens on: no
Python is behind it, and only its own `/private/write` is asked."""

from __future__ import annotations

import os
import secrets
import socket
import subprocess
import tempfile
import time
import urllib.request
from pathlib import Path

REPO = Path(__file__).resolve().parent.parent


def _target() -> Path:
    return Path(os.environ.get("CARGO_TARGET_DIR") or REPO / "target")


#: The builds this process has brought up to date: once each, so a test never starts a front
#: built from older source (an exe left from another commit answers the door it knew, not this one).
_BUILT: set[Path] = set()


def front_exe(probe: bool = False) -> Path:
    """The release build of `mentis-server`; with `probe`, the
    `write-door-probe` build, kept in its own target directory. Built from this checkout the first
    time each is asked for (Cargo does nothing when it is current), not only when missing."""
    target = _target() / "probe" if probe else _target()
    exe = target / "release" / ("mentis-server.exe" if os.name == "nt" else "mentis-server")
    if target not in _BUILT:
        cmd = ["cargo", "build", "--release", "-p", "mentis-server", "--bin", "mentis-server",
               "--target-dir", str(target)]
        if probe:
            cmd += ["--features", "write-door-probe"]
        subprocess.run(cmd, cwd=REPO, check=True)
        _BUILT.add(target)
    return exe


def free_port() -> int:
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


class Front:
    def __init__(self, root, *, probe: bool = False, env: dict | None = None,
                 secret: str | None = None):
        self.root = Path(root)
        self.secret = secret or secrets.token_hex(16)
        self.probe, self.extra = probe, dict(env or {})
        self.proc = None
        self.port = None
        self.dist = tempfile.mkdtemp(prefix="m2-dist-")

    @property
    def at(self) -> str:
        return f"127.0.0.1:{self.port}"

    def start(self, port: int | None = None):
        self.port = port or free_port()
        env = {**os.environ, "MENTIS_BOOT_SECRET": self.secret,
               "MENTIS_WRITE_DOOR": "rust", **self.extra}
        self.proc = subprocess.Popen(
            [str(front_exe(self.probe)), str(self.root), "--host", "127.0.0.1",
             "--workspace", str(self.root),
             "--port", str(self.port), "--upstream", f"http://127.0.0.1:{free_port()}",
             "--dist", self.dist, "--mars", "no-mars-here"],
            env=env, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)
        until = time.monotonic() + 30
        while time.monotonic() < until:
            if self.proc.poll() is not None:
                raise RuntimeError("the front exited: "
                                   + self.proc.stderr.read().decode("utf-8", "replace"))
            if self.ready():
                return self
            time.sleep(0.05)
        raise RuntimeError("the front's write door didn't open")

    def ready(self) -> bool:
        req = urllib.request.Request(
            f"http://{self.at}/private/write", data=b"", method="POST",
            headers={"X-Mentis-Boot-Secret": self.secret})
        try:
            with urllib.request.urlopen(req, timeout=2) as r:
                return r.status == 200
        except Exception:                                  # noqa: BLE001
            return False

    def kill(self):
        if self.proc is not None and self.proc.poll() is None:
            self.proc.kill()
            self.proc.wait()
        self.proc = None

    def stop(self):
        """As the launcher stops it: `/private/stop`, then the drain; killed
        only if it doesn't end. A clean stop leaves no `-wal` or `-shm`."""
        if self.proc is None or self.proc.poll() is not None:
            self.proc = None
            return
        req = urllib.request.Request(
            f"http://{self.at}/private/stop", data=b"", method="POST",
            headers={"X-Mentis-Boot-Secret": self.secret})
        try:
            urllib.request.urlopen(req, timeout=5).close()
            self.proc.wait(timeout=40)
        except Exception:                                  # noqa: BLE001
            pass
        self.kill()

    def env(self) -> dict:
        """What a Store needs to write through this front."""
        return {"MENTIS_WRITE_DOOR": "rust", "MENTIS_WRITE_DOOR_AT": self.at,
                "MENTIS_BOOT_SECRET": self.secret}
