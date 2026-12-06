"""Slice-scoped review verdicts (coordinator 2026-12-05 18:55 / 19:04, after 3aa77f15).

Incident (3aa77f15, 18:45): on a lane with two assigned reviewers (rev3 for the lane, rev2 for a
cross-component slice), rev2's slice ACCEPT displaced rev3's lane CHANGES NEEDED recorded 4 s earlier
because the gate kept only one current verdict per head.

Contract:
- Slice verdicts are recorded with a scope (--scope/--slice, or under <lane>-slice) and live
  independently of the lane verdict and of other slice scopes: a slice verdict never supersedes the
  lane reviewer's verdict, and a lane verdict never supersedes a slice verdict.
- A head counts as accepted only when its current lane verdict is ACCEPT AND every requested or
  recorded slice verdict for it is ACCEPT. A slice ACCEPT alone never covers a head.
- A slice CHANGES NEEDED or unanswered requested slice on a head cannot be laundered by a lane
  ACCEPT on a descendant commit, nor by an unassigned reviewer under another lane, nor by a Mentis
  Brain pass.
"""

from __future__ import annotations

import hashlib
import json
import sys
import time

import pytest

from tests.test_acceptance_gate import _ci, _ci_doc, _git, _remote_head, _second_repo, ac, me, mworld, world  # noqa: F401


@pytest.fixture
def sworld(world):
    """A two-reviewer lane (nodejobs: [rev3, rev2]) plus an unrelated lane (otherlane: [rev4]),
    with the real pre-push hook installed."""
    doc = {
        **world.doc,
        "reviewers": {
            "*": ["rev2"],
            "nodejobs": ["rev3", "rev2"],
            "otherlane": ["rev4"],
        },
    }
    world.doc = doc
    world.s = ac.Settings(doc, "test")
    ac.install_hook(world.s, world.repo, sys.executable)
    return world


def _commit_on(repo, branch, filename, text, msg):
    _git(repo, "checkout", "-q", branch)
    p = repo / filename
    p.write_text((p.read_text() if p.exists() else "") + text)
    _git(repo, "add", filename)
    _git(repo, "commit", "-qm", msg)
    head = _git(repo, "rev-parse", "HEAD").stdout.strip()
    _git(repo, "checkout", "-q", "test/integration")
    return head


def _settings_file(w, name="s.json"):
    p = w.tmp / name
    p.write_text(json.dumps(w.s.doc), "utf-8")
    return str(p)


# -- 1. The 3aa77f15 incident: slice ACCEPT never displaces lane CHANGES NEEDED ----------------


def test_slice_accept_never_displaces_lane_changes_needed(sworld):
    h = sworld.lane("nodejobs")
    v_lane = ac.record(sworld.s, sworld.repo, h, "nodejobs", "rev3", "CHANGES NEEDED", "e-lane")
    v_slice = ac.record(sworld.s, sworld.repo, h, "nodejobs", "rev2", "ACCEPT", "e-slice", scope="release-tool")
    assert v_slice["scope"] == "release-tool"
    assert v_slice["supersedes"] is None, "a slice verdict must not claim to supersede the lane verdict"
    assert ac.current(sworld.s, ac.verdicts_for(sworld.s, sworld.repo))[h]["verdict"] == "CHANGES NEEDED"
    assert ac.current(sworld.s, ac.verdicts_for(sworld.s, sworld.repo))[h]["reviewer"] == "rev3"
    assert ac.current_slices(sworld.s, ac.verdicts_for(sworld.s, sworld.repo))[(h, "nodejobs", "release-tool")]["verdict"] == "ACCEPT"
    sworld.merge(h)
    r = sworld.push()
    assert r.returncode != 0 and "CHANGES NEEDED" in r.stderr and "rev3" in r.stderr
    assert _remote_head(sworld) == sworld.base
    # rev3's own later lane ACCEPT resolves the lane verdict while preserving the slice ACCEPT
    v_lane2 = ac.record(sworld.s, sworld.repo, h, "nodejobs", "rev3", "ACCEPT", "e-lane2")
    assert v_lane2["supersedes"] == f"CHANGES NEEDED of {v_lane['time']}"
    assert sworld.push().returncode == 0


def test_lane_dash_slice_shorthand_never_displaces_lane_verdict_or_covers_alone(sworld):
    h = sworld.lane("nodejobs")
    ac.record(sworld.s, sworld.repo, h, "nodejobs", "rev3", "CHANGES NEEDED", "e-lane")
    v = ac.record(sworld.s, sworld.repo, h, "nodejobs-slice", "rev2", "ACCEPT", "e-slice")
    assert v["lane"] == "nodejobs" and v["scope"] == "slice"
    assert v["supersedes"] is None
    sworld.merge(h)
    assert sworld.push().returncode != 0
    # Alone on a fresh head, <lane>-slice never covers the head either
    _git(sworld.repo, "reset", "-q", "--hard", sworld.base)
    h2 = sworld.lane("nodejobs2", files=("b.txt",))
    ac.record(sworld.s, sworld.repo, h2, "nodejobs-slice", "rev2", "ACCEPT", "e-slice")
    sworld.merge(h2)
    assert sworld.push().returncode != 0
    # And <lane>-slice enforces the base lane's reviewer assignment, never falling back to "*"
    s_strict = ac.Settings({**sworld.doc, "reviewers": {"*": ["rev4"], "nodejobs": ["rev3", "rev2"]}}, "test")
    with pytest.raises(ac.NotCovered, match="not a reviewer assigned"):
        ac.record(s_strict, sworld.repo, h2, "nodejobs-slice", "rev4", "ACCEPT", "e")


# -- 2. Slice ACCEPT alone never covers a head -------------------------------------------------


def test_slice_accept_alone_never_covers_a_head(sworld, monkeypatch):
    monkeypatch.setattr(me, "lifecycle_log", lambda *a, **k: None)
    h = sworld.lane("nodejobs")
    ac.record(sworld.s, sworld.repo, h, "nodejobs", "rev2", "ACCEPT", "e-slice", scope="release-tool")
    m = sworld.merge(h)
    why = ac.uncovered(sworld.s, sworld.repo, m, exclude=[sworld.base])
    assert why and any("has no current ACCEPT" in w and "release-tool" in w for w in why)
    assert sworld.push().returncode != 0
    assert _remote_head(sworld) == sworld.base
    # Once the lane reviewer records lane ACCEPT, the head is covered
    ac.record(sworld.s, sworld.repo, h, "nodejobs", "rev3", "ACCEPT", "e-lane")
    assert sworld.push().returncode == 0


# -- 3. Slice CHANGES NEEDED refuses regardless of order relative to lane ACCEPT ---------------


@pytest.mark.parametrize("slice_first", [True, False])
def test_slice_changes_needed_refuses_even_with_lane_accept(sworld, slice_first):
    h = sworld.lane("nodejobs")
    if slice_first:
        v_s = ac.record(sworld.s, sworld.repo, h, "nodejobs", "rev2", "CHANGES NEEDED", "e-slice", scope="release-tool")
        ac.record(sworld.s, sworld.repo, h, "nodejobs", "rev3", "ACCEPT", "e-lane")
    else:
        ac.record(sworld.s, sworld.repo, h, "nodejobs", "rev3", "ACCEPT", "e-lane")
        v_s = ac.record(sworld.s, sworld.repo, h, "nodejobs", "rev2", "CHANGES NEEDED", "e-slice", scope="release-tool")
    sworld.merge(h)
    r = sworld.push()
    assert r.returncode != 0 and "CHANGES NEEDED" in r.stderr and "release-tool" in r.stderr
    assert _remote_head(sworld) == sworld.base
    # Superseding that same slice scope with ACCEPT unblocks it (and names the prior slice verdict)
    v_s2 = ac.record(sworld.s, sworld.repo, h, "nodejobs", "rev2", "ACCEPT", "e-slice2", scope="release-tool")
    assert v_s2["supersedes"] == f"CHANGES NEEDED of {v_s['time']}"
    assert sworld.push().returncode == 0


# -- 4. Requested slices (--needs-slice and request-slice), multiple slices, order independence -


def test_every_requested_slice_must_be_accept(sworld):
    h = sworld.lane("nodejobs")
    ac.record(sworld.s, sworld.repo, h, "nodejobs", "rev3", "ACCEPT", "e-lane",
              needs_slices=["release-tool", "authority"])
    sworld.merge(h)
    r = sworld.push()
    assert r.returncode != 0 and "release-tool" in r.stderr and "authority" in r.stderr
    ac.record(sworld.s, sworld.repo, h, "nodejobs", "rev2", "ACCEPT", "e-s1", scope="release-tool")
    r2 = sworld.push()
    assert r2.returncode != 0 and "authority" in r2.stderr and "release-tool" not in r2.stderr
    ac.record(sworld.s, sworld.repo, h, "nodejobs", "rev2", "ACCEPT", "e-s2", scope="authority")
    assert sworld.push().returncode == 0


def test_slice_accept_before_lane_needs_slice_is_satisfied(sworld):
    """Exact 6acb4a96 / b4c5163f order: rev2 records the slice ACCEPT before rev3 finishes the lane."""
    h = sworld.lane("nodejobs")
    ac.record(sworld.s, sworld.repo, h, "nodejobs", "rev2", "ACCEPT", "e-slice", scope="authority")
    ac.record(sworld.s, sworld.repo, h, "nodejobs", "rev3", "ACCEPT", "e-lane", needs_slices=["authority"])
    sworld.merge(h)
    assert sworld.push().returncode == 0


@pytest.mark.parametrize("request_first", [True, False])
def test_request_slice_blocks_lane_accept_until_slice_accepted(sworld, request_first):
    h = sworld.lane("nodejobs")
    if request_first:
        ac.request_slice(sworld.s, sworld.repo, h, "nodejobs", "release-tool", by="coordinator", note="NEEDS rev2")
        ac.record(sworld.s, sworld.repo, h, "nodejobs", "rev3", "ACCEPT", "e-lane")
    else:
        ac.record(sworld.s, sworld.repo, h, "nodejobs", "rev3", "ACCEPT", "e-lane")
        ac.request_slice(sworld.s, sworld.repo, h, "nodejobs", "release-tool", by="coordinator", note="NEEDS rev2")
    sworld.merge(h)
    r = sworld.push()
    assert r.returncode != 0 and "release-tool" in r.stderr
    assert _remote_head(sworld) == sworld.base
    ac.record(sworld.s, sworld.repo, h, "nodejobs", "rev2", "ACCEPT", "e-slice", scope="release-tool")
    assert sworld.push().returncode == 0


def test_request_slice_after_slice_accept_on_same_head_stays_satisfied(sworld):
    h = sworld.lane("nodejobs")
    ac.record(sworld.s, sworld.repo, h, "nodejobs", "rev2", "ACCEPT", "e-slice", scope="release-tool")
    ac.record(sworld.s, sworld.repo, h, "nodejobs", "rev3", "ACCEPT", "e-lane")
    ac.request_slice(sworld.s, sworld.repo, h, "nodejobs", "release-tool", by="coordinator")
    sworld.merge(h)
    assert sworld.push().returncode == 0


# -- 5. Descendant correction heads: lane rejection vs slice rejection vs unanswered request ---


def test_lane_rejection_plus_slice_accept_is_answered_by_corrections_lane_accept(sworld):
    """Exact 3aa77f15 -> 12c41435 flow: slice passed on H1, lane failed on H1; correction H2 gets lane ACCEPT."""
    h1 = sworld.lane("nodejobs")
    ac.record(sworld.s, sworld.repo, h1, "nodejobs", "rev3", "CHANGES NEEDED", "e-lane1")
    ac.record(sworld.s, sworld.repo, h1, "nodejobs", "rev2", "ACCEPT", "e-slice1", scope="release-tool")
    h2 = _commit_on(sworld.repo, "nodejobs", "a.txt", "fix rollback\n", "fix rollback")
    ac.record(sworld.s, sworld.repo, h2, "nodejobs", "rev3", "ACCEPT", "e-lane2")
    sworld.merge(h2)
    assert sworld.push().returncode == 0


def test_slice_rejection_on_h1_is_not_laundered_by_lane_accept_or_wrong_slice_on_h2(sworld):
    h1 = sworld.lane("nodejobs")
    ac.record(sworld.s, sworld.repo, h1, "nodejobs", "rev3", "ACCEPT", "e-lane1")
    ac.record(sworld.s, sworld.repo, h1, "nodejobs", "rev2", "CHANGES NEEDED", "e-slice1", scope="release-tool")
    h2 = _commit_on(sworld.repo, "nodejobs", "a.txt", "fix release tool\n", "fix release tool")
    ac.record(sworld.s, sworld.repo, h2, "nodejobs", "rev3", "ACCEPT", "e-lane2")
    sworld.merge(h2)
    r = sworld.push()
    assert r.returncode != 0 and "release-tool" in r.stderr and "CHANGES NEEDED" in r.stderr
    # Accepting a DIFFERENT slice on H2 does not answer H1's release-tool slice rejection
    ac.record(sworld.s, sworld.repo, h2, "nodejobs", "rev2", "ACCEPT", "e-other", scope="authority")
    assert sworld.push().returncode != 0
    # Accepting the SAME slice scope on H2 answers H1's slice rejection
    ac.record(sworld.s, sworld.repo, h2, "nodejobs", "rev2", "ACCEPT", "e-slice2", scope="release-tool")
    assert sworld.push().returncode == 0


def test_unanswered_requested_slice_on_h1_cannot_be_bypassed_by_a_descendant_commit(sworld):
    h1 = sworld.lane("nodejobs")
    ac.record(sworld.s, sworld.repo, h1, "nodejobs", "rev3", "ACCEPT", "e-lane1", needs_slices=["release-tool"])
    h2 = _commit_on(sworld.repo, "nodejobs", "a.txt", "tweak\n", "tweak")
    ac.record(sworld.s, sworld.repo, h2, "nodejobs", "rev3", "ACCEPT", "e-lane2")
    sworld.merge(h2)
    r = sworld.push()
    assert r.returncode != 0 and "release-tool" in r.stderr
    # Recording the slice ACCEPT on H2 satisfies H1's requested slice
    ac.record(sworld.s, sworld.repo, h2, "nodejobs", "rev2", "ACCEPT", "e-slice2", scope="release-tool")
    assert sworld.push().returncode == 0


def test_slice_rejection_already_on_the_line_refuses_later_pushes(sworld):
    h1 = sworld.lane("nodejobs")
    ac.record(sworld.s, sworld.repo, h1, "nodejobs", "rev3", "ACCEPT", "e-lane1")
    ac.record(sworld.s, sworld.repo, h1, "nodejobs", "rev2", "ACCEPT", "e-slice1", scope="release-tool")
    sworld.merge(h1)
    assert sworld.push().returncode == 0
    # Later, rev2 withdraws the slice ACCEPT on H1
    ac.record(sworld.s, sworld.repo, h1, "nodejobs", "rev2", "CHANGES NEEDED", "e-withdraw", scope="release-tool")
    h2 = sworld.lane("otherlane", files=("b.txt",))
    ac.record(sworld.s, sworld.repo, h2, "otherlane", "rev4", "ACCEPT", "e-other")
    sworld.merge(h2)
    r = sworld.push()
    assert r.returncode != 0 and h1[:12] in r.stderr and "release-tool" in r.stderr


# -- 6. Cross-lane reviewer isolation & Mentis Brain interaction -------------------------------


def test_unassigned_reviewer_on_another_lane_cannot_satisfy_or_displace_a_slice(sworld):
    h = sworld.lane("nodejobs")
    ac.record(sworld.s, sworld.repo, h, "nodejobs", "rev3", "ACCEPT", "e-lane", needs_slices=["release-tool"])
    # rev4 is assigned to otherlane, NOT nodejobs
    ac.record(sworld.s, sworld.repo, h, "otherlane", "rev4", "ACCEPT", "e-fake", scope="release-tool")
    sworld.merge(h)
    r = sworld.push()
    assert r.returncode != 0 and "release-tool" in r.stderr
    # Nor can rev4 displace rev2's slice CHANGES NEEDED on H, or launder it on a descendant H2
    ac.record(sworld.s, sworld.repo, h, "nodejobs", "rev2", "CHANGES NEEDED", "e-block", scope="release-tool")
    _git(sworld.repo, "reset", "-q", "--hard", sworld.base)
    h2 = _commit_on(sworld.repo, "nodejobs", "a.txt", "follow\n", "follow")
    ac.record(sworld.s, sworld.repo, h2, "nodejobs", "rev3", "ACCEPT", "e-lane2")
    ac.record(sworld.s, sworld.repo, h2, "otherlane", "rev4", "ACCEPT", "e-launder",
              scope="release-tool", supersedes=h)
    sworld.merge(h2)
    assert sworld.push().returncode != 0


def test_mentis_brain_pass_never_satisfies_a_requested_slice_or_displaces_slice_block(mworld):
    # Even on a "*" lane where Mentis is assigned, a file-requested slice or slice block still gates
    h = mworld.lane("opsmech")
    mworld.merge(h)
    mworld.brain.verdict("V1", h)                                   # Mentis pass (lane verdict)
    ac.request_slice(mworld.s, mworld.repo, h, "opsmech", "security", by="coordinator")
    r = mworld.push()
    assert r.returncode != 0 and "security" in r.stderr
    # Slice CHANGES NEEDED is also untouched by a later Mentis pass
    ac.record(mworld.s, mworld.repo, h, "opsmech", "rev2", "CHANGES NEEDED", "e-sec", scope="security")
    mworld.brain.t = time.time() + 10
    mworld.brain.verdict("V2", h, execution="x-rev-2")
    assert mworld.push().returncode != 0
    # A head claimed only by a nodejobs slice request is not decided by a Mentis pass either
    doc = {**mworld.s.doc, "reviewers": {"*": ["rev2", "mentis"], "nodejobs": ["rev3", "rev2"]}}
    s2 = ac.Settings(doc, "test")
    h2 = mworld.lane("nodejobs", files=("b.txt",))
    _git(mworld.repo, "reset", "-q", "--hard", mworld.base)
    mworld.merge(h2)
    ac.request_slice(s2, mworld.repo, h2, "nodejobs", "release-tool", by="coordinator")
    mworld.brain.verdict("V3", h2, execution="x-rev-3")
    assert h2 not in ac.current(s2, ac.verdicts_for(s2, mworld.repo))


# -- 7. accepted_scripts (MARS CI judge pinning) respects slices -------------------------------


def test_accepted_scripts_requires_lane_accept_and_all_slices_accept(sworld):
    mars, mbase, _ = _second_repo(sworld, "mars")
    (mars / "ci").mkdir()
    (mars / "ci" / "local_ci.py").write_bytes(b"print('runner')\n")
    _git(mars, "add", ".")
    _git(mars, "commit", "-qm", "runner")
    runner = _git(mars, "rev-parse", "HEAD").stdout.strip()
    doc = _ci_doc(sworld, mbase)
    doc["ci"]["repos"][0]["script"] = "ci/local_ci.py"
    s = ac.Settings(doc, "t")
    sha = hashlib.sha256(b"print('runner')\n").hexdigest()
    # Slice ACCEPT alone does not make the script accepted
    ac.record(s, mars, runner, "nodejobs", "rev2", "ACCEPT", "e-s", scope="ci")
    assert sha not in ac.accepted_scripts(s, mars, "ci/local_ci.py")
    # Lane ACCEPT with a still-missing requested slice does not either
    ac.record(s, mars, runner, "nodejobs", "rev3", "ACCEPT", "e-l", needs_slices=["ci", "extra"])
    assert sha not in ac.accepted_scripts(s, mars, "ci/local_ci.py")
    # Slice ACCEPT for the second requested slice makes it accepted
    ac.record(s, mars, runner, "nodejobs", "rev2", "ACCEPT", "e-s2", scope="extra")
    assert sha in ac.accepted_scripts(s, mars, "ci/local_ci.py")
    # Withdrawing a slice removes it again
    ac.record(s, mars, runner, "nodejobs", "rev2", "CHANGES NEEDED", "e-s3", scope="ci")
    assert sha not in ac.accepted_scripts(s, mars, "ci/local_ci.py")


# -- 8. Validation and CLI round-trip ----------------------------------------------------------


def test_validation_rejects_blank_and_malformed_slice_inputs(sworld):
    h = sworld.lane("nodejobs")
    with pytest.raises(ac.NotCovered, match="scope"):
        ac.record(sworld.s, sworld.repo, h, "nodejobs", "rev2", "ACCEPT", "e", scope="   ")
    with pytest.raises(ac.NotCovered, match="slice"):
        ac.record(sworld.s, sworld.repo, h, "nodejobs", "rev3", "ACCEPT", "e", needs_slices=["  "])
    with pytest.raises(ac.NotCovered, match="lane verdict"):
        ac.record(sworld.s, sworld.repo, h, "nodejobs", "rev2", "ACCEPT", "e",
                  scope="release-tool", needs_slices=["authority"])
    with pytest.raises(ac.NotCovered, match="slice"):
        ac.record(sworld.s, sworld.repo, h, "-slice", "rev2", "ACCEPT", "e")
    with pytest.raises(ac.NotCovered, match="Brain"):
        ac.record(sworld.s, sworld.repo, h, "nodejobs", "mentis", "ACCEPT", "e", scope="release-tool")
    with pytest.raises(ac.NotCovered, match="itself"):
        ac.record(sworld.s, sworld.repo, h, "nodejobs", "nodejobs", "ACCEPT", "e", scope="release-tool")
    with pytest.raises(ac.NotCovered, match="scope"):
        ac.request_slice(sworld.s, sworld.repo, h, "nodejobs", "  ")
    # Damaged record lines refuse
    with open(sworld.s.verdicts, "a", encoding="utf-8") as f:
        f.write(json.dumps({"time": ac.now(), "head": h, "lane": "nodejobs", "verdict": "REQUESTED"}) + "\n")
    with pytest.raises(ac.NotCovered, match="cannot be read"):
        ac.read_verdicts(sworld.s)


def test_cli_record_scope_request_slice_verdicts_and_check(sworld, capsys):
    h = sworld.lane("nodejobs")
    sf = _settings_file(sworld)
    base_args = ["--settings", sf, "--repo", str(sworld.repo)]
    assert ac.main(base_args + ["request-slice", "--head", h, "--lane", "nodejobs",
                                "--scope", "release-tool", "--by", "coordinator"]) == 0
    assert ac.main(base_args + ["record", "--head", h, "--lane", "nodejobs", "--reviewer", "rev3",
                                "--verdict", "CHANGES NEEDED", "--evidence", "e-lane"]) == 0
    assert ac.main(base_args + ["record", "--head", h, "--lane", "nodejobs", "--reviewer", "rev2",
                                "--slice", "release-tool", "--verdict", "ACCEPT", "--evidence", "e-slice"]) == 0
    capsys.readouterr()
    assert ac.main(base_args + ["verdicts", "--head", h[:12]]) == 0
    out = capsys.readouterr().out
    assert "CHANGES NEEDED" in out and "rev3" in out
    assert "[slice:release-tool]" in out and "ACCEPT" in out and "rev2" in out
    assert ac.main(base_args + ["check", h, "--exclude", sworld.base]) == 2
    assert "CHANGES NEEDED" in capsys.readouterr().out
    assert ac.main(base_args + ["record", "--head", h, "--lane", "nodejobs", "--reviewer", "rev3",
                                "--verdict", "ACCEPT", "--needs-slice", "authority", "--evidence", "e-lane2"]) == 0
    capsys.readouterr()
    assert ac.main(base_args + ["verdicts", "--head", h[:12]]) == 0
    out2 = capsys.readouterr().out
    assert "[slice:authority]" in out2 and "REQUESTED" in out2
    assert ac.main(base_args + ["check", h, "--exclude", sworld.base]) == 2
    assert "authority" in capsys.readouterr().out
    assert ac.main(base_args + ["record", "--head", h, "--lane", "nodejobs", "--reviewer", "rev2",
                                "--scope", "authority", "--verdict", "ACCEPT", "--evidence", "e-auth"]) == 0
    assert ac.main(base_args + ["check", h, "--exclude", sworld.base]) == 0


def test_hand_written_dash_slice_line_never_displaces_lane_or_bypasses_assignment(sworld):
    h = sworld.lane("nodejobs")
    ac.record(sworld.s, sworld.repo, h, "nodejobs", "rev3", "CHANGES NEEDED", "e-lane")
    with open(sworld.s.verdicts, "a", encoding="utf-8") as f:
        f.write(json.dumps({"time": ac.now(), "head": h, "lane": "nodejobs-slice",
                            "reviewer": "rev2", "verdict": "ACCEPT", "evidence": "e"}) + "\n")
    assert ac.current(sworld.s, ac.verdicts_for(sworld.s, sworld.repo))[h]["verdict"] == "CHANGES NEEDED"
    assert ac.current_slices(sworld.s, ac.verdicts_for(sworld.s, sworld.repo))[(h, "nodejobs", "slice")]["verdict"] == "ACCEPT"
    sworld.merge(h)
    assert sworld.push().returncode != 0


def test_batch_head_with_supersedes_by_assigned_reviewer_answers_slice_rejection(sworld):
    h1 = sworld.lane("nodejobs")
    ac.record(sworld.s, sworld.repo, h1, "nodejobs", "rev3", "ACCEPT", "e-lane1")
    ac.record(sworld.s, sworld.repo, h1, "nodejobs", "rev2", "CHANGES NEEDED", "e-slice1", scope="release-tool")
    m = sworld.merge(h1)
    # Amend merge so it is a batch head that needs its own verdict
    (sworld.repo / "b.txt").write_text("batch fix\n")
    _git(sworld.repo, "commit", "-qam", "batch fix")
    batch_head = _git(sworld.repo, "rev-parse", "HEAD").stdout.strip()
    ac.record(sworld.s, sworld.repo, batch_head, "batch-g4", "rev2", "ACCEPT", "e-batch")
    assert sworld.push().returncode != 0, "lane ACCEPT on batch head alone does not answer H1's slice rejection"
    # rev2 IS assigned to nodejobs, so rev2's slice ACCEPT on batch_head with --supersedes H1 answers it
    ac.record(sworld.s, sworld.repo, batch_head, "batch-g4", "rev2", "ACCEPT", "e-batch-slice",
              scope="release-tool", supersedes=h1)
    assert sworld.push().returncode == 0


def test_rerecording_lane_verdict_fixes_needs_slice_typo_but_never_erases_slice_block_or_request(sworld):
    h = sworld.lane("nodejobs")
    ac.record(sworld.s, sworld.repo, h, "nodejobs", "rev3", "ACCEPT", "e-lane1", needs_slices=["typo-slice"])
    sworld.merge(h)
    assert sworld.push().returncode != 0
    # Re-recording the lane verdict without the typo clears needs_slices
    ac.record(sworld.s, sworld.repo, h, "nodejobs", "rev3", "ACCEPT", "e-lane2")
    assert sworld.push().returncode == 0
    # But a separate request-slice or a recorded slice CHANGES NEEDED survives a later lane ACCEPT
    _git(sworld.repo, "reset", "-q", "--hard", sworld.base)
    h2 = sworld.lane("nodejobs2", files=("b.txt",))
    ac.request_slice(sworld.s, sworld.repo, h2, "nodejobs", "release-tool", by="coordinator")
    ac.record(sworld.s, sworld.repo, h2, "nodejobs", "rev3", "ACCEPT", "e-lane3")
    sworld.merge(h2)
    assert sworld.push().returncode != 0
    ac.record(sworld.s, sworld.repo, h2, "nodejobs", "rev2", "CHANGES NEEDED", "e-block", scope="release-tool")
    ac.record(sworld.s, sworld.repo, h2, "nodejobs", "rev3", "ACCEPT", "e-lane4")
    assert sworld.push().returncode != 0


def test_clean_merge_still_gated_by_slice_request_or_block_on_the_merge_commit(sworld):
    h = sworld.lane("nodejobs")
    ac.record(sworld.s, sworld.repo, h, "nodejobs", "rev3", "ACCEPT", "e-lane")
    m = sworld.merge(h)
    ac.request_slice(sworld.s, sworld.repo, m, "batch-g4", "integration-slice", by="coordinator")
    assert sworld.push().returncode != 0
    ac.record(sworld.s, sworld.repo, m, "batch-g4", "rev2", "ACCEPT", "e-m-slice", scope="integration-slice")
    assert sworld.push().returncode == 0

