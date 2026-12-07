"""Focused contracts for Fluid's canonical commands and paged lists."""

from mentis.fluid import route
from mentis.fluid import commands
from mentis.conversation.register import governed
from mentis.web import _State, fixture


def _state(tmp_path):
    root = tmp_path / "brain"
    built = fixture.build(str(root))
    return _State(str(root)), built["who"]["@brian"]


def test_conversation_commands_return_canonical_projections(tmp_path):
    st, owner = _state(tmp_path)
    status, opened, _ = commands.open_conversation(
        st, {"author": owner, "op": "test-open"}, written_by=lambda: "test")
    assert status == 201
    assert opened["projection"] == commands._conversation_projection(
        st, opened["conversation"])
    assert opened["projection"]["created"] > 0
    assert opened["projection"]["participants"] == 1

    post = st.corpus.entries_of_kind("contribution")[0]["id"]
    status, changed, _ = commands.members(
        st, opened["conversation"],
        {"author": owner, "add": [post], "op": "test-member"},
        written_by=lambda: "test")
    assert status == 200
    assert changed["projection"]["included"] == 1
    projected = next(p for p in changed["posts"] if p["id"] == post)
    assert any(m["conversation"] == opened["conversation"]
               and m["via"] == "linked" for m in projected["memberships"])


def test_conversation_pages_have_cursor_limit_topics_and_search(tmp_path):
    st, owner = _state(tmp_path)
    made = []
    for n in range(7):
        made.append(st.cv.open_conversation(
            f"Paged needle {n}", attributed_to=owner))
    first = route(st, "/fluid/api/conversations",
                  {"activity": ["1"], "limit": ["3"],
                   "q": ["paged needle"]})
    assert len(first["conversations"]) <= 3
    assert first["next"]
    assert all("topics" in row for row in first["conversations"])
    second = route(st, "/fluid/api/conversations",
                   {"activity": ["1"], "limit": ["3"],
                    "cursor": [first["next"]], "q": ["paged needle"]})
    assert {r["id"] for r in first["conversations"]}.isdisjoint(
        {r["id"] for r in second["conversations"]})
    assert {r["id"] for r in first["conversations"] + second["conversations"]} <= set(made)


def test_governed_cursor_pages_without_changing_the_legacy_shape(tmp_path):
    st, owner = _state(tmp_path)
    for n in range(6):
        st.corpus.create_and_establish(
            kind="rule", body={"text": f"paging rule {n}"},
            attributed_to=owner)
    legacy = governed(st.brain, q="paging rule", limit=2)
    assert "next_cursor" not in legacy
    assert all(len(rows) <= 2 for rows in legacy["groups"].values())

    seen = []
    cursor = "start"
    while cursor:
        page = governed(st.brain, q="paging rule", limit=2, cursor=cursor)
        seen.extend(r["entry"] for rows in page["groups"].values() for r in rows)
        cursor = page["next_cursor"]
    assert len(seen) == 6
    assert len(seen) == len(set(seen))


def test_decision_form_on_post_names_and_updates_that_post(tmp_path):
    st, owner = _state(tmp_path)
    post = st.corpus.entries_of_kind("contribution")[0]["id"]
    before = route(st, "/fluid/api/changes", {})

    form = st.cv.record_act(
        actor=owner, act="decision-form", turn=post,
        conversation=st.cv.conversation_of(post),
        detail={"questions": 1, "on": post, "requester": owner})

    changed = route(st, "/fluid/api/changes",
                    {"since": [before["cursor"]]})
    named = {p["id"]: p for p in changed["posts"]}
    assert named[post]["version"] == post

    reread = route(st, "/fluid/api/posts", {"ids": [post]})
    assert reread["posts"][0]["decision_forms"] == [form]



def test_a_written_post_answers_a_receipt_of_what_it_received(tmp_path):
    """INSTRUCTION INTEGRITY: the post door answers what it received -- the words of every part
    that carries any, in order, counted in characters and hashed -- so the composer can see a
    loss between the editor and the record (the Rust door's `Asked::received`)."""
    import hashlib
    st, owner = _state(tmp_path)
    cid = commands.open_conversation(
        st, {"author": owner, "op": "test-open-receipt"}, written_by=lambda: "test")[1]["conversation"]
    words = "## Instruction\n\nDetermine whether adapting it is worth it — ü😀.\n" * 120
    status, answer, _ = commands.write_post(
        st, {"conversation": cid, "author": owner, "action": "record-only", "text": words,
             "parts": [{"type": "text", "text": words}], "op": "test-receipt"},
        written_by=lambda: "test")
    assert status == 200, answer
    assert answer["received"] == {
        "parts_text_chars": len(words),
        "parts_text_sha256": hashlib.sha256(words.encode("utf-8")).hexdigest()}
    assert commands.received({"text": "only text"})["parts_text_chars"] == 9
    assert commands.received({"parts": [{"type": "text", "text": "a"}, {"type": "image", "ref": "adm-1"},
                                        {"type": "topic", "ref": "ent-1", "text": "#b"}]})[
        "parts_text_chars"] == 3


def test_a_lone_surrogate_never_breaks_the_receipt_of_a_written_post(tmp_path):
    """R2: JSON admits a lone surrogate; the receipt counts and hashes it as U+FFFD, as the
    browser's TextEncoder encodes it, and measuring can never fail a post already written."""
    import hashlib
    import json
    body = json.loads('{"text": "a\\ud83d b"}')
    assert body["text"][1] == "\ud83d", "JSON admits the lone surrogate"
    got = commands.received(body)
    assert got == {"parts_text_chars": 4,
                   "parts_text_sha256": hashlib.sha256("a� b".encode("utf-8")).hexdigest()}
    st, owner = _state(tmp_path)
    cid = commands.open_conversation(
        st, {"author": owner, "op": "test-open-surrogate"}, written_by=lambda: "test")[1]["conversation"]
    real = commands.received
    commands.received = lambda body: 1 / 0          # whatever measuring does, the post stands
    try:
        status, answer, later = commands.write_post(
            st, {"conversation": cid, "author": owner, "action": "record-only",
                 "text": "kept", "op": "test-surrogate"}, written_by=lambda: "test")
    finally:
        commands.received = real
    assert status == 200 and answer["post"] and "received" not in answer
