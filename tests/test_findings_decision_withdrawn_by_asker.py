"""A findings decision its asker withdrew is no longer owed, everywhere Needs You is read.

DAY-TO-DAY, 2026-12-06: the Caretaker withdrew its "what should happen to the 8 things found along
the way?" decision (`withdraw_decision`, a lapse by the asker) after the owner answered in words.
The count kept it (`asking_owner`: `not response_present`, and a reconsideration's
`response_present` ignored the lapse) while the list dropped it (`queue.ts`: lapsed asks are
skipped), so Needs You said 1 and showed nothing.

The asker taking its own question back closes it as LAPSED: not answered, not withdrawn by the
owner, selecting nothing, so every finding stays as it was. A lapse written by anybody else does
not close a findings decision.
"""

from mentis.fluid import home
from mentis.operational import owner_decided
from tests.test_manual_session import _session, world  # noqa: F401


def _offered(world):
    """A trunk that finished with two findings set aside: the decision it put to the owner."""
    st = world["st"]
    _, op = _session(world)
    _, opened = op("open_conversation", name="Findings decision")
    _, request = op("record_request", conversation=opened["conversation"],
                    text="root", follow_up="ask")
    root = request["expectation"]
    _, one = op("record_discovered_work", under=root, work="a cross-Brain gate gap")
    _, two = op("record_discovered_work", under=root, work="a timeline overflow")
    _, outcome = op("record_outcome", expectation=root, outcome="root done", result="done")
    decision = outcome["reconsideration"]["detail"]["decision_expectation"]
    owner = st.cv.expectation_state(decision)["expected_of"]
    return st, op, decision, owner, [one["expectation"], two["expectation"]]


def _owed(st, owner):
    return [i for _, i in home.asking_owner(st.cv, owner)]


def test_the_asker_withdrawing_a_findings_decision_closes_it_without_answering_it(world):
    st, op, decision, owner, findings = _offered(world)
    asker = st.cv._act(decision)["actor"]
    assert decision in _owed(st, owner)
    before = {f: owner_decided(st.cv, f) for f in findings}

    st.cv.record_act(actor=asker, act="expectation-met",
                     conversation=st.cv._act(decision)["conversation"],
                     turn=st.cv._act(decision)["turn"], caused_by=decision,
                     because="the owner answered in their own words",
                     detail={"lapsed": {"reason": "withdrawn-by-asker", "by": asker,
                                        "superseded_by": []}})

    s = st.cv.expectation_state(decision)
    assert s["response_present"] is True
    assert s["lapsed"] and s["lapsed"]["by"] == asker
    assert s["withdrawn"] is None
    # the count and the list are both pages of `asking_owner` (Home's Needs you rule); the
    # client drops lapsed asks, so the server must not keep one either
    assert decision not in _owed(st, owner)
    asking = set(_owed(st, owner))
    (row,) = home._ask_rows(st, [st.cv._act(decision)], owner, asking)
    assert row["open"] is False and row["state"] == "closed"
    assert row["answered"] is False and row["withdrawn"] is False and row["lapsed"] is True
    # nothing was chosen for any finding
    assert {f: owner_decided(st.cv, f) for f in findings} == before


def test_a_lapse_by_anybody_but_the_asker_leaves_a_findings_decision_owed(world):
    st, op, decision, owner, _ = _offered(world)
    other = st.cv.create_participant("@Bystander")
    st.cv.record_act(actor=other, act="expectation-met",
                     conversation=st.cv._act(decision)["conversation"],
                     turn=st.cv._act(decision)["turn"], caused_by=decision,
                     because="not theirs to close",
                     detail={"lapsed": {"reason": "withdrawn-by-asker", "by": other,
                                        "superseded_by": []}})
    assert st.cv.expectation_state(decision)["response_present"] is False
    assert decision in _owed(st, owner)
