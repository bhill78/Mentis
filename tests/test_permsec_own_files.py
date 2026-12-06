"""accept6 D2 (owner section 7, 2026-12-04): a run READS BACK ITS OWN SAVED TOOL RESULTS
without asking the owner.

Claude Code saves an oversize tool result (a large `recall` or `orient`) under
`<config>/projects/<project>/<session>/tool-results/` and the agent reads it back; that
directory is inside `.claude`, a protected location. MARS's adapter declares the session's own
directories (`mars/tooling.own_files`, `how: declared`); only a READ strictly inside one is the
run's own. Everything else there still asks. The same cases are compared with the native reader
in `crates/mentis-server/tests/native_permissions.rs`
(`a_run_reads_its_own_saved_tool_results_in_both_readers`)."""

import os

import pytest

from mentis.execution.mars import own_files
from mentis.operations import DEFAULT_CATEGORIES, describe

SID = "c6c40041-e219-48d3-89a6-dc686473f475"


@pytest.fixture
def place(tmp_path):
    ws = tmp_path / "ws"
    brain = tmp_path / "brain"
    config = tmp_path / "home" / ".claude"
    own = config / "projects" / "C--ws" / SID / "tool-results"
    other = config / "projects" / "C--ws" / "0f0e0d0c-0000-4000-8000-000000000000" / "tool-results"
    for d in (ws, own, other):
        d.mkdir(parents=True)
    (own / "mcp-mentis-recall-1.txt").write_text("big result\n")
    (other / "x.txt").write_text("another session\n")
    (config / ".credentials.json").write_text("{}\n")
    return {"tmp": tmp_path, "ws": str(ws), "brain": str(brain), "config": str(config),
            "own": str(own), "saved": str(own / "mcp-mentis-recall-1.txt"),
            "other": str(other / "x.txt")}


def _shell(shell, command):
    call = {"kind": "execute", "title": command, "raw_input": {"command": command}}
    if shell:
        call["_meta"] = {"mars/tool": {"name": "PowerShell" if shell == "powershell" else "Bash",
                                       "shell": shell}}
    return call


def _file(kind, path):
    return {"kind": kind, "title": f"Read {path}", "locations": [{"path": path}],
            "raw_input": {"file_path": path}}


def _within(p, call, declared):
    request = {"tool_call": call, "shell_cwd": p["ws"], "own_files": declared}
    op = describe(request, cwd=p["ws"], workspaces=[p["ws"]], categories=DEFAULT_CATEGORIES,
                  protected=[p["brain"], p["config"]], run_workspace=p["ws"], shell=None)
    return op.within, op.outside


def test_a_read_of_the_run_s_own_saved_results_is_within(place):
    p, d = place, [place["own"]]
    for call in (_shell("bash", f'grep -n -i "self\\|alias" "{p["saved"]}"'),
                 _shell("bash", f"cat '{p['saved']}'"),
                 _shell("bash", f"head -50 '{p['saved']}'"),
                 _shell("powershell", f"Get-Content '{p['saved']}' -TotalCount 50"),
                 _shell("", f"cat '{p['saved']}'"),
                 _shell("bash", f"grep -rn alias '{p['own']}'"),
                 _file("read", p["saved"])):
        within, outside = _within(p, call, d)
        assert within, (call, outside)


def test_without_a_declaration_it_is_still_a_protected_location(place):
    p = place
    for declared in (None, [], {"paths": [p["own"]]}, ["tool-results"]):
        within, outside = _within(p, _file("read", p["saved"]), declared)
        assert not within and "protected" in outside[0], declared
    within, _ = _within(p, _shell("bash", f"cat '{p['saved']}'"), None)
    assert not within


def test_everything_else_there_still_asks(place):
    p, d = place, [place["own"]]
    cred = os.path.join(p["config"], ".credentials.json")
    for call in (_shell("bash", f"cat '{p['other']}'"),
                 _file("read", cred),
                 _shell("bash", f"cat '{p['own']}/../../../../.credentials.json'"),
                 _file("read", f"{p['own']}/../../../../.credentials.json"),
                 _file("read", os.path.join(p["own"], ".env")),
                 _file("read", os.path.join(p["own"], ".ssh", "id")),
                 _shell("bash", f"echo x > '{p['saved']}'"),
                 _file("edit", p["saved"]),
                 _shell("bash", f"cp '{p['saved']}' ../copy.txt")):
        within, outside = _within(p, call, d)
        assert not within, (call, outside)


def test_a_declared_directory_that_is_too_wide_is_ignored(place):
    p = place
    cred = os.path.join(p["config"], ".credentials.json")
    for declared in ([p["config"]], [os.path.dirname(p["config"])], [p["tmp"].as_posix()],
                     [f"{p['own']}/../../../.."], [os.path.expanduser("~")]):
        within, _ = _within(p, _file("read", cred), declared)
        assert not within, declared


def test_mars_declared_own_files_reach_the_request():
    declared = {"own_files": {"paths": ["C:\\c\\projects\\p\\s\\tool-results"], "how": "declared"}}
    assert own_files(declared) == ["C:\\c\\projects\\p\\s\\tool-results"]
    for reported in (None, {}, {"own_files": {"paths": ["/x"], "how": "not-reported"}},
                     {"own_files": {"paths": "/x", "how": "declared"}},
                     {"own_files": ["/x"]}):
        assert own_files(reported) == [], reported
    assert own_files({"own_files": {"paths": ["/x", 3, None], "how": "declared"}}) == ["/x"]
