"""The Rust MCP bridge (M3, `crates/mentis-mcp`): what it is built from, and when a run gets it.

Its behaviour is held to the Python bridge byte for byte by the Rust test
`crates/mentis-server/tests/mcp_bridge.rs`. These hold the two Python-side facts that test
cannot: the tools it embeds are exactly `mentis.worker.ALL_TOOLS` today, and the server hands a
run the Rust bridge only where the release ships one (or the owner names one), with the same
grant, permits, project and execution the Python bridge is given.
"""

from __future__ import annotations

import importlib.util
import os
import sys

import pytest

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))


def _export():
    spec = importlib.util.spec_from_file_location(
        "export_mcp_tools", os.path.join(ROOT, "tools", "rust", "export_mcp_tools.py"))
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


def test_the_embedded_tools_are_the_worker_s_tools_today():
    """A changed tool description fails here until tools.json is regenerated
    (`python -I tools/rust/export_mcp_tools.py`), so the two bridges cannot drift."""
    mod = _export()
    with open(mod.TARGET, encoding="ascii") as fh:
        held = fh.read()
    assert held == mod.exported(), "run tools/rust/export_mcp_tools.py"


@pytest.fixture
def svc(tmp_path, monkeypatch):
    from mentis.core.service import MentisService
    from mentis.execution import FakeExecution
    s = MentisService(str(tmp_path / "instances"), execution=FakeExecution())
    s._record = str(tmp_path / "brain")
    s._answers_at = "http://127.0.0.1:8780"
    monkeypatch.setattr(s.authority, "grant_of", lambda inst: "tok-123")
    monkeypatch.setattr(s.authority, "permits_for", lambda inst: ("find", "respond"))
    return s


def test_a_named_rust_bridge_is_given_the_same_run(svc, tmp_path, monkeypatch):
    from mentis.core.service import run_identity
    exe = tmp_path / ("mentis-mcp.exe" if os.name == "nt" else "mentis-mcp")
    exe.write_bytes(b"")
    monkeypatch.setenv("MENTIS_MCP_BRIDGE", str(exe))
    (spec,) = svc.mcp_servers_for("inst-1", str(tmp_path / "proj"))
    assert spec["name"] == "mentis" and spec["command"] == str(exe) and spec["env"] == []
    assert spec["args"] == ["--record", svc._record, "--via", "http://127.0.0.1:8780",
                            "--capability", "tok-123", "--permits", "find,respond",
                            "--project", str(tmp_path / "proj"),
                            "--execution", run_identity("inst-1", "tok-123")]


def test_python_stays_where_no_rust_bridge_is_shipped(svc, tmp_path, monkeypatch):
    monkeypatch.delenv("MENTIS_MCP_BRIDGE", raising=False)
    (spec,) = svc.mcp_servers_for("inst-1", None)
    # a checkout has no bin/ beside its code
    assert spec["command"] == sys.executable and spec["args"][:2] == ["-I", "-c"]
    assert "serve(" in spec["args"][2] and "permits=('find', 'respond')" in spec["args"][2]


def test_the_owner_can_keep_python(svc, tmp_path, monkeypatch):
    monkeypatch.setenv("MENTIS_MCP_BRIDGE", "python")
    (spec,) = svc.mcp_servers_for("inst-1", None)
    assert spec["command"] == sys.executable


def test_a_release_s_own_bridge_is_found_beside_its_code(svc, tmp_path, monkeypatch):
    import mentis.worker as worker
    release = tmp_path / "release"
    (release / "code").mkdir(parents=True)
    (release / "bin").mkdir()
    exe = release / "bin" / ("mentis-mcp.exe" if os.name == "nt" else "mentis-mcp")
    exe.write_bytes(b"")
    monkeypatch.delenv("MENTIS_MCP_BRIDGE", raising=False)
    monkeypatch.setattr(worker, "package_root", lambda: str(release / "code"))
    (spec,) = svc.mcp_servers_for("inst-1", None)
    assert spec["command"] == str(exe) and "--project" not in spec["args"]
