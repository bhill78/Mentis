"""Corrective work is linked to what it corrects WHEN IT IS MADE
(`dispatch.corrective_regards`, recommendation 3 of LEARNING-FROM-WORK):

* a request that revises earlier work (`relation: revises`) regards it;
* a request made by replying to, or referencing, a post of work in ANOTHER
  Conversation regards that work -- linked, never continued: its relation
  stays `new`, nothing is inherited and no Conversation is merged;
* a reference within the Conversation continues the work as before and
  writes no `regards` link; nothing is ever linked from words.

The live case (DAY-TO-DAY, 12-03): the owner's "investigate the incomplete
response" request, made in another Conversation in reply to the incomplete
result, was recorded `relation: new` with no link, so the original's
`later_findings` stayed empty and its lineage could not see the correction.
"""

from __future__ import annotations

from mentis.operational import completion as C
from mentis.operational.lineage import lineage
from tests._catalogue_world import cat_real, delegate, reply_of, run  # noqa: F401
from tests._loop import a_conversation, say, world  # noqa: F401


def _carry(world, cid, text, *, replies_to=None):
    got = say(world, cid, text, action="ask-participant",
              dispatch=[{"participant": world["steward"], "work": text}],
              **({"replies_to": replies_to} if replies_to else {}))
    assert "error" not in got, got
    return got["expectations"][0], got["turn"]


def _relation(cv, exp):
    d = cv._act(exp)["detail"] or {}
    return ((d.get("routing") or {}).get("requirements") or {}).get("relation") or {}


def _original(world, cat_real):
    """Work in one Conversation that returned a result on its own post."""
    cv = world["cv"]
    cid = a_conversation(world, "Where it was asked")
    builder = cv.create_participant("@Builder")
    cv.join(builder, cid, attributed_to=world["who"]["@brian"])
    p1, _ = _carry(world, cid, "build the thing")
    grant = cat_real["grants"][-1]
    child = delegate(world, grant, participant=builder, work="build it")
    run(world, child)
    return cid, builder, p1, grant, child


def test_a_reply_from_another_conversation_regards_the_work_it_answers(
        world, cat_real):
    cv = world["cv"]
    _, _, _, _, child = _original(world, cat_real)
    result = reply_of(cv, child["expectation"])
    elsewhere = a_conversation(world, "Investigating it")
    fix, _ = _carry(world, elsewhere, "investigate the incomplete response",
                    replies_to=result)
    # linked, not continued: nothing inherited, the relation stays `new`
    assert _relation(cv, fix).get("value", "new") == "new"
    found = {f["id"] for f in C.later_findings(cv, child["expectation"])}
    assert fix in found
    got = lineage(cv, child["expectation"])
    roles = {m["request"]: (m["role"], m["via"]) for m in got["members"]}
    assert roles[fix] == ("correction", "regards")
    assert got["corrective_cycles"] == 1
    assert lineage(cv, fix)["follows"] == [
        {"request": child["expectation"], "via": "regards"}]


def test_a_delegation_referencing_work_elsewhere_regards_it(world, cat_real):
    cv = world["cv"]
    _, builder, _, _, child = _original(world, cat_real)
    result = reply_of(cv, child["expectation"])
    elsewhere = a_conversation(world, "Second look")
    cv.join(builder, elsewhere, attributed_to=world["who"]["@brian"])
    _, _ = _carry(world, elsewhere, "carry the second look")
    grant = cat_real["grants"][-1]
    second = delegate(world, grant, participant=builder,
                      work="diagnose what went wrong there",
                      references=[result])
    assert second.get("regarding") == [child["expectation"]]
    assert _relation(cv, second["expectation"]).get("value", "new") == "new"
    assert second["expectation"] in {
        f["id"] for f in C.later_findings(cv, child["expectation"])}


def test_a_stated_revision_regards_what_it_revises(world, cat_real):
    cv = world["cv"]
    _, builder, _, grant, child = _original(world, cat_real)
    again = delegate(world, grant, participant=builder, work="fix it",
                     relation="revises",
                     relation_ref=[child["expectation"]],
                     solution="specified", reasoning="substantial")
    assert again.get("regarding") == [child["expectation"]]
    assert again["expectation"] in {
        f["id"] for f in C.later_findings(cv, child["expectation"])}
    roles = {m["request"]: m["role"]
             for m in lineage(cv, child["expectation"])["members"]}
    assert roles[again["expectation"]] == "correction"


def test_a_reference_within_the_conversation_continues_and_links_nothing(
        world, cat_real):
    cv = world["cv"]
    _, builder, _, grant, child = _original(world, cat_real)
    result = reply_of(cv, child["expectation"])
    more = delegate(world, grant, participant=builder, work="and the rest",
                    references=[result])
    assert "regarding" not in more
    assert _relation(cv, more["expectation"])["value"] == "continues"
    assert more["expectation"] not in {
        f["id"] for f in C.later_findings(cv, child["expectation"])}
    # still in the lineage, as a continuation
    roles = {m["request"]: m["role"]
             for m in lineage(cv, child["expectation"])["members"]}
    assert roles[more["expectation"]] == "continuation"
