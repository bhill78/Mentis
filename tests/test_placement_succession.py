"""A placement's delivery level and condition survive succession and adoption.

DELIVERY-FIX F1/F2 (2026-12-09). Every door that carries a placement from one
version of governing material to the next (revise, edit, establish-replacement,
a Persona's new version carrying what is placed on it, adoption of a revision)
used to copy WHERE it applied and drop HOW MUCH of it a run is handed: a
conditional or by-reference placement silently became full. Adoption ignored a
scope's level and accepted scopes that placed nothing.

Pinned here, through the real owner routes:
  - the newest live link's `delivery`/`when` is carried, legacy long conditions
    intact;
  - predecessors (or a replacement's own link) that disagree at a place refuse
    the whole act, naming the place and the declarations, and write nothing;
  - what is carried is held to the Kind's placeability;
  - supersede compares levels, not only places;
  - adoption honours a scope's level, keeps the candidate's own placements, and
    refuses unknown keys, wrong types, scopes that place nothing, and levels
    the place door would refuse.
"""

from __future__ import annotations

import pytest

from mentis.web import _State, _routes, fixture


@pytest.fixture
def world(tmp_path):
    root = tmp_path / "corpus"
    fixture.build(str(root))
    st = _State(str(root), str(tmp_path))
    cv = st.cv
    conv = cv.open_conversation("Cells", about="acceptance")
    owner = cv.resolve_participant("@brian")
    agent = cv.resolve_participant("@Ada")
    for p in (owner, agent):
        cv.join(p, conv)
    return {"st": st, "cv": cv, "corpus": st.corpus, "conv": conv,
            "owner": owner, "agent": agent}


def post(world, path, payload):
    return _routes(world["st"], path, {}, payload, "POST")


def rule(world, text, establish=True):
    made = post(world, "/api/entries", {
        "kind": "rule", "body": {"text": text}, "establish": establish,
        "attributed_to": world["owner"], "because": "practice"})
    return made.get("entry") or made.get("id")


def place(world, eid, *, where=None, whole_brain=False, **declared):
    body = {"attributed_to": world["owner"], "because": "placed",
            **declared}
    if whole_brain:
        body["whole_brain"] = True
    else:
        body["where"] = where or world["conv"]
    got = post(world, f"/api/entries/{eid}/place", body)
    assert "error" not in got, got
    return got


def direct(world, eid, where, body):
    """A link as legacy doors wrote it, or one the door would now refuse."""
    return world["corpus"].write(
        body=body, attributed_to=world["owner"],
        link={"from": eid, "to": where, "relation": "scoped-to"})


def declared(world, eid):
    from mentis.conversation import placement_declarations
    return placement_declarations(world["corpus"], eid)


def entries(world):
    return len(world["corpus"].links(relation="scoped-to"))


# -- F1: revise, edit, establish-replacement ---------------------------------

def test_revise_carries_the_level_and_condition(world):
    old = rule(world, "Measure twice.")
    place(world, old, delivery="conditional", when="measuring anything")
    place(world, old, whole_brain=True, delivery="reference")
    got = post(world, f"/api/entries/{old}/revise", {
        "attributed_to": world["owner"], "because": "sharper",
        "body": {"text": "Measure three times."}})
    assert "error" not in got, got
    after = declared(world, got["revision"])
    assert after[world["conv"]] == {"delivery": "conditional",
                                    "when": "measuring anything"}
    assert {"delivery": "reference"} in after.values()
    link = next(x for x in world["corpus"].links(
        relation="scoped-to", frm=got["revision"])
        if x["link"]["to"] == world["conv"])
    assert link["body"] == {"reason": "inherited from the material this "
                                      "revises",
                            "delivery": "conditional",
                            "when": "measuring anything"}


def test_the_newest_live_link_is_what_is_carried(world):
    old = rule(world, "Measure twice.")
    place(world, old, delivery="reference")
    place(world, old, delivery="conditional", when="when it is late")
    got = post(world, f"/api/entries/{old}/revise", {
        "attributed_to": world["owner"], "because": "sharper",
        "body": {"text": "Measure three times."}})
    assert declared(world, got["revision"])[world["conv"]] == {
        "delivery": "conditional", "when": "when it is late"}


def test_a_legacy_long_condition_is_carried_intact(world):
    old = rule(world, "Measure twice.")
    long = "a long legacy condition " * 15
    direct(world, old, world["conv"],
           {"reason": "legacy", "delivery": "conditional", "when": long})
    got = post(world, f"/api/entries/{old}/revise", {
        "attributed_to": world["owner"], "because": "sharper",
        "body": {"text": "Measure three times."}})
    assert "error" not in got, got
    assert declared(world, got["revision"])[world["conv"]]["when"] == long


def test_predecessors_that_disagree_refuse_the_whole_revision(world):
    one = rule(world, "One.")
    two = rule(world, "Two.")
    place(world, one, delivery="conditional", when="releasing")
    place(world, two, delivery="reference")
    links, rules = entries(world), len(world["corpus"].entries_of_kind("rule"))
    said = post(world, f"/api/entries/{one}/revise", {
        "attributed_to": world["owner"], "because": "merge",
        "body": {"text": "One and two."}, "also_replaces": [two]})
    assert "different delivery levels or conditions" in said["error"]
    assert said["place"] == world["conv"]
    assert [p["entry"] for p in said["placed"]] == [one, two]
    assert 'conditional when "releasing"' in said["error"]
    assert said["act"] == "revise" and said["predecessors"] == [one, two]
    # ATOMIC: nothing was written.
    assert entries(world) == links
    assert len(world["corpus"].entries_of_kind("rule")) == rules
    assert world["corpus"].stands(one)["stands"]
    assert world["corpus"].stands(two)["stands"]


def test_predecessors_that_differ_only_in_condition_refuse_too(world):
    one, two = rule(world, "One."), rule(world, "Two.")
    place(world, one, delivery="conditional", when="releasing")
    place(world, two, delivery="conditional", when="testing")
    said = post(world, f"/api/entries/{one}/revise", {
        "attributed_to": world["owner"], "because": "merge",
        "body": {"text": "One and two."}, "also_replaces": [two]})
    assert "different delivery levels or conditions" in said["error"]


def test_an_inherited_placement_is_held_to_the_kinds_placeability(world):
    """A Workflow is placed only by reference or conditionally; a legacy full
    placement is not carried silently onto its next version."""
    wf = post(world, "/api/entries", {
        "kind": "workflow", "body": {"name": "W", "text": "do it",
                                     "activities": []},
        "establish": True, "attributed_to": world["owner"],
        "because": "x"})["entry"]
    direct(world, wf, world["conv"], {"reason": "legacy full"})
    said = post(world, f"/api/entries/{wf}/revise", {
        "attributed_to": world["owner"], "because": "x",
        "body": {"name": "W", "text": "do it better", "activities": []}})
    assert "placed only by reference" in said["error"]
    assert world["corpus"].stands(wf)["stands"]


def test_edit_carries_the_level(world):
    cand = rule(world, "A candidate.", establish=False)
    place(world, cand, delivery="conditional", when="drafting")
    got = post(world, f"/api/entries/{cand}/edit", {
        "attributed_to": world["owner"], "body": {"text": "A clearer one."}})
    assert "error" not in got, got
    assert declared(world, got["version"])[world["conv"]] == {
        "delivery": "conditional", "when": "drafting"}


def _proposed(world, old, text):
    got = post(world, f"/api/entries/{old}/propose-supersession", {
        "attributed_to": world["owner"], "because": "better",
        "body": {"text": text}})
    assert "error" not in got, got
    return got["proposed_replacement"]


def test_establish_replacement_carries_the_level(world):
    old = rule(world, "Old.")
    place(world, old, delivery="reference")
    new = _proposed(world, old, "New.")
    got = post(world, f"/api/entries/{old}/establish-replacement", {
        "attributed_to": world["owner"], "because": "approved",
        "replacement": new})
    assert "error" not in got, got
    assert declared(world, new) == {world["conv"]: {"delivery": "reference"}}


def test_a_place_the_replacement_holds_differently_is_compared_not_skipped(world):
    old = rule(world, "Old.")
    place(world, old, delivery="conditional", when="releasing")
    new = _proposed(world, old, "New.")
    place(world, new)                                    # full, already held
    links = entries(world)
    said = post(world, f"/api/entries/{old}/establish-replacement", {
        "attributed_to": world["owner"], "because": "approved",
        "replacement": new})
    assert "different delivery levels or conditions" in said["error"]
    assert [p["entry"] for p in said["placed"]] == [old, new]
    assert said["replacement"] == new
    assert entries(world) == links
    assert world["corpus"].stands(old)["stands"]
    assert not world["corpus"].stands(new)["stands"]


def test_a_place_the_replacement_holds_the_same_way_keeps_its_own_link(world):
    old = rule(world, "Old.")
    place(world, old, delivery="conditional", when="releasing")
    new = _proposed(world, old, "New.")
    place(world, new, delivery="conditional", when="releasing")
    before = entries(world)
    got = post(world, f"/api/entries/{old}/establish-replacement", {
        "attributed_to": world["owner"], "because": "approved",
        "replacement": new})
    assert "error" not in got, got
    assert len(world["corpus"].links(relation="scoped-to", frm=new)) == 1
    assert entries(world) == before


# -- F1, W5: supersede compares levels ---------------------------------------

def test_supersede_refuses_a_replacement_placed_at_another_level(world):
    old = rule(world, "Old.")
    place(world, old, delivery="reference")
    new = rule(world, "New.")
    place(world, new)                                    # full
    said = post(world, f"/api/entries/{old}/supersede", {
        "attributed_to": world["owner"], "because": "better",
        "replacement": new})
    assert "at a different delivery level or condition" in said["error"]
    assert said["entry"] == old and said["predecessors"] == [old]
    assert world["corpus"].stands(old)["stands"]
    same = rule(world, "Same level.")
    place(world, same, delivery="reference")
    got = post(world, f"/api/entries/{old}/supersede", {
        "attributed_to": world["owner"], "because": "better",
        "replacement": same})
    assert "error" not in got, got


# -- F1, W9: a Persona's new version carries what is placed on it -----------

def _persona(world, name="Builder"):
    return post(world, "/api/personas", {
        "name": name, "behaviour": "build", "establish": True,
        "attributed_to": world["owner"]})["persona"]


def test_a_persona_carries_the_level_of_what_is_placed_on_it(world):
    persona = _persona(world)
    disc = rule(world, "Run the tests.")
    place(world, disc, where=persona, delivery="conditional",
          when="changing code")
    got = post(world, f"/api/entries/{persona}/revise", {
        "attributed_to": world["owner"], "because": "clearer",
        "body": {"name": "Builder", "behaviour": "build well"}})
    assert "error" not in got, got
    assert declared(world, disc)[got["revision"]] == {
        "delivery": "conditional", "when": "changing code"}


def test_a_persona_already_holding_it_differently_refuses(world):
    persona = _persona(world)
    disc = rule(world, "Run the tests.")
    place(world, disc, where=persona, delivery="conditional",
          when="changing code")
    got = post(world, f"/api/entries/{persona}/propose-supersession", {
        "attributed_to": world["owner"], "because": "better",
        "body": {"name": "Builder", "behaviour": "build well"}})
    new = got["proposed_replacement"]
    place(world, disc, where=new, delivery="reference")
    said = post(world, f"/api/entries/{persona}/establish-replacement", {
        "attributed_to": world["owner"], "because": "approved",
        "replacement": new})
    assert "already placed on its new version" in said["error"]
    assert said["entry"] == disc and said["where"] == new
    assert world["corpus"].stands(persona)["stands"]


# -- F2: adoption --------------------------------------------------------------

def _candidate(world, text="Adopt me."):
    return rule(world, text, establish=False)


def adopt(world, eid, **payload):
    return post(world, f"/api/entries/{eid}/adopt", {
        "attributed_to": world["owner"], "because": "adopted", **payload})


def test_adopt_honours_the_scopes_level(world):
    eid = _candidate(world)
    got = adopt(world, eid, scope={"where": world["conv"],
                                   "delivery": "conditional",
                                   "when": "releasing"})
    assert "error" not in got, got
    assert declared(world, eid) == {world["conv"]: {
        "delivery": "conditional", "when": "releasing"}}


def test_adopt_keeps_the_candidates_own_placement(world):
    eid = _candidate(world)
    place(world, eid, delivery="reference")
    got = adopt(world, eid)
    assert "error" not in got, got
    assert declared(world, eid) == {world["conv"]: {"delivery": "reference"}}
    assert len(world["corpus"].links(relation="scoped-to", frm=eid)) == 1


def test_adopt_refuses_a_scope_naming_a_held_place_at_another_level(world):
    eid = _candidate(world)
    place(world, eid, delivery="reference")
    said = adopt(world, eid, scope={"where": world["conv"]})
    assert "already placed at reference" in said["error"]
    assert not world["corpus"].stands(eid)["stands"]


@pytest.mark.parametrize("scope, words", [
    ({"applies_to": "x", "scope": "brain_wide"}, 'scope says "applies_to"'),
    ({"whole_brain": False, "delivery": "conditional", "when": "x"},
     "whole_brain, when given, is true"),
    ({"where": 3}, "scope where, when given, is a held reference"),
    ({}, "scope places nothing"),
    ({"delivery": "reference"}, "scope places nothing"),
    ({"whole_brain": True, "where": "x"}, "not both"),
    ({"whole_brain": True, "delivery": "sometimes"}, "is one of"),
    ({"whole_brain": True, "when": "x"}, "belongs to its `delivery`"),
    ({"whole_brain": True, "delivery": "conditional"}, "needs the condition"),
    ({"whole_brain": True, "delivery": "conditional", "when": "w" * 241},
     "at most 240 characters"),
    ("everywhere", "scope must be an object"),
])
def test_adopt_refuses_a_scope_it_cannot_honour(world, scope, words):
    eid = _candidate(world)
    links = entries(world)
    said = adopt(world, eid, scope=scope)
    assert words in said["error"], said
    assert said["entry"] == eid and said["act"] == "adopt"
    assert not world["corpus"].stands(eid)["stands"]
    assert entries(world) == links


def test_request_adoption_refuses_the_scope_where_it_is_said(world):
    eid = _candidate(world)
    said = post(world, f"/api/entries/{eid}/request-adoption", {
        "attributed_to": world["owner"], "because": "please",
        "scope": {"applies_to": "everything"}})
    assert 'scope says "applies_to"' in said["error"]
    from mentis.conversation.ladder_writes import requests
    assert requests(world["corpus"], eid, open_only=True) == []


def test_a_scope_on_material_that_does_not_direct_work_places_nothing(world):
    made = post(world, "/api/entries", {
        "kind": "lesson", "body": {"text": "Learned.", "limits": "here"},
        "basis": [rule(world, "Grounds.")],
        "attributed_to": world["owner"], "because": "x"})
    lesson = made.get("entry") or made.get("id")
    assert lesson, made
    said = adopt(world, lesson, scope={"where": world["conv"]})
    assert "scope places nothing" in said["error"]


def test_a_revision_adoption_carries_the_predecessors_level(world):
    old = rule(world, "Old.")
    place(world, old, delivery="conditional", when="releasing")
    new = _candidate(world, "New.")
    got = adopt(world, new, replaces=[old])
    assert "error" not in got, got
    assert declared(world, new) == {world["conv"]: {
        "delivery": "conditional", "when": "releasing"}}
    assert not world["corpus"].stands(old)["stands"]


# -- F6: a step and a placement of an older version of its Workflow ------------

STEPPED = {"name": "Ship", "about": "shipping", "text": "The whole procedure.",
           "activities": [{"key": "build", "what": "build the part",
                           "done_when": "built"}]}


def _stepped_delivery(world, label):
    """What a run delegated for `label` is delivered, by source and level."""
    from mentis.conversation.condense import condense
    cv = world["cv"]
    composition = cv.compose(conversation=world["conv"],
                             participant=world["agent"],
                             question="ship the release", activity=label)
    return [(d.component.source_id, d.level, bool(getattr(d.component,
                                                          "activity", None)))
            for d in condense(cv._c, composition, question="ship the release")]


@pytest.mark.parametrize("unplace_new", [False, True])
def test_a_step_from_an_older_named_version_is_not_joined_by_the_whole_workflow(
        world, unplace_new):
    """The request names the step on the Workflow's OLDER version, which a
    placement (carried to the new version, or left on the old one) also
    reaches. The step is delivered from the current version; the whole
    Workflow is never delivered beside it: its current version is cut to a
    reference as the step's, and the old version is superseded, so withheld."""
    old = post(world, "/api/entries", {
        "kind": "workflow", "body": STEPPED, "establish": True,
        "attributed_to": world["owner"], "because": "x"})["entry"]
    place(world, old, whole_brain=True, delivery="conditional",
          when="shipping the release")
    new = post(world, f"/api/entries/{old}/revise", {
        "attributed_to": world["owner"], "because": "sharper",
        "body": {**STEPPED, "text": "The whole procedure, sharper."}})["revision"]
    if unplace_new:
        got = post(world, f"/api/entries/{new}/unplace", {
            "attributed_to": world["owner"], "whole_brain": True,
            "because": "only the old one stays placed"})
        assert "error" not in got, got
    delivered = _stepped_delivery(world, f"{old}#build")
    assert (new, "full", True) in delivered, delivered
    assert all(source != old for source, _, _ in delivered), delivered
    whole = [(s, level) for s, level, step in delivered if s == new and not step]
    assert whole in ([], [(new, "reference")]), delivered
    assert bool(whole) is not unplace_new
