"""One Conversation's Ladder lists (`/api/ladder/items|adopted?conversation=`)
start from what that Conversation's acts produced (`Store.produced_by_acts_in`)
instead of walking every entry of every Kind. The answer must be the answer the
whole-Brain walk gave: same items, same order, same totals and counts."""
import json

import pytest

from mentis.conversation import ladder_writes
from mentis.web import _State, _routes, _surface, fixture
from mentis.web import ladder as web_ladder
from mentis.worker import _operate


@pytest.fixture
def world(tmp_path):
    root = str(tmp_path / "corpus")
    fixture.build(root)
    st = _State(root, str(tmp_path))
    cv = st.cv
    owner = cv.resolve_participant("@brian")
    agent = cv.resolve_participant("@Ada")
    convs = {}
    for name in ("here", "elsewhere"):
        conv = cv.open_conversation(f"Scope {name}")
        turn = cv.say(conv, owner, [{"type": "text", "text": f"work {name}"}])
        exp = cv.expect(turn, of=agent, kind="result", by=owner)
        convs[name] = (conv, turn, {"participant": agent, "runtime": "codex",
                                    "instance": f"inst-{name}", "conversation": conv,
                                    "expectation": exp, "scope": "organising"})
    yield st, owner, agent, convs
    st.corpus.close()


def _record(st, grant, text, kind="lesson"):
    return _operate(_surface(st), "record_material",
                    {"kind": kind, "body": {"text": text, "limits": "local"},
                     "basis": [grant["conversation"]]}, grant)["entry"]


def _get(st, path, **query):
    return _routes(st, path, {k: [str(v)] for k, v in query.items()}, None, "GET")


def _both(st, path, **query):
    """(whole-Brain answer, scoped answer) for the same question."""
    try:
        web_ladder.SCOPED_CONVERSATION = False
        whole = _get(st, path, **query)
    finally:
        web_ladder.SCOPED_CONVERSATION = True
    return whole, _get(st, path, **query)


def _same(a, b):
    return json.dumps(a, sort_keys=True, default=str) == json.dumps(b, sort_keys=True, default=str)


def test_a_conversations_lists_are_the_whole_brain_answer_filtered_to_it(world):
    st, owner, agent, convs = world
    here, here_turn, g_here = convs["here"]
    _, _, g_else = convs["elsewhere"]
    mine = [_record(st, g_here, f"lesson {i}") for i in range(3)]
    theirs = [_record(st, g_else, f"other {i}") for i in range(2)]
    # AN ACT THAT NAMES ONLY A TURN of this Conversation is placed here too
    # (`recorded_by` falls back to the Turn's Conversation).
    by_turn = ladder_writes.record(st.cv, kind="lesson", body={"text": "turn only", "limits": "local"},
                                   by=agent, basis=[here_turn], context={"turn": here_turn})
    assert st.corpus.operational(id=by_turn["act"])[0]["conversation"] is None
    by_turn = by_turn["entry"]
    # Adopted, from here and from elsewhere.
    for eid in (mine[0], theirs[0]):
        _operate(_surface(st), "request_adoption", {"entry": eid, "because": "ready"},
                 g_here if eid == mine[0] else g_else)
        assert "error" not in _routes(st, f"/api/entries/{eid}/adopt", {},
                                      {"attributed_to": owner, "because": "owner reviewed"}, "POST")
    for path in ("/api/ladder/items", "/api/ladder/adopted"):
        for query in ({"conversation": here, "limit": 1000},
                      {"conversation": here, "limit": 2, "offset": 1},
                      {"conversation": here, "kind": "lesson", "limit": 1000},
                      {"conversation": here, "q": "turn", "limit": 1000},
                      {"conversation": here, "status": "adopted", "limit": 1000},
                      {"conversation": convs["elsewhere"][0], "limit": 1000},
                      {"conversation": "ent-000000000000", "limit": 1000}):
            whole, scoped = _both(st, path, **query)
            assert "error" not in scoped, scoped
            assert _same(whole, scoped), (path, query, whole, scoped)
    items = {i["id"] for i in _get(st, "/api/ladder/items", conversation=here, limit=1000)["items"]}
    assert {*mine[1:], by_turn} <= items and not items & set(theirs)
    adopted = {i["id"] for i in _get(st, "/api/ladder/adopted", conversation=here, limit=1000)["items"]}
    assert adopted == {mine[0]}


def test_the_candidates_are_read_by_index_and_cover_what_was_recorded_here(world):
    st, _, agent, convs = world
    here, here_turn, g_here = convs["here"]
    eid = _record(st, g_here, "indexed")
    other = _record(st, convs["elsewhere"][2], "not here")
    got = st.corpus.produced_by_acts_in(here)
    assert eid in got and other not in got
    assert st.corpus.produced_by_acts_in("ent-000000000000") == []
    plan = " ".join(str(r[-1]) for r in st.corpus._store._rows(
        "EXPLAIN QUERY PLAN SELECT e.link_to FROM operational o JOIN entry e "
        "ON e.link_from = o.id AND e.link_relation = 'produced' WHERE o.conversation = ?", (here,)))
    assert "idx_operational_conversation" in plan and "SCAN o" not in plan.replace("SCAN e", "")


def test_a_conversation_named_rather_than_identified_is_still_answered(world):
    """The filter also takes a Conversation's NAME; that is read the old way."""
    st, _, _, convs = world
    eid = _record(st, convs["here"][2], "by name")
    got = _get(st, "/api/ladder/items", conversation="Scope here", limit=1000)
    assert eid in {i["id"] for i in got["items"]}
