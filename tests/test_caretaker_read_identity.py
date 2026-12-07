"""The retained Python route derives the same identity without changing authority."""
from copy import deepcopy

import pytest

import mentis.api as api
from mentis.authority import Authority
from mentis.conversation import text
from mentis.read_access import caretaker
from mentis.worker import permitted


@pytest.fixture
def identity(tmp_path):
    corpus = api.create_corpus(str(tmp_path / "brain"))
    cv = api.brain(corpus).conversations
    owner = cv.resolve_participant("@owner", about="the owner")
    participant = cv.resolve_participant("@steward")
    other = cv.resolve_participant("@Caretaker")
    persona = corpus.create_and_establish(kind="persona", body={
        "name": "Caretaker", "behaviour": "Fixture behaviour", "about": "fixture"},
        attributed_to=owner)
    designation = cv.designate_intake_carrier(participant, persona, attributed_to=owner)
    conversation = cv.open_conversation("Current objective")
    turn = cv.say(conversation, owner, [text("An authorized fixture objective")])
    request = cv.record_act(actor=owner, act="expectation-recorded",
                            conversation=conversation, turn=turn)
    run = cv.record_act(actor=participant, act="execution-started",
                        conversation=conversation, turn=turn, caused_by=request,
                        execution="fixture-execution", runtime="fixture-runtime")
    authority = Authority()
    authority.authorise_for("fixture-execution", {
        "participant": participant, "runtime": "fixture-runtime", "scope": "worker",
        "expectation": request, "conversation": conversation, "run": run, "operations": []})
    token = authority._grant("fixture-execution", corpus.root)
    grant = authority.grant_for(token, corpus.root)
    assert grant is not None
    try:
        yield corpus, cv, grant, {"owner": owner, "participant": participant,
            "other": other, "persona": persona, "designation": designation,
            "authority": authority, "token": token}
    finally:
        corpus.close()


def test_current_minted_run_and_handover_resolve_without_changing_operations(identity):
    corpus, cv, grant, ids = identity
    before = deepcopy(grant)
    operations = permitted(grant["scope"], grant.get("operations"))
    with corpus.atomic():
        assert caretaker(corpus, cv, grant) == {"caretaker": True,
            "owner": ids["owner"], "participant": ids["participant"],
            "designation": ids["designation"]}
        handed = {k: v for k, v in grant.items() if k != "corpus"}
        assert caretaker(corpus, cv, handed)["caretaker"]
    assert grant == before
    assert permitted(grant["scope"], grant.get("operations")) == operations
    assert "initiate_release" not in operations and "open_conversation" not in operations
    ids["authority"].revoke(grant["instance"])
    assert ids["authority"].grant_for(ids["token"], corpus.root) is None


@pytest.mark.parametrize("field", ["participant", "instance", "runtime", "expectation", "conversation", "run"])
def test_forged_run_identity_never_resolves(identity, field):
    corpus, cv, grant, _ = identity
    grant = {**grant, field: "forged"}
    assert not caretaker(corpus, cv, grant)["caretaker"]


def test_persona_alias_organising_and_manual_session_are_not_read_identity(identity):
    corpus, cv, grant, ids = identity
    start = cv._act(grant["run"])
    run = cv.record_act(actor=ids["other"], act="execution-started",
        conversation=grant["conversation"], turn=start["turn"], caused_by=grant["expectation"],
        execution="other-execution", runtime=grant["runtime"])
    spoof = {**grant, "run": run, "instance": "other-execution", "scope": "organising",
             "participant": ids["other"], "persona": ids["persona"],
             "authorized_by": "owner", "alias": "@Caretaker"}
    assert not caretaker(corpus, cv, spoof)["caretaker"]
    assert not caretaker(corpus, cv, {**grant, "scope": "manual-session"})["caretaker"]


@pytest.mark.parametrize("end", ["result-returned", "delivery-failed", "result-recovered", "execution-stop-asked"])
def test_run_end_or_stop_is_rechecked(identity, end):
    corpus, cv, grant, _ = identity
    assert caretaker(corpus, cv, grant)["caretaker"]
    cv.record_act(actor="mentis", act=end, caused_by=grant["run"])
    assert not caretaker(corpus, cv, grant)["caretaker"]


def test_reused_execution_and_its_current_continuation(identity):
    corpus, cv, grant, ids = identity
    start = cv._act(grant["run"])
    run = cv.record_act(actor=ids["participant"], act="execution-started",
        conversation=grant["conversation"], turn=start["turn"], caused_by=grant["expectation"],
        execution=grant["instance"], runtime=grant["runtime"])
    assert not caretaker(corpus, cv, grant)["caretaker"]
    assert caretaker(corpus, cv, {**grant, "run": run})["caretaker"]


def test_ambiguous_designation_is_explicit(identity):
    corpus, cv, grant, ids = identity
    second = cv.designate_intake_carrier(ids["other"], ids["persona"], attributed_to=ids["owner"])
    got = caretaker(corpus, cv, grant)
    assert not got["caretaker"] and got["reason"] == "more than one in force"
    assert set(got["candidates"]) == {ids["designation"], second}


@pytest.mark.parametrize("target,reason", [("designation", "none in force"), ("persona", "persona does not stand")])
def test_ended_designation_or_persona_is_unresolved(identity, target, reason):
    corpus, cv, grant, ids = identity
    deletion = corpus.write(kind="deletion", body={"reason": "fixture ended"}, attributed_to=ids["owner"])
    corpus.write(body={"reason": "fixture ended"}, attributed_to=ids["owner"],
        link={"from": deletion, "to": ids[target], "relation": corpus.superseding_relation()})
    got = caretaker(corpus, cv, grant)
    assert not got["caretaker"] and got["reason"] == reason


def test_foreign_corpus_is_denied(identity, tmp_path):
    corpus, cv, grant, _ = identity
    assert not caretaker(corpus, cv, {**grant, "corpus": "foreign-owner-brain"})["caretaker"]
    foreign = api.create_corpus(str(tmp_path / "foreign"))
    try:
        assert not caretaker(foreign, api.brain(foreign).conversations, grant)["caretaker"]
    finally:
        foreign.close()
