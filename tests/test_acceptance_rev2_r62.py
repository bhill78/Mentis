"""rev2 run 62 (H1, H2 on 9a7f1559).

H1: the owner's per-lane reviewer assignments (12-05 08:20: rev3 lanes) were only in the INSTALLED hook settings; re-installing
from the tracked environments.json dropped them (rev3 refused, Mentis counting in rev3 lanes). The tracked config carries them,
and install-hook never drops or changes an installed lane's assignment, nor removes a reviewer from "*", without the owner's
recorded words.
H2: "mentis" (or "mentis:<anything>") is never a verdicts-file reviewer: `record` refuses it and a hand-written line does not count.
Mentis's reviews count only through the Brain's review-verdict acts.
"""
import json
import pathlib
import sys

import pytest

from tests.test_acceptance_gate import _git, ac, mworld, world  # noqa: F401  (fixtures)

OWNER_RE3_LANES = ("quietfix", "quietfix-needsyou", "distaccept", "distaccept-mars", "longrun",
                   "nodejobs", "nodejobs-mars", "accept6")
ENVIRONMENTS = pathlib.Path(__file__).resolve().parents[1] / "tools" / "env" / "environments.json"


# -- H2 -----------------------------------------------------------------------------------

@pytest.mark.parametrize("name", ["mentis", "mentis:p-rev", "Mentis", " mentis "])
def test_record_refuses_mentis_as_a_file_reviewer(mworld, name):
    h = mworld.lane("lane1")
    with pytest.raises(ac.NotCovered, match="Brain"):
        ac.record(mworld.s, mworld.repo, h, "lane1", name, "ACCEPT", "e")
    assert not mworld.s.verdicts.exists() or h not in mworld.s.verdicts.read_text()


@pytest.mark.parametrize("name", ["mentis", "mentis:p-rev"])
def test_a_hand_written_file_line_by_mentis_does_not_count(mworld, name):
    h = mworld.lane("lane1")
    with open(mworld.s.verdicts, "a", encoding="utf-8") as f:
        f.write(json.dumps({"time": "2026-12-05T09:00:00-05:00", "head": h, "lane": "lane1",
                            "reviewer": name, "verdict": "ACCEPT", "evidence": "e"}) + "\n")
    assert h not in ac.current(mworld.s, ac.verdicts_for(mworld.s, mworld.repo))
    mworld.merge(h)
    assert mworld.push().returncode != 0


def test_the_cli_record_refuses_reviewer_mentis(mworld, tmp_path):
    h = mworld.lane("lane1")
    settings = tmp_path / "s.json"
    settings.write_text(json.dumps(mworld.s.doc), "utf-8")
    rc = ac.main(["--settings", str(settings), "--repo", str(mworld.repo), "record", "--head", h,
                  "--lane", "lane1", "--reviewer", "mentis", "--verdict", "ACCEPT", "--evidence", "e"])
    assert rc == 2


# -- H1 -----------------------------------------------------------------------------------

def test_the_tracked_config_carries_the_owners_rev3_lane_assignments():
    s = ac.Settings(ac.resolve_section(json.loads(ENVIRONMENTS.read_text("utf-8"))), "environments.json")
    for lane in OWNER_RE3_LANES:
        assert s.assigned(lane) == ["rev3", "rev2"], lane
        assert ac.MENTIS_REVIEWER not in s.assigned(lane), lane
    assert "rev2" in s.assigned("any-other-lane")


def test_the_tracked_config_keeps_every_lane_of_this_repositorys_installed_hook():
    """On a machine where the gate is installed for this repository, re-installing from the tracked
    config must not drop or change an installed lane (skipped where no hook is installed)."""
    common = _git(ENVIRONMENTS.parent, "rev-parse", "--path-format=absolute", "--git-common-dir",
                  check=False).stdout.strip()
    installed = pathlib.Path(common or ".") / "hooks" / ac.HOOK_MARK / "settings.json"
    if not common or not installed.exists():
        pytest.skip("no installed acceptance hook for this repository here")
    s = ac.Settings(ac.resolve_section(json.loads(ENVIRONMENTS.read_text("utf-8"))), "environments.json")
    assert ac.reviewer_assignment_changes(json.loads(installed.read_text("utf-8")), s.doc) == []


def _owner_world(world):
    doc = {**world.doc, "reviewers": {"*": ["rev2"], "quietfix": ["rev3", "rev2"]}}
    s = ac.Settings(doc, "installed")
    ac.install_hook(s, world.repo, sys.executable)
    return doc


def _installed(world):
    common = _git(world.repo, "rev-parse", "--path-format=absolute", "--git-common-dir").stdout.strip()
    return json.loads((pathlib.Path(common) / "hooks" / ac.HOOK_MARK / "settings.json").read_text("utf-8"))


@pytest.mark.parametrize("reviewers", [
    {"*": ["rev2", "mentis"]},                                  # the lane dropped (rev2 run 62 P1)
    {"*": ["rev2"], "quietfix": ["rev3", "rev2", "mentis"]},    # the owner's lane widened
    {"*": ["rev2"], "quietfix": ["rev2"]},                      # the owner's lane narrowed
    {"*": ["mentis"], "quietfix": ["rev3", "rev2"]},            # "*" loses its reviewer
])
def test_install_hook_refuses_to_change_an_installed_assignment(world, reviewers):
    before = _owner_world(world)
    with pytest.raises(ac.NotCovered, match="owner"):
        ac.install_hook(ac.Settings({**world.doc, "reviewers": reviewers}, "head"), world.repo, sys.executable)
    assert _installed(world)["reviewers"] == before["reviewers"]


def test_install_hook_keeps_installed_lanes_and_may_add_to_the_default(world):
    _owner_world(world)
    new = {"*": ["rev2", "mentis"], "quietfix": ["rev2", "rev3"], "newlane": ["rev4"]}
    ac.install_hook(ac.Settings({**world.doc, "reviewers": new}, "head"), world.repo, sys.executable)
    assert _installed(world)["reviewers"] == new


def test_install_hook_changes_an_assignment_only_with_the_owners_recorded_words(world):
    _owner_world(world)
    s = ac.Settings({**world.doc, "reviewers": {"*": ["rev2"]}}, "head")
    rc = ac.main(["--settings", str(_settings_file(world, s)), "--repo", str(world.repo), "install-hook",
                  "--owner-words", "owner: quietfix goes back to rev2"])
    assert rc == 0
    assert _installed(world)["reviewers"] == {"*": ["rev2"]}
    rows = [json.loads(x) for x in world.s.overrides.read_text("utf-8").splitlines()]
    assert rows[-1]["what"] == "install-hook reviewers" and "quietfix" in rows[-1]["would_have_refused"]


def _settings_file(world, s):
    p = world.tmp / "head-settings.json"
    p.write_text(json.dumps(s.doc), "utf-8")
    return p
