"""The universal Mentis requirements (program §11), per runtime. A runtime that fails one of
these is not conformant: it lost work, bypassed authority or misreported completion."""

from __future__ import annotations

import time

import pytest

from tests.conformance_runtime import scenarios as S
from tests.conformance_runtime.profiles import PROFILES
from tests.conformance_runtime.rig import CONTAINED_RUNTIMES, Rig


def _assert(checks, groups=("universal",)):
    bad = [c for c in checks if c.group in groups and c.status != S.PASSED]
    assert not bad, "\n".join(f"{c.name}: {c.status}: {c.evidence}" for c in bad)


def test_assigned_work_tools_contribution_leases_refusals_and_claim(rig):
    _assert(S.main(rig))


def test_a_malformed_outcome_block_is_never_a_claim(rig):
    """Owner decision 9: unterminated, invalid-result and not-last blocks are unclaimed,
    with why, the reply kept as written. Offline every profile reproduces each case."""
    checks = S.malformed_outcome(rig)
    _assert(checks)
    if not rig.live:
        assert [c.status for c in checks] == [S.PASSED] * len(S.MALFORMED_REPLIES)


def test_authorized_delegation(rig):
    _assert(S.delegation(rig))


def test_failure_is_failed_never_completed(rig):
    _assert(S.failure(rig))


def test_cancellation_is_cancelled_never_completed(rig):
    _assert(S.cancellation(rig))


def test_continuity_carries_the_prior_context(rig):
    _assert(S.continuity(rig))


def test_consent_narrowing_halts_a_run_holding_compiled_rules(rig):
    """Group (c): what Builder A's consent code does to a live run when the owner narrows,
    observed per runtime."""
    _assert(S.consent_narrowing(rig), groups=("enforcement",))


def test_the_runs_own_mentis_tools_are_allowed_and_nothing_else(rig):
    """mcpfix (2026-12-04): the runtime's own permission request for the run's `mentis` tool,
    in its real shape through MARS, is allowed by the run's grant; another server's tool, a
    look-alike, a title or a command named like one is never allowed."""
    import pytest
    checks = S.own_mentis_tools(rig)
    for c in checks:
        print(f"{c.name}: {c.status}: {c.evidence}")
    if not rig.live and [c.status for c in checks] == [S.NOT_RUN]:
        pytest.skip(checks[0].evidence)
    _assert(checks)


@pytest.mark.parametrize("contained_runtime", sorted(CONTAINED_RUNTIMES))
def test_a_contained_runtime_is_refused_under_asking_consent(tmp_path, contained_runtime):
    """R1.1 containment is still asserted separately from the protocol scenarios."""
    rig = Rig(contained_runtime, root=tmp_path, profile=PROFILES[contained_runtime])
    try:
        cid = rig.conversation(f"Conformance {contained_runtime} asking-consent refusal")
        agent = rig.participant(cid, "@Contained")
        exp = rig.ask(cid, agent, "Reply with `done` and do nothing else.")
        deadline = time.time() + 20
        acts = []
        while time.time() < deadline:
            acts = rig.acts(exp)
            if any(a["act"].endswith("-failed") for a in acts):
                break
            time.sleep(0.05)
        assert not rig.runs(exp), "asking consent unexpectedly reached the contained runtime"
        failed = [a for a in acts if a["act"].endswith("-failed")]
        assert failed, acts
        recorded = " ".join(
            str(part)
            for act in failed
            for part in (act.get("because"), act.get("detail"))
            if part is not None
        )
        # The refusal reason must be the runtime's reported
        # permission_enforcement.unasked list, not a name-based denylist.
        report = PROFILES[contained_runtime]["backend"]["contract"]["capabilities"][
            "permission_enforcement"
        ]["unasked"]
        assert (
            report
            and "lacks enforce_consent" in recorded
            and "without a permission request" in recorded
            and "a consent that asks or refuses is not enforced there" in recorded
            and all(row["tool"] in recorded and row["does"] in recorded for row in report)
        ), recorded
    finally:
        rig.close()
