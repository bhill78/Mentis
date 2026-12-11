"""Complete listings for agents (D5): a Participant directory, and pages that
say where the next one starts.

WHAT MUST HOLD, against a real HTTP server and the real `/api/worker` door:
  - `participants` is a READ every scope holds, over the Participant list the
    composer reads, each row with its `kind` (owner, cli_session, agent);
  - every paged listing, walked by what its answer names, reaches every item
    once and stops: `participants` and `work_overview` by `next_offset`,
    `owner_decisions` by `next_offset` over both lists, `governed` by the
    register's own `next_cursor` -- and a cut that names no next page says
    how to read the rest;
  - `/fluid/api/participants` and `/api/participants` page instead of cutting
    silently at their limit;
  - the whole read of a Conversation says what `turns` leaves out.
"""

from __future__ import annotations

import json
import urllib.request

from mentis.conversation import text
from mentis.session_identity import WRITTEN_BY, describe
from mentis.worker import (READ_ONLY, READS, SESSION_SCOPE, TOOLS,
                           TRANSIENT_SCOPE, permitted)
from tests.test_agent_access_reads import _session
from tests.test_manual_session import world  # noqa: F401


def _get(url):
    with urllib.request.urlopen(urllib.request.Request(
            url, headers={"X-Mentis-Client": "1"}), timeout=30) as fh:
        return json.loads(fh.read().decode("utf-8"))


def _many(cv, n, conversation=None):
    made = []
    for i in range(n):
        pid = cv.resolve_participant(f"@listed-{i:03d}", about=f"listed {i}")
        if conversation and i % 4 == 0:
            cv.join(pid, conversation)
        made.append(pid)
    return made


def test_participants_is_a_read_for_every_scope():
    assert "participants" in READS and "participants" in READ_ONLY
    for scope in ("worker", "organising", SESSION_SCOPE, TRANSIENT_SCOPE,
                  "unrecognised"):
        assert "participants" in permitted(scope), scope
    tool = next(t for t in TOOLS if t["name"] == "participants")
    assert {"conversation", "q", "limit", "offset"} <= set(
        tool["inputSchema"]["properties"])


def test_participants_pages_to_every_participant_with_kinds(world):
    st, cv = world["st"], world["st"].cv
    cid = cv.open_conversation("Who is here")
    made = _many(cv, 50, cid)
    cli = cv.resolve_participant("@Codex-CLI-listhost",
                                 about=describe("codex", "listhost"),
                                 written_by=WRITTEN_BY)
    _, op = _session(world)
    every = [p["id"] for p in cv.all_participants()]
    assert len(every) > 40                       # more than the default page
    status, first = op("participants")
    assert status == 200, first
    assert first["limit"] == 40 and first["offset"] == 0
    assert first["matched"] == len(every)
    assert first["omitted"] == len(every) - 40
    assert first["next_offset"] == 40
    seen, page = [], first
    seen += [p["participant"] for p in page["participants"]]
    while page["next_offset"] is not None:
        status, page = op("participants", limit=7, offset=page["next_offset"])
        assert status == 200, page
        seen += [p["participant"] for p in page["participants"]]
    assert seen == every                         # each once, in write order
    assert page["omitted"] == 0
    kinds = {p["participant"]: p["kind"]
             for p in op("participants", limit=200)[1]["participants"]}
    assert kinds[world["owner"]] == "owner"
    assert kinds[cli] == "cli_session"
    assert kinds[made[0]] == "agent"
    # One Conversation's participants only, paged the same way.
    status, here = op("participants", conversation=cid, limit=5)
    assert status == 200, here
    members = set(cv.participants(cid))
    got, page = [p["participant"] for p in here["participants"]], here
    while page["next_offset"] is not None:
        page = op("participants", conversation=cid, limit=5,
                  offset=page["next_offset"])[1]
        got += [p["participant"] for p in page["participants"]]
    assert set(got) == members and len(got) == len(members)
    assert here["matched"] == len(members)
    # Searched within aliases; refusals are words.
    status, q = op("participants", q="listed-00")
    assert {p["alias"] for p in q["participants"]} == {
        f"@listed-00{i}" for i in range(10)}
    for bad in ({"offset": -1}, {"limit": 0}, {"conversation": "ent-nothing"}):
        status, said = op("participants", **bad)
        assert status == 200 and said["refused"] is True, (bad, said)


def test_conversation_participants_are_those_who_take_part(world):
    """`participants(conversation=X)` lists by `artifacts.participation`'s
    rule: joined, posted or addressed; a deleted Turn counts for nothing."""
    from mentis.artifacts import participation
    from mentis.conversation import versions
    st, cv = world["st"], world["st"].cv
    owner = world["owner"]
    cid = cv.open_conversation("Who takes part")
    joined = cv.resolve_participant("@tp-joined", about="joined")
    poster = cv.resolve_participant("@tp-poster", about="only posted")
    named = cv.resolve_participant("@tp-named", about="only addressed")
    gone = cv.resolve_participant("@tp-gone", about="post deleted")
    away = cv.resolve_participant("@tp-away", about="elsewhere")
    cv.join(joined, cid)
    cv.say(cid, poster, [text("Posted without joining.")])
    cv.say(cid, owner, [text("For you.")], addressed_to=[named])
    lost = cv.say(cid, gone, [text("Said, then deleted.")],
                  addressed_to=[away])
    versions.delete(cv, lost, by=owner, because="test")
    _, op = _session(world)
    status, got = op("participants", conversation=cid, limit=200)
    assert status == 200, got
    takes = {p["participant"]: p["takes_part"] for p in got["participants"]}
    assert takes[joined] == "joined"
    assert takes[poster] == "posted"
    assert takes[named] == "addressed"
    assert gone not in takes and away not in takes
    for pid, how in takes.items():
        assert participation(cv, pid, cid) == how, pid
    assert got["matched"] == len(takes)
    # Nothing was written by the read: still no link for the poster.
    assert poster not in cv.participants(cid)
    # The brief's Participants follow the same rule.
    status, brief = op("brief", conversation=cid, detail=True)
    assert status == 200, brief
    listed = set()

    def walk(v):
        if isinstance(v, dict):
            for k, inner in v.items():
                if k == "participants" and isinstance(inner, list):
                    listed.update(p.get("id") for p in inner
                                  if isinstance(p, dict))
                walk(inner)
        elif isinstance(v, list):
            for inner in v:
                walk(inner)
    walk(brief)
    assert listed == set(takes), (listed, takes)
    # Without a Conversation, no `takes_part`.
    assert all("takes_part" not in p
               for p in op("participants", limit=5)[1]["participants"])


def test_owner_decisions_pages_both_lists_to_the_end(world):
    st, cv = world["st"], world["st"].cv
    owner = world["owner"]
    cid = cv.open_conversation("Decided")
    asked = []
    for n in range(13):
        said = cv.say(cid, owner, [text(f"decide {n}?")])
        a = cv.record_act(actor=owner, act="expectation-recorded",
                          conversation=cid, turn=said,
                          detail={"expects": "decision",
                                  "question": f"decide {n}?"})
        asked.append(a)
        if n % 2 == 0:
            cv.record_act(actor=owner, act="decision-answered",
                          conversation=cid, turn=said, caused_by=a,
                          detail={"label": f"yes {n}"})
    _, op = _session(world)
    status, page = op("owner_decisions", conversation=cid, most=3)
    assert status == 200, page
    assert (page["open_count"], page["answered_count"]) == (6, 7)
    assert page["next_offset"] == 3 and "offset" not in page
    open_, answered = [], []
    while True:
        open_ += [r["expectation"] for r in page["open"]]
        answered += [r["expectation"] for r in page["answered"]]
        if "next_offset" not in page:
            break
        status, page = op("owner_decisions", conversation=cid, most=3,
                          offset=page["next_offset"])
        assert status == 200, page
    newest_first = list(reversed(asked))
    assert answered == [a for a in newest_first if asked.index(a) % 2 == 0]
    assert open_ == [a for a in newest_first if asked.index(a) % 2 == 1]
    status, said = op("owner_decisions", conversation=cid, offset=-1)
    assert said["refused"] is True


def test_governed_pages_by_the_register_s_cursor(world):
    _, op = _session(world)
    for n in range(7):
        status, got = op("propose_material", kind="rule",
                         body={"text": f"Listing rule number {n}."})
        assert status == 200, got
    status, cut = op("governed", q="listing rule", limit=2)
    assert status == 200, cut
    assert any(cut["omitted"].values())
    assert "next_cursor" in cut["next"]            # says how to read the rest
    status, page = op("governed", q="listing rule", limit=2, cursor="start")
    assert status == 200 and "next" not in page, page
    seen = []
    while True:
        seen += [r["entry"] for rows in page["groups"].values() for r in rows]
        if not page["next_cursor"]:
            break
        page = op("governed", q="listing rule", limit=2,
                  cursor=page["next_cursor"])[1]
    assert len(seen) == len(set(seen)) == page["matched"] == 7
    status, bad = op("governed", cursor="nonsense")
    assert status == 200 and "not a governed-material cursor" in bad["error"]


def test_work_overview_pages_by_offset(world):
    st, cv = world["st"], world["st"].cv
    cid = cv.open_conversation("Lots outstanding")
    made = []
    for n in range(5):
        turn = cv.say(cid, world["owner"], [text(f"Do thing {n} later")])
        made.append(cv.expect(turn, of=None, kind="result", by=world["owner"]))
    _, op = _session(world)
    status, page = op("work_overview", conversation=cid, limit=2)
    assert status == 200, page
    assert page["outstanding_count"] == 5 and page["omitted"] == 3
    assert page["next_offset"] == 2
    seen = [i["expectation"] for i in page["items"]]
    while "next_offset" in page:
        status, page = op("work_overview", conversation=cid, limit=2,
                          offset=page["next_offset"])
        assert status == 200, page
        seen += [i["expectation"] for i in page["items"]]
    assert sorted(seen) == sorted(made) and len(seen) == 5
    assert page["omitted"] == 0
    status, said = op("work_overview", conversation=cid, offset=-2)
    assert said["refused"] is True


def test_fluid_and_api_participants_page_instead_of_cutting(world):
    st, url = world["st"], world["url"]
    _many(st.cv, 30)
    every = [p["id"] for p in st.cv.all_participants()]
    first = _get(url + "/fluid/api/participants?limit=10")
    assert first["matched"] == len(every) and first["next_offset"] == 10
    seen, page = [p["id"] for p in first["participants"]], first
    while "next_offset" in page:
        page = _get(url + f"/fluid/api/participants?limit=10"
                          f"&offset={page['next_offset']}")
        assert page["offset"] > 0
        seen += [p["id"] for p in page["participants"]]
    assert seen == every
    whole = _get(url + "/api/participants")
    assert "next_offset" not in whole and len(whole["participants"]) == len(every)
    cut = _get(url + "/api/participants?limit=10&offset=10")
    assert [p["participant"] for p in cut["participants"]] == every[10:20]
    assert cut["next_offset"] == 20 and cut["offset"] == 10


def test_the_whole_conversation_read_says_what_turns_leave_out(world):
    st, url, cv = world["st"], world["url"], world["st"].cv
    owner = world["owner"]
    cid = cv.open_conversation("Long")
    roots = [cv.say(cid, owner, [text(f"post {n}")]) for n in range(25)]
    for root in roots[-3:]:
        cv.say(cid, owner, [text("a reply")], replies_to=root)
    got = _get(url + f"/api/conversations/{cid}")
    assert len(got["turns"]) == 20 and got["turns_total"] == 28
    omitted = got["omitted"]
    assert omitted["older_units"] == 5 and omitted["newer_units"] == 0
    assert omitted["nested_replies"] == 3
    assert omitted["before"] == got["batch"]["first"] and omitted["after"] is None
    assert "thread/<root>" in omitted["how"]
    older = _get(url + f"/api/conversations/{cid}?batch=20"
                       f"&before={omitted['before']}")
    assert len(older["turns"]) == 5 and older["omitted"]["older_units"] == 0
    assert older["omitted"]["newer_units"] == 20
