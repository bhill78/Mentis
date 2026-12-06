"""Cross-Brain acceptance evidence and release integrity (maintenance, 2026-12-06).

Incident: the SVG stage-1 Work was coordinated and independently reviewed in DAY-TO-DAY, but the
gate read Mentis's reviews only from TEST's Brain, and its same-runtime rule ignored the
dispatcher's record that no other runtime could take the review (the Workflow's stated
exception). The owner's override that followed was pushed from a clone whose hook was a two-day-old
copy (rev2 alone assigned, no Brain reviews); that copy reported an already-corrected nodejobs
commit as rejected, and the override waived it unnamed. Separately, an ACCEPT recorded for a merge
that integrated one fix covered everything the merge brought in.

These tests use the real repositories, bare remote and installed hook of test_acceptance_gate.
"""

from __future__ import annotations

import json
import shutil
import sys

import pytest

from tests.test_acceptance_gate import Brain, _Cfg, _git, ac, me, mworld, world  # noqa: F401 (fixtures)


def _two_brains(w):
    """TEST's Brain (the fixture's) and DAY-TO-DAY's, both counting; the hook re-installed."""
    w.dd = Brain(w.tmp / "dd-brain")
    w.dd.checkout = str(w.repo)
    w.dd.review("R1")
    doc = {**w.s.doc, "mentis_reviews": {"brains": [
        {"environment": "test", "brain": str(w.brain.folder)},
        {"environment": "day-to-day", "brain": str(w.dd.folder)}]}}
    w.s = ac.Settings(doc, "test")
    ac.install_hook(w.s, w.repo, sys.executable)
    return w


def _dispatched(brain, request="R1", execution="x-rev", rt="claude", **over):
    """The dispatcher's execution-started act for a review run, as `mars.chooser` records one it
    could not place on another runtime."""
    detail = {"selected_runtime": rt, "runtime_chosen_by_caller": False, "requested_runtime": None,
              "selection_inputs": {"avoid": rt, "disclosed": [
                  f"this review runs on {rt}, the runtime the reviewed work ran on: nothing else could "
                  f"take it, so it is not independent by runtime"]}}
    for k, v in over.items():
        if k in ("avoid", "disclosed"):
            detail["selection_inputs"][k] = v
        else:
            detail[k] = v
    return brain.act(f"start-{execution}", "execution-started", "p-rev", caused_by=request,
                     execution=execution, runtime=rt, detail=detail)


# -- the originating Brain's evidence ----------------------------------------------------------

def test_a_review_recorded_in_the_originating_brain_counts_and_test_only_does_not(mworld):
    w = _two_brains(mworld)
    h = w.lane("lane1")
    m = w.merge(h)
    w.dd.verdict("V1", h)                                       # reviewed where the Work lives
    test_only = ac.Settings({**w.s.doc, "mentis_reviews": {"brain": str(w.brain.folder)}}, "t")
    why = ac.uncovered(test_only, w.repo, m, exclude=[w.base])
    assert why and "no current ACCEPT" in why[0], "the old configuration: TEST's Brain alone"
    assert ac.uncovered(w.s, w.repo, m, exclude=[w.base]) == []
    v = ac.current(w.s, ac.verdicts_for(w.s, w.repo))[h]
    assert v["verdict"] == "ACCEPT" and "day-to-day's Brain" in v["evidence"]
    r = w.push()
    assert r.returncode == 0, r.stderr


def test_missing_evidence_refuses_in_both_brains(mworld):
    w = _two_brains(mworld)
    h = w.lane("lane1")
    w.merge(h)
    r = w.push()
    assert r.returncode != 0 and "no current ACCEPT" in r.stderr


def test_a_block_in_the_originating_brain_refuses_although_the_other_brain_passes(mworld):
    w = _two_brains(mworld)
    h = w.lane("lane1")
    w.merge(h)
    w.brain.verdict("V1", h)                                    # TEST's Brain: a pass
    w.dd.verdict("V2", h, verdict="block", execution="x-rev-2")  # DAY-TO-DAY's: a later block
    r = w.push()
    assert r.returncode != 0 and "CHANGES NEEDED" in r.stderr


def test_an_unreadable_brain_refuses_everything(mworld):
    w = _two_brains(mworld)
    h = w.lane("lane1")
    w.merge(h)
    w.brain.verdict("V1", h)
    (w.dd.folder / "corpus.db").rename(w.dd.folder / "moved.db")
    assert w.push().returncode != 0, "a block recorded in the unreadable Brain could not be seen"


def test_a_named_environment_without_a_brain_refuses(world):
    doc = {"acceptance": {**world.doc, "mentis_reviews": {"environments": ["test", "day-to-day"]}},
           "environments": {"test": {"brain": "x"}, "day-to-day": {}}}
    with pytest.raises(ac.NotCovered, match="names no Brain"):
        ac.Settings(ac.resolve_section(doc), "t")


def test_each_brain_judges_its_own_verdicts(mworld):
    """A review request in one Brain does not make a verdict in the other one count: the Work, the
    request and the reviewer are looked up only in the Brain that holds the verdict."""
    w = _two_brains(mworld)
    h = w.lane("lane1")
    w.merge(h)
    w.dd.act("Rx", "expectation-recorded", "p-carrier", caused_by="E", about=["p-rev"],
             detail={"repository": {"path": str(w.repo), "review_of": "W-only-in-test"}})
    w.dd.verdict("V1", h, request="Rx")
    assert w.push().returncode != 0


# -- independence: the dispatcher's record, never the reviewer's word ---------------------------

@pytest.mark.parametrize("case", ["none", "caller-named", "other-run", "not-avoided", "undisclosed"])
def test_the_authors_runtime_counts_only_by_the_dispatchers_record(mworld, case):
    h = mworld.lane("lane1")
    b = mworld.brain
    if case == "caller-named":
        _dispatched(b, runtime_chosen_by_caller=True)
    elif case == "other-run":
        _dispatched(b, execution="x-elsewhere")
    elif case == "not-avoided":
        _dispatched(b, avoid=None)
    elif case == "undisclosed":
        _dispatched(b, disclosed=[])
    b.verdict("V", h, runtime="claude")                        # the Work's runtime
    mworld.merge(h)
    assert mworld.push().returncode != 0
    assert h not in ac.current(mworld.s, ac.verdicts_for(mworld.s, mworld.repo))


def test_the_authors_runtime_counts_when_the_dispatcher_records_nothing_else_could_take_it(mworld):
    h = mworld.lane("lane1")
    start = _dispatched(mworld.brain)
    mworld.brain.verdict("V", h, runtime="claude")
    mworld.merge(h)
    r = mworld.push()
    assert r.returncode == 0, r.stderr
    v = ac.current(mworld.s, ac.verdicts_for(mworld.s, mworld.repo))[h]
    assert start in v["evidence"]


def test_the_exception_never_admits_the_author_participant_or_run(mworld):
    h = mworld.lane("lane1")
    b = mworld.brain
    _dispatched(b, execution="x-builder")
    b.verdict("V", h, runtime="claude", execution="x-builder")  # the Builder's own run
    mworld.merge(h)
    assert mworld.push().returncode != 0


# -- bound to the reviewed candidate and its changes ---------------------------------------------

def test_a_stale_pass_does_not_cover_later_commits(mworld):
    w = _two_brains(mworld)
    h = w.lane("lane1")
    w.dd.verdict("V1", h)
    later = w.lane("lane1", start="lane1")                      # committed after the review
    w.merge(later)
    r = w.push()
    assert r.returncode != 0 and later[:12] in r.stderr and h[:12] not in r.stderr.split("Refused")[0]


def test_a_pass_of_another_commit_or_checkout_does_not_count(mworld, tmp_path):
    w = _two_brains(mworld)
    h = w.lane("lane1")
    other = w.lane("lane2")
    w.dd.verdict("V1", other)                                   # mismatched: another commit
    w.merge(h)
    assert w.push().returncode != 0
    w.dd.review("R9", checkout=str(tmp_path / "elsewhere"))     # a checkout not on this machine...
    w.dd.verdict("V2", h[:12], request="R9", execution="x-9")   # ...and a short id: unbound
    assert w.push().returncode != 0


def test_a_mentis_pass_covers_its_own_line_not_work_merged_into_it(mworld):
    w = _two_brains(mworld)
    stranger = w.lane("stranger", files=("b.txt",))             # never reviewed
    _git(w.repo, "checkout", "-q", "-B", "work", "test/integration")
    (w.repo / "a.txt").write_text("work\n")
    _git(w.repo, "commit", "-qam", "the Work")
    _git(w.repo, "merge", "--no-ff", "-q", stranger, "-m", "bring in the stranger")
    head = _git(w.repo, "rev-parse", "HEAD").stdout.strip()
    _git(w.repo, "checkout", "-q", "test/integration")
    w.dd.verdict("V1", head)                                    # the Work's review of its head
    w.merge(head)
    r = w.push()
    assert r.returncode != 0 and stranger[:12] in r.stderr, "a merged-in stranger inherited the pass"
    w.verdict(stranger, "ACCEPT", lane="stranger")              # its own acceptance
    assert w.push().returncode == 0


def _hand_resolved_merge(world):
    """lane1 accepted and merged; lane2 (never reviewed) merged with a hand edit: not clean."""
    a = world.lane("lane1")
    b = world.lane("lane2", files=("b.txt",))
    world.verdict(a, "ACCEPT")
    first = world.merge(a)
    _git(world.repo, "merge", "-q", "--no-ff", b, "-m", "integrate lane2")
    (world.repo / "b.txt").write_text("resolved by hand\n")
    _git(world.repo, "commit", "-q", "-a", "--amend", "--no-edit")
    return first, b, _git(world.repo, "rev-parse", "HEAD").stdout.strip()


def test_a_merge_accept_says_what_it_covered(world):
    first, b, m = _hand_resolved_merge(world)
    with pytest.raises(ac.NotCovered, match="is a merge"):
        world.verdict(m, "ACCEPT", lane="batch")
    # reviewed against the line it lands on: base..head includes lane2's commit
    world.verdict(m, "ACCEPT", lane="batch", base=first)
    assert world.push().returncode == 0


def test_a_merge_accept_scoped_to_the_merge_leaves_the_merged_work_uncovered(world):
    first, b, m = _hand_resolved_merge(world)
    # reviewed as the merge alone (against lane2's head): lane2's own work is not covered by it
    world.verdict(m, "ACCEPT", lane="batch", base=b)
    r = world.push()
    assert r.returncode != 0 and f'{b[:12]} "' in r.stderr and f'{m[:12]} "' not in r.stderr
    world.verdict(b, "ACCEPT", lane="lane2")
    assert world.push().returncode == 0


def test_a_merge_accept_with_base_does_not_answer_a_rejection_below_its_base(world):
    bad = world.lane("lane1")
    world.verdict(bad, "CHANGES NEEDED")
    _git(world.repo, "checkout", "-q", "-B", "carry", bad)
    (world.repo / "b.txt").write_text("unrelated\n")
    _git(world.repo, "commit", "-qam", "unrelated on top")
    top = _git(world.repo, "rev-parse", "HEAD").stdout.strip()
    _git(world.repo, "checkout", "-q", "test/integration")
    world.verdict(top, "ACCEPT", lane="lane1", base=bad)        # reviewed only what is above bad
    world.merge(top)
    r = world.push()
    assert r.returncode != 0 and bad[:12] in r.stderr and "CHANGES NEEDED" in r.stderr


def test_a_superseded_mentis_pass_does_not_count(mworld):
    w = _two_brains(mworld)
    h = w.lane("lane1")
    w.merge(h)
    w.dd.verdict("V1", h)
    w.dd.verdict("V2", h, verdict="incomplete", execution="x-rev-2")
    assert w.push().returncode != 0


# -- the owner's override is bound to what it names ---------------------------------------------

def test_an_override_must_name_the_candidate_and_each_rejection_it_waives(world):
    rejected = world.lane("lane1")
    world.verdict(rejected, "CHANGES NEEDED")
    other = world.lane("lane2", files=("b.txt",))
    world.merge(rejected)
    m = world.merge(other)
    r = world.push(env={"MENTIS_ACCEPTANCE_OVERRIDE": "I authorize this override"})
    assert r.returncode != 0 and "do not name the commit" in r.stderr
    r = world.push(env={"MENTIS_ACCEPTANCE_OVERRIDE": f"I authorize {m[:7]}"})
    assert r.returncode != 0 and f"{rejected[:12]} is rejected" in r.stderr
    assert not world.s.overrides.exists() or not world.s.overrides.read_text().strip(), \
        "an override that cannot be applied is not recorded"
    r = world.push(env={"MENTIS_ACCEPTANCE_OVERRIDE": f"I authorize {m[:7]}, including rejected {rejected[:9]}"})
    assert r.returncode == 0, r.stderr
    row = json.loads(world.s.overrides.read_text().splitlines()[-1])
    assert row["commit"] == m and rejected[:12] in row["would_have_refused"]


def test_the_release_tool_override_names_the_release_and_each_rejection(world, monkeypatch):
    monkeypatch.setattr(me, "lifecycle_log", lambda *a, **k: None)
    rejected = world.lane("lane1")
    world.verdict(rejected, "CHANGES NEEDED")
    m = world.merge(rejected)
    cfg = _Cfg(world, m)
    rid = f"20261206-{m[:7]}-0000abcd"
    why = me.acceptance_gate(cfg, rid, "deploy test", f"owner approves release {rid}")
    assert why and any("is rejected" in w for w in why)
    assert me.acceptance_gate(cfg, rid, "deploy test",
                              f"owner approves release {rid}, waiving {rejected[:8]}") == []


# -- a clone's hook judges by the installed gate -------------------------------------------------

def _home(w):
    return w.repo / ".git" / "hooks" / ac.HOOK_MARK


def test_a_hook_older_than_the_installed_gate_refuses(world, tmp_path):
    tool = tmp_path / "installed" / "acceptance.py"
    tool.parent.mkdir()
    shutil.copyfile(ac.__file__, tool)
    settings = _home(world) / "settings.json"
    doc = json.loads(settings.read_text("utf-8"))
    doc[ac.INSTALLED_FROM] = {"tool": str(tool), "config": None}
    settings.write_text(json.dumps(doc), "utf-8")
    assert ac.hook_installed(world.repo) is None
    tool.write_text(tool.read_text("utf-8") + "\n# the installed gate moved on\n", "utf-8")
    assert "older than the installed gate" in (ac.hook_installed(world.repo) or "")
    h = world.lane("lane1")
    world.verdict(h, "ACCEPT")
    world.merge(h)
    r = world.push(env={"MENTIS_ACCEPTANCE_OVERRIDE": "owner words naming nothing"})
    assert r.returncode != 0 and "older than the installed gate" in r.stderr


def test_a_hook_whose_environments_file_changed_refuses_until_reinstalled(world, tmp_path):
    cfg = tmp_path / "environments.json"
    cfg.write_text(json.dumps({"acceptance": world.doc}), "utf-8")
    s = ac.settings_from_config(cfg)
    ac.install_hook(s, world.repo, sys.executable)
    assert ac.hook_installed(world.repo) is None
    cfg.write_text(json.dumps({"acceptance": {**world.doc, "reviewers": {"*": ["rev2", "rev3"]}}}), "utf-8")
    assert "changed since" in (ac.hook_installed(world.repo) or "")
    h = world.lane("lane1")
    world.verdict(h, "ACCEPT")
    world.merge(h)
    assert world.push().returncode != 0
    ac.install_hook(ac.settings_from_config(cfg), world.repo, sys.executable)
    assert world.push().returncode == 0


def test_a_hook_installed_before_it_recorded_its_source_refuses(world):
    settings = _home(world) / "settings.json"
    doc = json.loads(settings.read_text("utf-8"))
    doc.pop(ac.INSTALLED_FROM, None)
    settings.write_text(json.dumps(doc), "utf-8")
    assert "does not say which installed gate" in (ac.hook_installed(world.repo) or "")
    h = world.lane("lane1")
    world.verdict(h, "ACCEPT")
    world.merge(h)
    assert world.push().returncode != 0
