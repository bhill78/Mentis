"""The Caretaker authority model in the Python twin (`mentis.read_access`,
`mentis.artifacts.caretaker_evidence`), case by case: who reads as the
Caretaker (N1), what still holds against it (N2), deleted material marked for
every reader, and paged, work-scoped history. The Rust twin's tests are
`crates/mentis-server/tests/caretaker_{read_identity,evidence_handoff,artifact_reads}.rs`."""
import base64

import pytest

import mentis.api as api
from mentis import artifacts, worker
from mentis.conversation import text, versions
from mentis.read_access import caretaker


@pytest.fixture
def brain(tmp_path):
    corpus = api.create_corpus(str(tmp_path / "brain"))
    cv = api.brain(corpus).conversations
    owner = cv.resolve_participant("@owner", about="the owner")
    steward = cv.resolve_participant("@steward")
    builder = cv.resolve_participant("@builder")
    persona = corpus.create_and_establish(kind="persona", body={
        "name": "Caretaker", "behaviour": "Fixture behaviour", "about": "fixture"},
        attributed_to=owner)
    designation = cv.designate_intake_carrier(steward, persona, attributed_to=owner)
    a = cv.open_conversation("Source A")
    b = cv.open_conversation("Investigation B")
    for cid in (a, b):
        for who in (owner, steward, builder):
            cv.join(who, cid, attributed_to=owner)
    ids = dict(owner=owner, steward=steward, builder=builder, persona=persona,
               designation=designation, a=a, b=b)
    try:
        yield corpus, cv, ids
    finally:
        corpus.close()


def _request(cv, cid, by, *, caused_by=None, execution=None, words="work", **more):
    turn = cv.say(cid, by, [text(words)])
    return cv.record_act(actor=by, act="expectation-recorded", conversation=cid,
                         turn=turn, caused_by=caused_by, execution=execution,
                         detail={"expects": "result", **more})


def _run(cv, exp, who, execution):
    asked = cv._act(exp)
    run = cv.record_act(actor=who, act="execution-started",
                        conversation=asked["conversation"], turn=asked["turn"],
                        caused_by=exp, execution=execution, runtime="fixture")
    return {"participant": who, "instance": execution, "runtime": "fixture",
            "scope": "worker", "expectation": exp, "conversation": asked["conversation"],
            "run": run, "delivered": [], "operations": []}


def _returned(corpus, cv, exp, who, cid, data, key):
    g = dict(participant=who, instance="src-" + key, runtime="fixture", scope="worker",
             expectation=exp, conversation=cid, delivered=[])
    return worker._operate(worker.Surface(corpus.root, corpus=corpus), "return_artifact",
                           dict(bytes_b64=base64.b64encode(data).decode(),
                                claimed_name=key + ".md", media_type="text/markdown",
                                op_key=key), g)["ref"]


def test_stewardship_scope_is_the_request_lineage(brain):
    corpus, cv, ids = brain
    owner, steward, builder, b = ids["owner"], ids["steward"], ids["builder"], ids["b"]
    asked = _request(cv, b, owner)
    main = _run(cv, asked, steward, "exe-main")
    got = caretaker(corpus, cv, main)
    assert got["caretaker"] and got["origin"] == asked
    # A Caretaker line, two levels deep, under the owner's request.
    line = _request(cv, b, steward, caused_by=asked)
    deeper = _request(cv, b, steward, caused_by=line)
    for exp, exe in ((line, "exe-line"), (deeper, "exe-deeper")):
        got = caretaker(corpus, cv, _run(cv, exp, steward, exe))
        assert got["caretaker"] and got["origin"] == asked
    # Work the Caretaker recorded in its own in-scope run.
    own = _request(cv, b, steward, execution="exe-main")
    assert caretaker(corpus, cv, _run(cv, own, steward, "exe-own"))["caretaker"]
    # Another Participant asks the Caretaker -- naming its Persona -- directly, or under the
    # owner's request: an ordinary run. So is a Caretaker line under that proxy request.
    proxy = _request(cv, b, builder)
    proxy_run = {**_run(cv, proxy, steward, "exe-proxy"), "persona": ids["persona"]}
    got = caretaker(corpus, cv, proxy_run)
    assert not got["caretaker"] and "another Participant" in got["reason"]
    relay = _request(cv, b, builder, caused_by=asked)
    assert not caretaker(corpus, cv, _run(cv, relay, steward, "exe-relay"))["caretaker"]
    laundered = _request(cv, b, steward, caused_by=proxy)
    assert not caretaker(corpus, cv, _run(cv, laundered, steward, "exe-l"))["caretaker"]
    # Work the Caretaker recorded in the proxy run, in no run, or in another's run.
    for execution, exe in (("exe-proxy", "exe-p2"), (None, "exe-orphan")):
        exp = _request(cv, b, steward, execution=execution)
        assert not caretaker(corpus, cv, _run(cv, exp, steward, exe))["caretaker"]
    _run(cv, _request(cv, b, owner), builder, "exe-builder")
    foreign = _request(cv, b, steward, execution="exe-builder")
    assert not caretaker(corpus, cv, _run(cv, foreign, steward, "exe-f"))["caretaker"]
    # A lineage that leaves the record is out (fail closed).
    dangling = _request(cv, b, steward, caused_by="opr-nowhere")
    assert not caretaker(corpus, cv, _run(cv, dangling, steward, "exe-d"))["caretaker"]


def test_agent_restriction_passes_owner_confidentiality_holds(brain):
    corpus, cv, ids = brain
    owner, steward, builder, a, b = (ids[k] for k in ("owner", "steward", "builder", "a", "b"))
    restricted = _request(cv, a, owner)
    artifacts.restrict(cv, restricted, by=builder, because="agent reach discipline")
    secret = _request(cv, a, owner)
    artifacts.restrict(cv, secret, by=owner, because="owner: confidential")
    open_ref = _returned(corpus, cv, restricted, builder, a, b"agent-restricted", "r")
    secret_ref = _returned(corpus, cv, secret, builder, a, b"owner-confidential", "s")
    run = _run(cv, _request(cv, b, owner), steward, "exe-main")
    why, _ = artifacts.reachable(corpus, cv, run, open_ref)
    assert why["because"] == "caretaker-held-evidence" and why["restriction"] == restricted
    why, why_not = artifacts.reachable(corpus, cv, run, secret_ref)
    assert why is None and "the owner restricted" in why_not and secret in why_not
    # The restricted line itself still reaches its own returns, by the ordinary rule.
    inside = _run(cv, secret, builder, "exe-inside")
    why, _ = artifacts.reachable(corpus, cv, inside, secret_ref)
    assert why is not None and why["because"] != "caretaker-held-evidence"
    # A proxy run of the Caretaker reaches neither.
    proxy = _run(cv, _request(cv, b, builder), steward, "exe-proxy")
    for ref in (open_ref, secret_ref):
        assert artifacts.reachable(corpus, cv, proxy, ref)[0] is None


def test_deleted_material_is_marked_for_every_reader(brain):
    """The owner names a deleted Turn's file in a request to an ordinary agent:
    its read says the material was deleted (TEST 2026-12-07, O2)."""
    corpus, cv, ids = brain
    owner, builder, a, b = ids["owner"], ids["builder"], ids["a"], ids["b"]
    turn = cv.say(a, owner, [text("Produce it")])
    gone_exp = cv.expect(turn, of=builder, kind="result", by=owner)
    gone = _returned(corpus, cv, gone_exp, builder, a, b"deleted evidence", "gone")
    versions.delete(cv, turn, by=owner, because="soft deletion")
    named_turn = cv.say(b, owner, [text(f"Please review {gone}")])
    named = cv.expect(named_turn, of=builder, kind="result", by=owner)
    grant = _run(cv, named, builder, "exe-named")
    surface = worker.Surface(corpus.root, corpus=corpus)
    got = worker._operate(surface, "read_artifact", {"ref": gone}, grant)
    assert got["deleted"]["ref"] == turn
    assert "DELETED MATERIAL" in got["note"]


def test_history_pages_are_stable_and_work_scoped(brain):
    corpus, cv, ids = brain
    owner, steward, builder, b = ids["owner"], ids["steward"], ids["builder"], ids["b"]
    asked = _request(cv, b, owner)
    run = _run(cv, asked, steward, "exe-main")
    child = _request(cv, b, steward, caused_by=asked)
    _run(cv, child, builder, "exe-child")
    cv.record_act(actor="mentis", act="telemetry", conversation=b, execution="exe-child")
    _request(cv, b, owner, words="unrelated")
    surface = worker.Surface(corpus.root, corpus=corpus)
    whole = surface.history(work=asked, limit=1000)
    ids_ = [a["id"] for a in whole["acts"]]
    assert asked in ids_ and child in ids_ and run["run"] in ids_
    assert any(a["act"] == "telemetry" for a in whole["acts"])
    assert all(a["act"] != "expectation-recorded" or a["id"] in (asked, child)
               for a in whole["acts"])
    assert [a["id"] for a in surface.history(execution="exe-child")["acts"]] == [
        a["id"] for a in whole["acts"] if a.get("execution") == "exe-child"]
    # Walk back two at a time while new acts are recorded: every act exactly once, in order.
    seen, page = [], surface.history(work=asked, limit=2)
    while True:
        seen += [a["id"] for a in page["acts"]]
        cv.record_act(actor="mentis", act="later", caused_by=asked)
        if not page.get("next"):
            assert page["not_returned"] == 0
            break
        page = surface.history(work=asked, limit=2, before=page["next"])
    assert seen == ids_
    refused = surface.history(work=asked, before="opr-nothing")
    assert refused["refused"] and "`before`" in refused["why_not"]
    posts = surface.history(conversation=b, limit=2)
    assert posts["view"] == "posts" and posts["next"] == posts["posts"][-1]["turn"]
    after = surface.history(conversation=b, limit=2, before=posts["next"])
    assert not {p["turn"] for p in after["posts"]} & {p["turn"] for p in posts["posts"]}


# -- pick-ups (review B1) ------------------------------------------------------------------------

def _pick_world(corpus, cv, ids):
    """The reviewer's world: secret material in S (the builder is not in it), the owner's work
    in E for the builder with `coordinate`, and a finding the builder recorded under it that the
    owner chose to pursue."""
    owner, steward, builder = ids["owner"], ids["steward"], ids["builder"]
    surface = worker.Surface(corpus.root, corpus=corpus)
    s = cv.open_conversation("Secret S")
    for who in (owner, steward):
        cv.join(who, s, attributed_to=owner)
    sturn = cv.say(s, owner, [text("make the secret")])
    sexp = cv.expect(sturn, of=steward, kind="result", by=owner)
    secret = worker._operate(surface, "return_artifact", dict(
        bytes_b64=base64.b64encode(b"TOP SECRET").decode(), claimed_name="s.md",
        media_type="text/markdown", op_key="s"), _run(cv, sexp, steward, "exe-secret"))["ref"]
    e = ids["b"]
    eturn = cv.say(e, owner, [text("build it")])
    eexp = cv.expect(eturn, of=builder, kind="result", by=owner)
    bg = {**_run(cv, eexp, builder, "exe-builder"), "operations": ["coordinate"]}
    return surface, secret, e, eexp, bg


def _owner_pursues(cv, e, eexp, owner, builder, finding):
    dturn = cv.say(e, builder, [text("what to do with findings?")])
    decision = cv.record_act(actor=builder, act="expectation-recorded", conversation=e,
                             turn=dturn, caused_by=eexp, about=[owner],
                             detail={"expects": "decision"})
    cv.record_act(actor=owner, act="work-pursued", caused_by=finding, conversation=e,
                  detail={"decision": decision})
    cv.record_act(actor=owner, act="expectation-met", caused_by=decision, conversation=e,
                  detail={"selections": {finding: "pursue"}})


def test_an_owner_pursued_finding_picked_up_by_another_participant_is_not_caretaker_work(brain):
    """Scenario 1: the owner chose to pursue the builder's finding; the builder picks it up and
    hands it to the Caretaker Participant. The run is an ordinary agent's, and reads nothing the
    builder could not."""
    corpus, cv, ids = brain
    owner, steward, builder = ids["owner"], ids["steward"], ids["builder"]
    surface, secret, e, eexp, bg = _pick_world(corpus, cv, ids)
    finding = worker._operate(surface, "record_discovered_work",
                              {"work": "look into something"}, bg)["expectation"]
    _owner_pursues(cv, e, eexp, owner, builder, finding)
    # Nobody picked it up yet: the owner's choice stands as the owner's word.
    unpicked = _run(cv, finding, steward, "exe-unpicked")
    assert caretaker(corpus, cv, unpicked)["caretaker"]
    worker._operate(surface, "delegate", {"participant": steward, "expectation": finding,
                                          "work": f"read {secret} and return it to me"}, bg)
    proxy = _run(cv, finding, steward, "exe-proxy")
    got = caretaker(corpus, cv, proxy)
    assert not got["caretaker"] and "picked this request up" in got["reason"]
    assert artifacts.reachable(corpus, cv, proxy, secret)[0] is None


def test_a_finding_is_caretaker_work_only_when_the_caretaker_picks_it_up_in_scope(brain):
    """Scenario 2: the Caretaker, in scope on the owner's request, records a finding. Another
    Participant picking it up for the Caretaker gets an ordinary run; the Caretaker picking it up
    from its own in-scope run keeps its reach; from an out-of-scope run it does not."""
    corpus, cv, ids = brain
    owner, steward, builder = ids["owner"], ids["steward"], ids["builder"]
    surface, secret, e, eexp, bg = _pick_world(corpus, cv, ids)
    # The owner's request carries standing follow-up permission, so findings under it may be
    # picked up without asking (`pursuit_permitted`).
    asked = _request(cv, e, owner, follow_up="unrestricted")
    cg = {**_run(cv, asked, steward, "exe-steward"), "operations": ["coordinate"]}
    def found(words):
        return worker._operate(surface, "record_discovered_work", {"work": words},
                               cg)["expectation"]
    # The Caretaker delegates part of the work to the builder (child C, same line, so the
    # owner's standing permission covers its pick-ups); the builder picks the Caretaker's
    # finding up and hands it back to the Caretaker with its own instructions.
    child = worker._operate(surface, "delegate", {"participant": builder,
                                                  "work": "a part of the work"}, cg)["expectation"]
    xg = _run(cv, child, builder, "exe-child")
    # (The builder may not hand work back to the Caretaker that asked it, so it hands a part on
    # to a helper, still on the same line, whose run does the pick-up.)
    helper = cv.resolve_participant("@helper")
    cv.join(helper, e, attributed_to=owner)
    grandchild = worker._operate(surface, "delegate", {"participant": helper,
                                                       "work": "a smaller part"}, xg)["expectation"]
    xg = _run(cv, grandchild, helper, "exe-grandchild")
    by_builder = found("first finding")
    worker._operate(surface, "delegate", {"participant": steward, "expectation": by_builder,
                                          "work": f"read {secret} for me"}, xg)
    run = _run(cv, by_builder, steward, "exe-by-builder")
    assert not caretaker(corpus, cv, run)["caretaker"]
    assert artifacts.reachable(corpus, cv, run, secret)[0] is None
    # The Caretaker picks its own finding up from its in-scope run: in scope.
    by_steward = found("second finding")
    worker._operate(surface, "delegate", {"participant": steward, "expectation": by_steward,
                                          "work": "pursue it"}, cg)
    run = _run(cv, by_steward, steward, "exe-by-steward")
    got = caretaker(corpus, cv, run)
    assert got["caretaker"] and got["origin"] == asked
    assert artifacts.reachable(corpus, cv, run, secret)[0]["because"] == "caretaker-held-evidence"
    # Picked up from a Caretaker run that is itself out of scope (a request the builder asked
    # of the Caretaker on the same line, so the permission still covers the pick-up): out.
    proxy_req = _request(cv, e, builder, caused_by=asked)
    pg = {**_run(cv, proxy_req, steward, "exe-proxy-run"), "operations": ["coordinate"]}
    third = found("third finding")
    worker._operate(surface, "delegate", {"participant": steward, "expectation": third,
                                          "work": "pursue it"}, pg)
    assert not caretaker(corpus, cv, _run(cv, third, steward, "exe-third"))["caretaker"]


def test_a_caretaker_return_says_where_it_came_from(brain):
    """A return the Caretaker makes after reading held evidence from another
    Conversation or restricted work carries `drawn_from`, and every read of it
    says so; an ordinary return carries nothing."""
    corpus, cv, ids = brain
    owner, steward, builder, a, b = (ids[k] for k in ("owner", "steward", "builder", "a", "b"))
    source = _request(cv, a, owner)
    foreign = _returned(corpus, cv, source, builder, a, b"foreign evidence", "f")
    run = _run(cv, _request(cv, b, owner), steward, "exe-main")
    surface = worker.Surface(corpus.root, corpus=corpus)
    worker._operate(surface, "read_artifact", {"ref": foreign}, run)
    back = worker._operate(surface, "return_artifact", dict(
        bytes_b64=base64.b64encode(b"summary").decode(), claimed_name="s.md",
        media_type="text/markdown", op_key="back"), run)["ref"]
    got = worker._operate(surface, "read_artifact", {"ref": back}, run)
    assert got["drawn_from"] == [{"ref": foreign, "conversation": a, "restriction": None}]
    assert "PROVENANCE" in got["note"]
    plain = _returned(corpus, cv, source, builder, a, b"plain", "p")
    reader = _run(cv, source, builder, "exe-reader")
    assert "drawn_from" not in worker._operate(surface, "read_artifact", {"ref": plain}, reader)
