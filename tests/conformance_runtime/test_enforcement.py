"""Runtime-specific configuration (program §11-12, group c), as the session configuration
sent to MARS stands (`mentis.execution.session_config`).

What each runtime's permission/sandbox handling is, is MARS's to declare in the capability
contract (`permission_enforcement.kind`). Mentis approves no individual runtime operation;
it sends fixed session configuration that must agree with that declaration: rules only to a
runtime that applies its own rules, and the pre-turn allowance only to a runtime that
cannot ask.
"""

from __future__ import annotations

from mentis.core import runtime_contract as RC
from tests.conformance_runtime.profiles import PROFILES


def _kind(rid):
    return (RC.of_backend(PROFILES[rid]["backend"])["capabilities"]
            ["permission_enforcement"].get("kind"))


def test_runtime_rules_go_only_to_a_runtime_that_enforces_its_own_rules():
    from mentis.execution import session_config as S
    for rid in PROFILES:
        told = S.mars_session(rid)
        assert told["mode"] == "task" and told["workspaces"] == [], rid
        if "runtime_rules" in told:
            assert "runtime-rules" in (_kind(rid) or ""), (
                f"{rid} is given runtime rules but MARS declares its enforcement "
                f"as {_kind(rid)!r}")
    assert "runtime_rules" in S.mars_session("claude")


def test_a_pre_turn_runtime_is_told_its_allowance_up_front_and_others_are_not(monkeypatch):
    """Antigravity cannot ask mid-run: its shell allowance is sent before the turn and said
    in its tooling; nothing of the kind is told to a runtime that asks. Decided from each
    profile's declared contract, never its name."""
    from mentis.execution import mode as M
    from mentis.execution import session_config as S
    from mentis.execution.tooling import effective, render
    monkeypatch.setattr(M, "of_run", lambda cv, run: None)
    told = set()
    for rid in PROFILES:
        contract = RC.of_backend(PROFILES[rid]["backend"])
        options, _refused, _all = S.runtime_options(None, "run-1", "C:/repo-absent", contract)
        options.pop(S.secret_read_deny(contract) or "", None)      # none there anyway
        text = render(effective({}, backend=rid, workspace="C:/repo",
                                enforcement=S.enforcement_kind(contract)))
        if options:
            told.add(rid)
            assert options == {"allow": ["command(*)"], "allow_given_mcp": True}, (rid, options)
            assert "- Shell commands: allowed inside your sandbox." in text, rid
        else:
            assert "Shell commands" not in text, rid
    assert told == {rid for rid in PROFILES if _kind(rid) == "pre-turn"} == {"antigravity"}


def test_runtimes_whose_enforcement_is_none_are_named():
    """`local` in full access neither asks nor is confined (MARS: enforced_by none). Listed,
    so it is never assumed."""
    none = sorted(rid for rid in PROFILES if _kind(rid) == "none")
    assert none == ["local"]
