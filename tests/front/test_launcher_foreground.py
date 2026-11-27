"""`mentis-launch --foreground`, POSIX: a service manager's main process (contracts/launcher.md,
"`--foreground`"), against stand-ins.

It says ready (stdout and `READY=1` on `$NOTIFY_SOCKET`), stops the front by its planned stop and
then Python by SIGTERM when it is asked to stop, leaves nothing of either running, and exits 0;
when either process exits by itself it stops the other and exits 1; a stop asked for while
starting is a refusal, exit 3, with nothing left. It restarts nothing.

Linux only (it uses /proc and process groups); skipped elsewhere and when no launcher is built.
`MENTIS_LAUNCH_EXE` names the binary; by default this clone's release, then debug, build.
"""

from __future__ import annotations

import json
import os
import pathlib
import shutil
import signal
import socket
import subprocess
import sys
import time

import pytest

REPO = pathlib.Path(__file__).resolve().parent.parent.parent
STANDIN = pathlib.Path(__file__).with_name("foreground_standin.py")


def _launcher() -> pathlib.Path | None:
    named = os.environ.get("MENTIS_LAUNCH_EXE")
    if named:
        return pathlib.Path(named)
    for build in ("release", "debug"):
        path = REPO / "target" / build / "mentis-launch"
        if path.is_file():
            return path
    return None


LAUNCH = _launcher()
pytestmark = [
    pytest.mark.skipif(not sys.platform.startswith("linux"), reason="POSIX --foreground; Linux /proc"),
    pytest.mark.skipif(LAUNCH is None, reason="no mentis-launch built (cargo build -p mentis-server)"),
]


def free_port() -> int:
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


def alive(pid: int) -> bool:
    try:
        stat = pathlib.Path(f"/proc/{pid}/stat").read_text()
    except OSError:
        return False
    return stat.rsplit(")", 1)[1].split()[0] != "Z"


def port_free(port: int) -> bool:
    try:
        socket.create_server(("127.0.0.1", port)).close()
        return True
    except OSError:
        return False


class Rig:
    def __init__(self, root: pathlib.Path, **behaviour):
        self.root = root
        self.dir = root / "standin"
        self.brain = root / "brain"
        self.code = root / "code"
        self.run_dir = root / "run"
        web = self.code / "mentis" / "web"
        for d in (web, self.brain, self.dir, root / "ws"):
            d.mkdir(parents=True)
        (self.code / "mentis" / "__init__.py").write_text("")
        (web / "__init__.py").write_text("")
        shutil.copy(STANDIN, web / "__main__.py")
        shutil.copy(STANDIN, self.brain / "__main__.py")
        (self.dir / "behaviour.json").write_text(json.dumps(behaviour))
        self.port, self.private = free_port(), free_port()
        self.proc: subprocess.Popen | None = None

    def start(self, env_extra: dict | None = None) -> subprocess.Popen:
        env = {**os.environ, "MENTIS_STANDIN_DIR": str(self.dir), "PYTHONDONTWRITEBYTECODE": "1",
               **(env_extra or {})}
        env.pop("MENTIS_BOOT_SECRET", None)
        self.proc = subprocess.Popen(
            [str(LAUNCH), str(self.brain), "--port", str(self.port), "--private-port",
             str(self.private), "--workspace", str(self.root / "ws"), "--python", sys.executable,
             "--code", str(self.code), "--front", sys.executable, "--dist", str(self.root / "dist"),
             "--run-dir", str(self.run_dir), "--foreground"],
            stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE, env=env)
        return self.proc

    def wait_ready(self, limit: float = 30) -> None:
        deadline = time.monotonic() + limit
        while not (self.run_dir / "launch.json").exists():
            assert self.proc.poll() is None, self.proc.communicate()
            assert time.monotonic() < deadline, "never ready"
            time.sleep(0.05)

    def events(self, who=None, what=None) -> list[dict]:
        path = self.dir / "events.jsonl"
        lines = [json.loads(x) for x in path.read_text().splitlines()] if path.exists() else []
        return [e for e in lines if who in (None, e["who"]) and what in (None, e["what"])]

    def every_pid(self) -> set[int]:
        pids = {e["pid"] for e in self.events()} | {e["child"] for e in self.events() if e.get("child")}
        return pids

    def finish(self, limit: float = 20) -> tuple[int, str, str]:
        out, err = self.proc.communicate(timeout=limit)
        return self.proc.returncode, out.decode(), err.decode()

    def nothing_left(self) -> None:
        deadline = time.monotonic() + 5
        while True:
            left = {pid for pid in self.every_pid() if alive(pid)}
            if not left or time.monotonic() > deadline:
                break
            time.sleep(0.1)
        assert not left, f"still running: {left}"
        assert port_free(self.port) and port_free(self.private)

    def kill_all(self) -> None:
        for pid in self.every_pid() | ({self.proc.pid} if self.proc else set()):
            try:
                os.kill(pid, signal.SIGKILL)
            except OSError:
                pass


@pytest.fixture
def rig(tmp_path):
    made = []

    def make(**behaviour):
        made.append(Rig(tmp_path / f"rig{len(made)}", **behaviour))
        return made[-1]

    yield make
    for r in made:
        r.kill_all()


def test_sigterm_stops_the_front_then_python_and_leaves_nothing(rig):
    r = rig()
    r.start()
    r.wait_ready()
    state = json.loads((r.run_dir / "launch.json").read_text())
    # Both in the launcher's session, each its own group: a terminal's Ctrl-C reaches the launcher.
    for side in ("front", "python"):
        pid = state[side]["pid"]
        assert os.getpgid(pid) == pid
        assert os.getsid(pid) == os.getsid(r.proc.pid)
    r.proc.send_signal(signal.SIGTERM)
    code, out, err = r.finish()
    assert code == 0, err
    assert "Mentis on http://127.0.0.1:" in out
    # The journal hears what they say: the log writer echoes to the launcher's stdout.
    assert "python stand-in on" in out and "front stand-in on" in out
    stop, = r.events("front", "stop")
    term, = r.events("python", "sigterm")
    assert stop["at"] < term["at"], "the front drains before Python is stopped"
    r.nothing_left()
    assert not (r.run_dir / "launch.json").exists()
    started = r.events("python", "started")[0]
    assert started["unbuffered"] == "1"


def test_sigint_is_a_stop_too(rig):
    r = rig()
    r.start()
    r.wait_ready()
    r.proc.send_signal(signal.SIGINT)
    code, _, err = r.finish()
    assert code == 0, err
    r.nothing_left()


@pytest.mark.parametrize("dies", ["python", "front"])
def test_either_exiting_by_itself_stops_the_other_and_exits_1(rig, dies):
    r = rig()
    r.start()
    r.wait_ready()
    state = json.loads((r.run_dir / "launch.json").read_text())
    os.kill(state[dies]["pid"], signal.SIGKILL)
    code, _, err = r.finish()
    assert code == 1, err
    assert "exited by itself" in err
    if dies == "python":
        assert r.events("front", "stop"), "the front was stopped in order"
    else:
        assert r.events("python", "sigterm"), "Python was stopped in order"
    # Python's own child (MARS's place) goes with its group even when Python was SIGKILLed.
    r.nothing_left()


def test_ready_and_stopping_are_told_to_notify_socket(rig, tmp_path):
    path = tmp_path / "notify.sock"
    sock = socket.socket(socket.AF_UNIX, socket.SOCK_DGRAM)
    sock.bind(str(path))
    sock.settimeout(30)
    try:
        r = rig()
        r.start({"NOTIFY_SOCKET": str(path)})
        ready = sock.recv(4096).decode()
        assert ready.startswith("READY=1\n") and f"MAINPID={r.proc.pid}" in ready
        assert (r.run_dir / "launch.json").exists(), "ready only once launch.json says so"
        # Only the launcher talks to the service manager.
        assert all(e["notify_socket"] is None for e in r.events(what="started"))
        r.proc.send_signal(signal.SIGTERM)
        assert sock.recv(4096).decode() == "STOPPING=1"
        code, _, err = r.finish()
        assert code == 0, err
    finally:
        sock.close()


def test_a_stop_while_starting_is_a_refusal_with_nothing_left(rig):
    r = rig(python_delay=5)
    r.start()
    deadline = time.monotonic() + 10
    while not r.events("python", "started"):
        assert time.monotonic() < deadline
        time.sleep(0.05)
    r.proc.send_signal(signal.SIGTERM)
    code, _, err = r.finish()
    assert code == 3, err
    assert "asked to stop" in err
    r.nothing_left()
    assert not (r.run_dir / "launch.starting.json").exists()


def test_a_second_foreground_launch_on_the_same_ports_is_refused(rig):
    r = rig()
    r.start()
    r.wait_ready()
    again = subprocess.run(
        [str(LAUNCH), str(r.brain), "--port", str(r.port), "--private-port", str(r.private),
         "--workspace", str(r.root / "ws"), "--python", sys.executable, "--code", str(r.code),
         "--front", sys.executable, "--dist", str(r.root / "dist"), "--run-dir",
         str(r.root / "run2"), "--foreground"],
        capture_output=True, text=True, timeout=30, stdin=subprocess.DEVNULL,
        env={**os.environ, "MENTIS_STANDIN_DIR": str(r.dir)})
    assert again.returncode == 3 and "in use" in again.stderr
    assert r.proc.poll() is None, "the first is untouched"
    r.proc.send_signal(signal.SIGTERM)
    assert r.finish()[0] == 0
