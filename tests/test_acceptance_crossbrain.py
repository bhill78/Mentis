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
              "model_chosen_by_caller": False, "requested_model": None,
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

@pytest.mark.parametrize("case", ["none", "caller-named", "model-named", "model-requested", "other-run",
                                  "not-avoided", "undisclosed", "other-disclosure"])
def test_the_authors_runtime_counts_only_by_the_dispatchers_record(mworld, case):
    h = mworld.lane("lane1")
    b = mworld.brain
    if case == "caller-named":
        _dispatched(b, runtime_chosen_by_caller=True)
    elif case == "other-run":
        _dispatched(b, execution="x-elsewhere")
    elif case == "not-avoided":
        _dispatched(b, avoid=None)
    elif case == "model-named":                                 # a model only that runtime offers
        _dispatched(b, model_chosen_by_caller=True)
    elif case == "model-requested":
        _dispatched(b, requested_model="gpt-only-model")
    elif case == "undisclosed":
        _dispatched(b, disclosed=[])
    elif case == "other-disclosure":
        _dispatched(b, disclosed=["capacity unknown: the runtime did not report its quota"])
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


def _work_merging(w, part):
    """A Work branch from the integration line that merges `part` in and adds its own commit."""
    _git(w.repo, "checkout", "-q", "-B", "work", "test/integration")
    (w.repo / "a.txt").write_text("work\n")
    _git(w.repo, "commit", "-qam", "the Work")
    _git(w.repo, "merge", "--no-ff", "-q", part, "-m", "bring in the part")
    head = _git(w.repo, "rev-parse", "HEAD").stdout.strip()
    _git(w.repo, "checkout", "-q", "test/integration")
    return head


def test_one_integrated_review_covers_the_works_delegated_parts(mworld):
    """No duplicate reviews: a Work whose parts were built on their own branches and merged is
    reviewed once, as a whole (the Workflow's integrated review)."""
    w = _two_brains(mworld)
    part = w.lane("part", files=("b.txt",))
    head = _work_merging(w, part)
    w.dd.verdict("V1", head)
    w.merge(head)
    r = w.push()
    assert r.returncode == 0, r.stderr


def test_work_an_override_waived_does_not_inherit_a_later_review(mworld):
    """The owner's override lets unreviewed work onto the integration line once; a later Work that
    merges that line and is reviewed does not make it accepted."""
    w = _two_brains(mworld)
    waived = w.lane("waived", files=("b.txt",))
    m = w.merge(waived)
    r = w.push(env={"MENTIS_ACCEPTANCE_OVERRIDE": f"owner lets {m[:7]} and {waived[:7]} through once"})
    assert r.returncode == 0, r.stderr
    row = json.loads(w.s.overrides.read_text().splitlines()[-1])
    assert waived[:12] in row["waived"]
    head = _work_merging(w, w.lane("part", files=("b.txt",)))  # the next Work starts from the line
    w.dd.verdict("V1", head)                                   # and is reviewed as a whole
    top = w.merge(head)
    why = ac.uncovered(w.s, w.repo, top)
    assert any(why_line.startswith(waived[:12]) for why_line in why), why
    assert not any(why_line.startswith(head[:12]) for why_line in why), why
    w.verdict(waived, "ACCEPT", lane="waived")                 # its own acceptance covers it
    assert ac.uncovered(w.s, w.repo, top) == []


def test_a_waived_commit_on_the_reviewed_works_own_line_is_covered_by_its_review(mworld):
    """The SVG stage-1 shape: the Work's own commits were waived to reach TEST, then its review
    (recorded where it was coordinated) covers them."""
    w = _two_brains(mworld)
    own = w.lane("work")
    m = w.merge(own)
    assert w.push(env={"MENTIS_ACCEPTANCE_OVERRIDE": f"owner lets {m[:7]} {own[:7]} through"}).returncode == 0
    w.dd.verdict("V1", own)
    assert ac.uncovered(w.s, w.repo, m) == []


def _release_override(w, candidate, words):
    """The release tool's path: the refusal, the owner's words checked, then recorded (a waived
    commit already pushed surfaces at a release, not at the next push)."""
    why = ac.uncovered(w.s, w.repo, candidate)
    assert ac.override_unmet(words, candidate, why) == [], why
    ac.record_override(w.s, "deploy test", candidate, words, " | ".join(why),
                       [c for c, _ in ac.refused_commits(why)])


def _direct(w, name):
    (w.repo / "b.txt").write_text(name)
    _git(w.repo, "commit", "-qam", name)
    return _git(w.repo, "rev-parse", "HEAD").stdout.strip()


def test_a_second_waiver_does_not_let_an_unrelated_review_cover_a_waived_commit(mworld):
    """Review finding A': the owner names a waived commit again at the next release, whose
    candidate merged an unrelated reviewed Work branched after the first override."""
    w = _two_brains(mworld)
    waived = _direct(w, "direct unreviewed")
    assert w.push(env={"MENTIS_ACCEPTANCE_OVERRIDE": f"owner lets {waived[:7]} through"}).returncode == 0
    unrelated = _work_merging(w, w.lane("part", files=("b.txt",)))
    w.dd.verdict("V1", unrelated)
    m2 = w.merge(unrelated)
    _release_override(w, m2, f"owner releases {m2[:7]}, again waiving {waived[:7]}")
    why = ac.uncovered(w.s, w.repo, m2)
    assert any(x.startswith(waived[:12]) for x in why), why


def test_the_reviewed_works_own_commits_stay_covered_after_a_later_waiver(mworld):
    w = _two_brains(mworld)
    own = w.lane("work")
    m = w.merge(own)
    assert w.push(env={"MENTIS_ACCEPTANCE_OVERRIDE": f"owner lets {m[:7]} {own[:7]} through"}).returncode == 0
    w.dd.verdict("V1", own)
    later = _direct(w, "a later unreviewed commit")
    _release_override(w, later, f"owner releases {later[:7]}")
    why = ac.uncovered(w.s, w.repo, later)
    assert not any(x.startswith(own[:12]) for x in why), why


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


def test_a_waived_commit_on_the_line_is_not_covered_by_a_later_unrelated_review(mworld):
    """Review finding A: a commit let through by an override sits on the integration line; a later,
    unrelated Work branched from that line has it on its own first-parent line, and its review
    still does not cover it."""
    w = _two_brains(mworld)
    (w.repo / "b.txt").write_text("direct\n")
    _git(w.repo, "commit", "-qam", "direct unreviewed commit on integration")
    waived = _git(w.repo, "rev-parse", "HEAD").stdout.strip()
    assert w.push(env={"MENTIS_ACCEPTANCE_OVERRIDE": f"owner lets {waived[:7]} through once"}).returncode == 0
    _git(w.repo, "checkout", "-q", "-B", "work", "test/integration")
    (w.repo / "a.txt").write_text("work\n")
    _git(w.repo, "commit", "-qam", "unrelated Work")
    head = _git(w.repo, "rev-parse", "HEAD").stdout.strip()
    _git(w.repo, "checkout", "-q", "test/integration")
    w.dd.verdict("V1", head)
    top = w.merge(head)
    why = ac.uncovered(w.s, w.repo, top)
    assert any(x.startswith(waived[:12]) for x in why), why
    assert not any(x.startswith(head[:12]) for x in why), why


# -- the owner's override is bound to what it names ---------------------------------------------

def test_an_override_waives_exactly_the_commits_the_owner_names(world):
    rejected = world.lane("lane1")
    world.verdict(rejected, "CHANGES NEEDED")
    other = world.lane("lane2", files=("b.txt",))
    world.merge(rejected)
    m = world.merge(other)
    r = world.push(env={"MENTIS_ACCEPTANCE_OVERRIDE": "I authorize this override"})
    assert r.returncode != 0 and "do not name the commit" in r.stderr
    r = world.push(env={"MENTIS_ACCEPTANCE_OVERRIDE": f"I authorize {m[:7]}"})
    assert r.returncode != 0 and f"{rejected[:12]} is rejected" in r.stderr
    assert f"{other[:12]} is not accepted" in r.stderr, "unnamed unaccepted work does not ride along"
    assert "name each of:" in r.stderr and rejected[:9] in r.stderr and other[:9] in r.stderr
    r = world.push(env={"MENTIS_ACCEPTANCE_OVERRIDE": f"I authorize {m[:7]}, including rejected {rejected[:9]}"})
    assert r.returncode != 0 and f"{other[:12]} is not accepted" in r.stderr and "is rejected" not in r.stderr
    assert not world.s.overrides.exists() or not world.s.overrides.read_text().strip(), \
        "an override that cannot be applied is not recorded"
    r = world.push(env={"MENTIS_ACCEPTANCE_OVERRIDE":
                        f"I authorize {m[:7]}, including rejected {rejected[:9]} and lane2 {other[:8]}"})
    assert r.returncode == 0, r.stderr
    row = json.loads(world.s.overrides.read_text().splitlines()[-1])
    assert row["commit"] == m and rejected[:12] in row["would_have_refused"]
    assert {rejected[:12], other[:12]} <= set(row["waived"])


def test_work_fast_forwarded_onto_the_line_is_not_waived_by_naming_the_candidate(world):
    """Review finding B: a stranger fast-forwarded in sits on the candidate's first-parent line."""
    mine = world.lane("lane1")                                   # branched before the stranger
    world.verdict(mine, "ACCEPT")
    stranger = world.lane("lane2", files=("b.txt",))
    _git(world.repo, "merge", "-q", "--ff-only", stranger)       # on the candidate's first-parent line
    m = world.merge(mine)
    r = world.push(env={"MENTIS_ACCEPTANCE_OVERRIDE": f"owner: ship {m[:7]}"})
    assert r.returncode != 0 and f"{stranger[:12]} is not accepted" in r.stderr
    r = world.push(env={"MENTIS_ACCEPTANCE_OVERRIDE": f"owner: ship {m[:7]} and lane2 {stranger[:7]}"})
    assert r.returncode == 0, r.stderr


def test_every_refusal_line_form_names_its_commit():
    """Review finding C: every line form `uncovered` and `ci_blockers` write, behind either release
    tool prefix, yields its commit (and whether it is a rejection)."""
    c = "0123456789ab"
    lines = {
        f'{c} "subject" has no current ACCEPT (on it or a head containing it) and is not a clean merge': False,
        f"{c} (lane1) has a current CHANGES NEEDED from rev2 (t) and no later ACCEPT of a head containing it": True,
        f"{c} (lane1, slice 'x') has a current CHANGES NEEDED from rev2 (t) and no later slice ACCEPT": True,
        f"{c} (lane1) requires slice 'x', which has no current ACCEPT": True,
        f"{c} has no local CI result on required platform win (MARS: how)": False,
        f"{c}'s current local CI result on required platform win is failed": False,
        f"{c}'s local CI pass on win was produced by a ci/local_ci.py no reviewer accepted": False,
    }
    for text, rejected in lines.items():
        for prefix in ("", f"acceptance (mars {c}): ", f"local CI (mars {c}): "):
            assert ac.refused_commits([prefix + text]) == [(c, rejected)], prefix + text
    assert ac.refused_commits(["the Brain whose reviews count (x) could not be read: e"]) == []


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


def test_a_hook_installed_from_a_bare_settings_file_is_current(world, tmp_path):
    """`install-hook --settings <file>` (or from the hook's own settings.json, by any path form) is
    not an environments file: the hook compares only its code, and is in force."""
    bare = tmp_path / "bare-settings.json"
    bare.write_text(json.dumps(world.doc), "utf-8")
    ac.install_hook(ac.Settings(json.loads(bare.read_text("utf-8")), str(bare)), world.repo, sys.executable)
    assert ac.hook_installed(world.repo) is None
    own = _home(world) / "settings.json"
    ac.install_hook(ac.Settings(json.loads(own.read_text("utf-8")), str(own).replace("\\", "/")),
                    world.repo, sys.executable)
    assert ac.hook_installed(world.repo) is None


def test_a_hook_whose_source_is_gone_refuses(world, tmp_path):
    tool = tmp_path / "removed-worktree" / "acceptance.py"
    tool.parent.mkdir()
    shutil.copyfile(ac.__file__, tool)
    settings = _home(world) / "settings.json"
    doc = json.loads(settings.read_text("utf-8"))
    doc[ac.INSTALLED_FROM] = {"tool": str(tool), "config": None}
    settings.write_text(json.dumps(doc), "utf-8")
    assert ac.hook_installed(world.repo) is None
    shutil.rmtree(tool.parent)
    assert "is gone" in (ac.hook_installed(world.repo) or "")


def test_an_act_both_brains_hold_counts_once(mworld):
    """TEST's Brain began as a copy of DAY-TO-DAY's: the same review act in both is one verdict."""
    w = _two_brains(mworld)
    h = w.lane("lane1")
    w.merge(h)
    w.brain.verdict("V1", h)
    w.dd.verdict("V1", h)
    hits = [v for v in ac.verdicts_for(w.s, w.repo) if v.get(ac.BRAIN_MARK) == "V1"]
    assert len(hits) == 1
    assert w.push().returncode == 0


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
