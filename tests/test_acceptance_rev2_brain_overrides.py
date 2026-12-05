"""rev2 run 61 (G1, G2 on b7dbb631, kept as regression tests): does a Mentis review pass, recorded AFTER an assigned reviewer's CHANGES NEEDED
for the same head, by the reviewer of a Work unrelated to that head, turn the head ACCEPT and let the push through?
Copied next to tests/test_acceptance_gate.py and run with its fixtures."""
import time

from tests.test_acceptance_gate import ac, mworld, world  # noqa: F401  (fixtures)


def test_rev2_brain_pass_supersedes_an_assigned_reviewers_changes_needed(mworld):
    h = mworld.lane("lane1")
    mworld.verdict(h, "CHANGES NEEDED")                       # rev2, the assigned reviewer, rejects h
    m = mworld.merge(h)
    assert mworld.push().returncode != 0, "rejected head refused"
    b = mworld.brain
    b.t = time.time() + 5                                      # a later act in the Brain
    # an unrelated Work U inside the same carrier; its reviewer passes the rejected head's commit
    b.act("U", "expectation-recorded", "p-carrier", caused_by="E", about=["p-other-builder"],
          detail={"constraints": {"runtime": "claude"}})
    b.review("RU", of="U", asked="p-rev")
    b.verdict("VU", h, request="RU", execution="x-rev-u")
    cur = ac.current(mworld.s, ac.verdicts_for(mworld.s, mworld.repo))[h]
    print("current:", cur["verdict"], cur["lane"], cur["reviewer"])
    r = mworld.push()
    print("push rc:", r.returncode, r.stderr[-300:])
    assert cur["verdict"] == "CHANGES NEEDED" and r.returncode != 0, \
        "a Mentis pass from an unrelated Work superseded the assigned reviewer's CHANGES NEEDED"


def test_rev2_brain_pass_counts_in_a_lane_assigned_to_another_reviewer(mworld):
    # the owner assigns lane1 to rev3 only (as for quietfix/distaccept/... 12-05 08:20)
    doc = {**mworld.s.doc, "reviewers": {"lane1": ["rev3"], "*": ["rev2"]}}
    mworld.s = ac.Settings(doc, "test")
    h = mworld.lane("lane1")
    mworld.brain.verdict("V1", h)                              # a Mentis reviewer, not rev3
    cur = ac.current(mworld.s, ac.verdicts_for(mworld.s, mworld.repo)).get(h)
    print("current:", cur and (cur["verdict"], cur["lane"], cur["reviewer"]))
    assert cur is None, "a Mentis verdict counted in a lane the owner assigned to rev3"
