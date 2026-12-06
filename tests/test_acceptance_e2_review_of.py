"""demoE E2-4 (12-06): a Mentis review whose request names the `work-delegated` act as its
`review_of` (not the delegated Work's request) was silently not counted, and the gate's refusal
("has no current ACCEPT ... and is not a clean merge") never said which verdict was skipped or why.

The gate now reads a `work-delegated` act named as `review_of` as the Work it delegated (the same
resolution `delegate` makes), and its refusal names every Mentis review verdict of an uncovered
commit that it did not count, with the reason.
"""

from __future__ import annotations

import pathlib
import sys

from tests.test_acceptance_gate import Brain, _git, mworld, world  # noqa: F401

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parents[1] / "tools" / "env"))
import acceptance as ac  # noqa: E402


def _delegated(b: Brain, did="D", of="W", parent="E"):
    """The `work-delegated` act `delegate` writes: caused by the delegating Work, about the child."""
    return b.act(did, "work-delegated", "p-carrier", caused_by=parent, about=[of],
                 detail={"participant": "p-builder", "picked_up": True})


def test_a_review_of_the_work_delegated_act_counts_for_the_work_it_delegated(mworld):
    h = mworld.lane("lane1")
    b = mworld.brain
    _delegated(b)
    b.review("RD", of="D")                                     # E2's shape: review_of = the delegation
    b.verdict("VD", h, request="RD", execution="x-rev-d")
    m = mworld.merge(h)
    cur = ac.current(mworld.s, ac.verdicts_for(mworld.s, mworld.repo))
    assert cur[h]["verdict"] == "ACCEPT" and cur[h]["lane"] == "mentis:E"
    assert "Work W" in cur[h]["evidence"]
    assert ac.uncovered(mworld.s, mworld.repo, m, exclude=[mworld.base]) == []
    r = mworld.push()
    assert r.returncode == 0, r.stderr


def test_the_author_is_still_separated_through_a_resolved_delegation(mworld):
    """Resolving the delegation must not lose the authorship check: the delegated Work's own
    Builder reviewing it through a request naming the delegation is still refused."""
    h = mworld.lane("lane1")
    b = mworld.brain
    _delegated(b)
    b.review("RD", of="D", asked="p-builder")
    b.verdict("VD", h, request="RD", actor="p-builder", execution="x-rev-d")
    mworld.merge(h)
    assert h not in ac.current(mworld.s, ac.verdicts_for(mworld.s, mworld.repo))


def test_a_review_of_something_that_is_not_a_work_is_named_in_the_refusal(mworld):
    h = mworld.lane("lane1")
    b = mworld.brain
    b.review("RX", of="W-run")                                 # an execution-started act
    b.verdict("VX", h, request="RX", execution="x-rev-x")
    m = mworld.merge(h)
    why = ac.uncovered(mworld.s, mworld.repo, m, exclude=[mworld.base])
    text = "\n".join(why)
    assert why, "nothing counts it"
    assert "VX" in text and "W-run" in text and "execution-started" in text, text
    r = mworld.push()
    assert r.returncode != 0 and "VX" in r.stderr and "not counted" in r.stderr, r.stderr


def test_the_refusal_names_each_skipped_mentis_verdict_and_why(mworld):
    h = mworld.lane("lane1")
    b = mworld.brain
    b.verdict("V-other", h, actor="p-other")                    # not the participant asked
    b.review("R9", asked="p-builder")
    b.verdict("V-self", h[:12], request="R9", actor="p-builder", execution="x-b9")   # the author
    b.verdict("V-out", h, caused_by="E", execution="x-out")     # not in the review request's run
    m = mworld.merge(h)
    text = "\n".join(ac.uncovered(mworld.s, mworld.repo, m, exclude=[mworld.base]))
    assert "V-other" in text and "p-other" in text and "not the participant" in text, text
    assert "V-self" in text and "author" in text, text
    assert "V-out" in text and "review request" in text, text


def test_a_pass_whose_declared_checkout_does_not_hold_the_commit_is_named(mworld, tmp_path):
    h = mworld.lane("lane1")
    b = mworld.brain
    b.review("RG", checkout=str(tmp_path / "gone"))
    b.verdict("VG", h[:12], request="RG", execution="x-rev-g")   # short: needs a checkout here (E2-3)
    m = mworld.merge(h)
    text = "\n".join(ac.uncovered(mworld.s, mworld.repo, m, exclude=[mworld.base]))
    assert "VG" in text and "checkout" in text and "gone" in text, text


def test_skipped_verdicts_of_unrelated_commits_stay_out_of_the_refusal(mworld):
    h = mworld.lane("lane1")
    other = mworld.lane("lane2", files=("b.txt",))
    mworld.brain.verdict("V-unrelated", other, actor="p-other")
    m = mworld.merge(h)
    text = "\n".join(ac.uncovered(mworld.s, mworld.repo, m, exclude=[mworld.base]))
    assert h[:12] in text and "V-unrelated" not in text, text


def test_a_counted_verdict_is_not_reported_as_skipped(mworld):
    h = mworld.lane("lane1")
    h2 = mworld.lane("lane2", files=("b.txt",))
    mworld.brain.verdict("V1", h)
    mworld.brain.verdict("V2", h2, actor="p-other")
    mworld.merge(h)
    m = mworld.merge(h2)
    text = "\n".join(ac.uncovered(mworld.s, mworld.repo, m, exclude=[mworld.base]))
    assert "V2" in text and "V1" not in text, text


# -- demoE E2-3: a review run on another node (its checkout is not on the gate's machine) ----------

def _review_without_checkout(b: Brain, rid, path=None):
    detail = {"repository": {"review_of": "W", **({"path": path} if path else {})}}
    return b.act(rid, "expectation-recorded", "p-carrier", caused_by="E", about=["p-rev"], detail=detail)


def test_a_full_id_pass_from_a_review_whose_checkout_is_on_another_node_counts(mworld):
    h = mworld.lane("lane1")
    b = mworld.brain
    _review_without_checkout(b, "RN", path="/home/dev/src/lanes/probe-e")       # Legion's clone
    b.verdict("VN", h, request="RN", execution="x-rev-n")
    m = mworld.merge(h)
    cur = ac.current(mworld.s, ac.verdicts_for(mworld.s, mworld.repo))
    assert cur[h]["verdict"] == "ACCEPT" and "full commit id" in cur[h]["evidence"]
    assert mworld.push().returncode == 0


def test_a_full_id_pass_from_a_review_that_declares_no_checkout_counts(mworld):
    """E2's shape: the review delegations declared only {review_of}."""
    h = mworld.lane("lane1")
    b = mworld.brain
    _review_without_checkout(b, "RN")
    b.verdict("VN", h, request="RN", execution="x-rev-n")
    mworld.merge(h)
    assert ac.current(mworld.s, ac.verdicts_for(mworld.s, mworld.repo))[h]["verdict"] == "ACCEPT"


def test_a_short_id_from_another_node_still_needs_a_checkout_here_and_says_so(mworld):
    h = mworld.lane("lane1")
    b = mworld.brain
    _review_without_checkout(b, "RN", path="/home/dev/src/lanes/probe-e")
    b.verdict("VN", h[:12], request="RN", execution="x-rev-n")
    m = mworld.merge(h)
    assert h not in ac.current(mworld.s, ac.verdicts_for(mworld.s, mworld.repo))
    text = "\n".join(ac.uncovered(mworld.s, mworld.repo, m, exclude=[mworld.base]))
    assert "VN" in text and "short" in text, text


def test_a_checkout_here_that_does_not_hold_the_commit_still_refuses_a_full_id_pass(mworld, tmp_path):
    """rev2 run 61's binding stands where it can be checked: a checkout of this repository on this
    machine must hold the commit."""
    h = mworld.lane("lane1")
    work = tmp_path / "work-checkout"
    _git(mworld.repo, "worktree", "add", "-q", "--detach", str(work), mworld.base)
    _review_without_checkout(mworld.brain, "RH", path=str(work))
    mworld.brain.verdict("VH", h, request="RH", execution="x-rev-h")
    assert h not in ac.current(mworld.s, ac.verdicts_for(mworld.s, mworld.repo))
