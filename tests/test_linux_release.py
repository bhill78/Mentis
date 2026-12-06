"""tools/linux/mentis_linux.py: the install's layout, its checks, and update/rollback's decisions,
without building a release or running systemd (those are exercised in the VM, evidence/lifecycle).
POSIX only: symlinks and execute bits."""

from __future__ import annotations

import importlib.util
import json
import os
import pathlib
import stat
import sys

import pytest

pytestmark = pytest.mark.skipif(sys.platform == "win32", reason="the Linux install's layout")

REPO = pathlib.Path(__file__).resolve().parent.parent
spec = importlib.util.spec_from_file_location("mentis_linux", REPO / "tools" / "linux" / "mentis_linux.py")
ml = importlib.util.module_from_spec(spec)
spec.loader.exec_module(ml)


def fake_release(root: ml.Root, rid: str, schema: int = 2) -> pathlib.Path:
    top = root.release(rid)
    (top / "bin").mkdir(parents=True)
    (top / "code").mkdir()
    exe = top / "bin" / "mentis-launch"
    exe.write_text("#!/bin/sh\n")
    exe.chmod(0o755)
    (top / "code" / "x.py").write_text("x = 1\n")
    doc = {"format": 1, "id": rid, "platform": "linux-x86_64", "description": "d",
           "migration": {"schema_target": schema, "min_reader_after": schema},
           "files": ml.shared.tree_files(top)}
    ml.shared.write_json(top / "RELEASE.json", doc)
    ml.make_readonly(top)
    return top


def test_point_is_two_symlinks_and_current_names_a_release(tmp_path):
    root = ml.Root(str(tmp_path))
    fake_release(root, "r1")
    fake_release(root, "r2")
    assert root.current() is None
    root.point("r1", None)
    assert root.current() == "r1" and root.previous() is None
    root.point("r2", "r1")
    assert (root.current(), root.previous()) == ("r2", "r1")
    # Relative, so the install can be moved; and resolving it gives the release itself.
    assert os.readlink(root.current_link) == "releases/r2"
    assert root.current_link.resolve() == root.release("r2").resolve()
    assert not list(tmp_path.glob(".current.*")), "no temporary link left"


def test_verify_finds_a_changed_an_added_and_a_missing_file(tmp_path):
    root = ml.Root(str(tmp_path))
    top = fake_release(root, "r1")
    assert ml.verify(root, "r1") == []
    x = top / "code" / "x.py"
    x.chmod(0o644)
    x.write_text("x = 2\n")
    (top / "code" / "y.py").write_text("")
    (top / "bin" / "mentis-launch").unlink()
    problems = ml.verify(root, "r1")
    assert "code/x.py is changed" in problems
    assert "code/y.py was added" in problems
    assert "bin/mentis-launch is missing" in problems


def test_readonly_keeps_execute_bits(tmp_path):
    root = ml.Root(str(tmp_path))
    top = fake_release(root, "r1")
    mode = stat.S_IMODE((top / "bin" / "mentis-launch").stat().st_mode)
    assert mode & stat.S_IXUSR and not mode & (stat.S_IWUSR | stat.S_IWGRP | stat.S_IWOTH)


def test_release_ids_are_names_not_paths(tmp_path):
    root = ml.Root(str(tmp_path))
    for bad in ("", "../x", ".staging-1", "a/b"):
        with pytest.raises(ml.Refused):
            root.release(bad)


def test_service_install_writes_a_private_env_file_and_the_unit(tmp_path, monkeypatch):
    monkeypatch.setenv("XDG_CONFIG_HOME", str(tmp_path / "config"))
    monkeypatch.setenv("XDG_STATE_HOME", str(tmp_path / "state"))
    called = []
    monkeypatch.setattr(ml, "systemctl", lambda *a, **k: called.append(a))
    root = ml.Root(str(tmp_path / "install"))
    brain = tmp_path / "data" / "brain"
    a = type("A", (), dict(instance="lab", brain=str(brain), port=8790, private_port=None,
                           workspace=None, run_dir=None, env=["MARS_DATA_DIR=/m"], enable=True))
    ml.service_install(root, a)
    env = tmp_path / "config" / "mentis" / "lab.env"
    assert stat.S_IMODE(env.stat().st_mode) == 0o600
    values = ml.instance_env("lab")
    assert values["MENTIS_PRIVATE_PORT"] == "18790"
    assert values["MENTIS_RUN_DIR"] == str(tmp_path / "state" / "mentis" / "lab" / "run")
    assert values["MARS_DATA_DIR"] == "/m"
    unit = tmp_path / "config" / "systemd" / "user" / "mentis@.service"
    assert "--foreground" in unit.read_text()
    assert called == [("daemon-reload",), ("enable", "mentis@lab.service")]


def test_service_install_refuses_a_run_directory_in_the_brain(tmp_path, monkeypatch):
    monkeypatch.setenv("XDG_CONFIG_HOME", str(tmp_path / "config"))
    monkeypatch.setattr(ml, "systemctl", lambda *a, **k: None)
    brain = tmp_path / "brain"
    a = type("A", (), dict(instance="lab", brain=str(brain), port=8790, private_port=None,
                           workspace=str(tmp_path / "ws"), run_dir=str(brain / "run"), env=None,
                           enable=False))
    with pytest.raises(ml.Refused, match="never be in the Brain"):
        ml.service_install(ml.Root(str(tmp_path / "i")), a)


def test_held_runs_counts_only_open_runs_held_here(monkeypatch):
    body = {"open": [{"held_here": True, "state": "running"},
                     {"held_here": True, "state": "runtime-ended"},
                     {"held_here": False, "state": "running"}]}
    monkeypatch.setattr(ml, "_get", lambda url, timeout=10: (200, json.dumps(body).encode()))
    assert len(ml.held_runs("http://x")) == 1
    monkeypatch.setattr(ml, "_get", lambda url, timeout=10: (0, b"refused"))
    assert ml.held_runs("http://x") is None, "a stopped server holds nothing"
    monkeypatch.setattr(ml, "_get", lambda url, timeout=10: (200, b'{"why_not": "busy"}'))
    with pytest.raises(ml.Refused):
        ml.held_runs("http://x")


@pytest.mark.parametrize("code,body,words", [
    (401, b'{"error": "this is an owner operation", "kind": "OwnerAuthRequired"}', "MENTIS_OWNER_TOKEN"),
    (403, b'{"error": "no"}', "MENTIS_OWNER_TOKEN"),
    (404, b'{"error": "not found"}', "HTTP 404"),
    (503, b'{"error": "busy"}', "HTTP 503"),
    (-1, b"timed out", "did not answer"),
    (200, b"<html>", "in JSON"),
    (200, b'{"error": "x"}', "without a list"),
    (200, b"[]", "without a list"),
])
def test_an_unread_list_of_runs_is_never_an_empty_one(monkeypatch, code, body, words):
    monkeypatch.setattr(ml, "_get", lambda url, timeout=10: (code, body))
    with pytest.raises(ml.Refused, match=words):
        ml.held_runs("http://x")


def test_the_open_runs_are_read_with_the_owners_session_and_only_a_refused_connection_is_stopped(monkeypatch):
    """Against a real listener that asks for a session, as an exposed instance does."""
    import http.server
    import threading

    class Gated(http.server.BaseHTTPRequestHandler):
        def do_GET(self):
            ok = self.headers.get("Authorization") == "Bearer t0k"
            body = (b'{"open": [{"held_here": true, "state": "running"}]}' if ok else
                    b'{"error": "this is an owner operation", "kind": "OwnerAuthRequired"}')
            self.send_response(200 if ok else 401)
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

        def log_message(self, *a):
            pass

    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Gated)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    base = f"http://127.0.0.1:{server.server_address[1]}"
    try:
        monkeypatch.delenv("MENTIS_OWNER_TOKEN", raising=False)
        with pytest.raises(ml.Refused, match="HTTP 401"):
            ml.held_runs(base)
        monkeypatch.setenv("MENTIS_OWNER_TOKEN", "t0k")
        assert len(ml.held_runs(base)) == 1
    finally:
        server.shutdown()
        server.server_close()
    assert ml.held_runs(base) is None


def test_an_instance_is_asked_where_it_is_bound():
    assert ml.local_base({"MENTIS_PORT": "1"}) == "http://127.0.0.1:1"
    assert ml.local_base({"MENTIS_PORT": "1", "MENTIS_HOST": "0.0.0.0"}) == "http://127.0.0.1:1"
    assert ml.local_base({"MENTIS_PORT": "1", "MENTIS_HOST": "10.0.0.5"}) == "http://10.0.0.5:1"
    assert ml.local_base({"MENTIS_PORT": "1", "MENTIS_HOST": "::1"}) == "http://[::1]:1"


@pytest.mark.parametrize("status,ok", [("open", True), ("open-with-warning", True),
                                       ("needs-newer-mentis", False), ("needs-migrate", False)])
def test_a_rollback_target_must_open_the_brain_as_it_is(monkeypatch, status, ok):
    monkeypatch.setattr(ml, "migrate_plan",
                        lambda root, rid, brain: {"exit": 0, "doc": {"status": status}, "words": ""})
    assert ml.can_read(None, "r", "/b")[0] is ok


def test_healthy_means_the_new_release_answers(monkeypatch):
    doc = {"release": {"release": "r2"}}
    monkeypatch.setattr(ml, "_get", lambda url, timeout=10: (200, json.dumps(doc).encode()))
    assert ml.healthy("http://x", "r2") is None
    assert "not r3" in ml.healthy("http://x", "r3")
    monkeypatch.setattr(ml, "_get", lambda url, timeout=10: (503, b""))
    assert "503" in ml.healthy("http://x", "r2")


def test_the_unit_runs_the_launcher_in_the_foreground_and_restarts_nothing():
    unit = (REPO / "packaging" / "linux" / "mentis@.service").read_text()
    # automatic restart is the owner's opt-in (docs/linux-server.md)
    assert "\nRestart=no\n" in unit and "Restart=on-failure" not in unit
    for line in ("Type=notify", "NotifyAccess=main", "KillMode=mixed", "StartLimitBurst=5",
                 "EnvironmentFile=%h/.config/mentis/%i.env", "LimitNOFILE=65536"):
        assert line in unit, line
    assert "--foreground" in unit and "readlink -f" in unit


class Moves:
    """update/rollback with systemd, the Brain and the server faked: what it runs, in order."""

    def __init__(self, tmp_path, monkeypatch, healthy_ids=("r1", "r2")):
        self.calls = []
        self.root = ml.Root(str(tmp_path / "install"))
        for rid in ("r1", "r2"):
            fake_release(self.root, rid)
        self.root.point("r1", None)
        monkeypatch.setenv("XDG_CONFIG_HOME", str(tmp_path / "config"))
        env = ml.env_file("lab")
        env.parent.mkdir(parents=True)
        env.write_text("MENTIS_BRAIN=/b\nMENTIS_PORT=8790\n")
        serving = {"now": "r1"}

        def systemctl(*args, check=True, timeout=400):
            self.calls.append(("systemctl", *args))
            if args[0] == "start":
                serving["now"] = self.root.current()
            return type("R", (), {"returncode": 0, "stdout": "", "stderr": ""})

        def run(args, **kw):
            self.calls.append(("run", *[str(x) for x in args[1:]]))
            return type("R", (), {"returncode": 0, "stdout": "", "stderr": ""})

        monkeypatch.setattr(ml, "systemctl", systemctl)
        monkeypatch.setattr(ml, "run", run)
        monkeypatch.setattr(ml, "held_runs", lambda base: [])
        monkeypatch.setattr(ml, "wait_closed", lambda brain, limit=60: None)
        monkeypatch.setattr(ml, "can_read", lambda root, rid, brain: (True, ""))
        monkeypatch.setattr(ml, "migrate_plan", lambda root, rid, brain: {
            "exit": 0, "doc": {"status": "open", "migrations": []}, "words": ""})
        monkeypatch.setattr(ml, "healthy", lambda base, rid: None
                            if rid == serving["now"] and rid in healthy_ids else "unhealthy")

    def args(self):
        return type("A", (), dict(instance="lab", full_backup=False))


def test_update_then_rollback_each_take_their_own_backup(tmp_path, monkeypatch):
    m = Moves(tmp_path, monkeypatch)
    assert ml.move(m.root, m.args(), "r2", migrate=True) == 0
    assert (m.root.current(), m.root.previous()) == ("r2", "r1")
    assert ml.move(m.root, m.args(), "r1", migrate=False) == 0
    assert (m.root.current(), m.root.previous()) == ("r1", "r2")
    # Each move names a backup directory of its own: a backup never writes over one.
    dests = [c[c.index("--dest") + 1] for c in m.calls if c[0] == "run" and "backup" in c]
    assert len(dests) == 2 and dests[0] != dests[1]
    assert [c[0:2] for c in m.calls if c[0] == "systemctl"] == [
        ("systemctl", "stop"), ("systemctl", "reset-failed"), ("systemctl", "start")] * 2


def test_an_unhealthy_update_switches_back_and_starts_the_old_release(tmp_path, monkeypatch):
    m = Moves(tmp_path, monkeypatch, healthy_ids=("r1",))
    with pytest.raises(ml.Failed, match="switched back to r1, which is serving again"):
        ml.move(m.root, m.args(), "r2", migrate=True)
    assert m.root.current() == "r1"


@pytest.mark.parametrize("state,moves", [("inactive", True), ("failed", True), ("active", False),
                                         ("activating", False), (None, False)])
def test_silence_is_a_stopped_server_only_where_systemd_says_so(tmp_path, monkeypatch, state, moves):
    m = Moves(tmp_path, monkeypatch)
    monkeypatch.setattr(ml, "held_runs", lambda base: None)
    monkeypatch.setattr(ml, "unit_show", lambda unit: {"ActiveState": state} if state else {})
    if moves:
        assert ml.move(m.root, m.args(), "r2", migrate=True) == 0
    else:
        with pytest.raises(ml.Refused, match="is not known"):
            ml.move(m.root, m.args(), "r2", migrate=True)
        assert m.root.current() == "r1" and not m.calls, "nothing was stopped"


def test_a_move_is_refused_while_a_run_is_held(tmp_path, monkeypatch):
    m = Moves(tmp_path, monkeypatch)
    monkeypatch.setattr(ml, "held_runs", lambda base: [{"held_here": True}])
    with pytest.raises(ml.Refused, match="still open"):
        ml.move(m.root, m.args(), "r2", migrate=True)
    assert m.root.current() == "r1" and not m.calls, "nothing was stopped"
