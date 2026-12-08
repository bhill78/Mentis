"""Owner feedback 2026-12-07: moving work with an open decision for the owner is building with
the decision open; work that is not moving still waits on the owner. Rust's twin:
crates/mentis-server/src/work_stage.rs `owed_while_moving`."""
from mentis.operational import stage


def _plain(v, owed_n, seen=None):
    out = stage._plain({"value": v}, v, owed_n, False, seen, None, [], lambda a: 0)
    return out["stage"], out["stage_words"]


def test_running_with_one_decision_is_building():
    assert _plain("running", 1) == ("building", "Building · 1 decision open for you")
    assert _plain("continuing", 2) == ("building", "Building · 2 decisions open for you")
    assert _plain("started-no-end", 1, "live") == ("building", "Building · 1 decision open for you")


def test_waiting_with_a_decision_still_needs_the_owner():
    assert _plain("waiting-on-you", 1) == ("awaiting_owner", "Needs your decision")
    assert _plain("waiting-on-you", 3) == ("awaiting_owner", "Needs your decision · 3 open")
    assert _plain("failed", 1)[0] == "awaiting_owner"
