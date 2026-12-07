"""Owner intervention requests carry what the owner needs to act (D, 2026-11-28).

C1 a question must be answerable from its own text; C2 an ask may carry the
steps the owner must take; C3 what an ask names is drawn with an excerpt; C5 a
withdrawal or a question asked back reaches the asker through the existing
resumption; C7 what an ask names that Mentis does not hold is said with it.
Disposable fixture Brains only.
"""
import pytest

from mentis.decision_presentation import (InvalidDecision, fields, self_contained,
                                          unheld, validate_batch)
from mentis.worker import NotPermitted
from tests._loop import _coordinator, a_conversation, post, say, world  # noqa: F401
from tests.decision_descriptors import question
from tests.test_decision_presentation import operate


def free(words, **presentation):
    q = question(words)
    q.pop("options")
    q["presentation"].update(type="free_response", stages=[],
                             scope="Tell the asker where the credential is stored.",
                             **presentation)
    return q


# -- C1 -------------------------------------------------------------------------

@pytest.mark.parametrize("words", [
    "Answer opr-8888f56bbfd0?", "See C:\\Work\\homelab\\SETUP.md",
    "Please answer opr-8888f56bbfd0 above", "Approve ent-e89925cea328?",
    "See SETUP.md and https://example.com/x", "Per docs/setup/SETUP.md?",
    "Review 2de5fb12a?"])
def test_a_question_that_only_points_elsewhere_is_refused_in_words(words):
    assert not self_contained(words)
    with pytest.raises(InvalidDecision) as exc:
        validate_batch({"questions": [question(words)]})
    assert {"path": "questions[0].question",
            "code": "self_contained_question_required"} in exc.value.problems
    assert "answerable from its own text" in str(exc.value)
    assert "presentation.steps" in str(exc.value)


@pytest.mark.parametrize("words", [
    "Merge branch X into Y now?", "Deploy?", "Chart 3?",
    "Merge feature/x into main?", "Is the credential stored per SETUP.md?",
    "Which chart width?"])
def test_ordinary_short_questions_stand_on_their_own(words):
    assert self_contained(words)
    assert validate_batch({"questions": [question(words)]})[0]["question"] == words


def test_stored_pointer_questions_keep_their_standing_on_read():
    q = question("Answer opr-8888f56bbfd0?")
    got = fields(q, q["because"])
    assert got["presentation_status"] == {"state": "complete", "problems": []}


def test_request_decision_refuses_it_and_says_why(world):
    from mentis.worker import ALL_TOOLS as TOOLS
    cv = world["cv"]
    _, _, grant = _coordinator(world, a_conversation(world))
    before = len(cv.history())
    with pytest.raises(NotPermitted, match="answerable from its own text"):
        operate(world, grant, "request_decision", **question("Answer opr-8888f56bbfd0?"))
    assert len(cv.history()) == before
    tool = next(t for t in TOOLS if t["name"] == "request_decision")
    assert "answerable from its own" in tool["description"]
    assert "presentation.steps" in tool["description"]


# -- C2 -------------------------------------------------------------------------

@pytest.mark.parametrize("steps", [[], [""], ["x" * 601], ["ok"] * 21, "one step", [3]])
def test_steps_are_validated(steps):
    q = question()
    q["presentation"]["steps"] = steps
    with pytest.raises(InvalidDecision, match="steps_array_1_to_20"):
        validate_batch(q)


def test_steps_are_stored_and_returned_by_the_decisions_read(world):
    from mentis.web import decisions_read
    cv = world["cv"]
    _, _, grant = _coordinator(world, a_conversation(world))
    steps = ["Open https://login.tailscale.com/admin/settings/oauth",
             "  Generate a client with the scopes devices:core and auth_keys  ",
             "Run: Set-Secret exp09-tailscale-api"]
    q = free("Where is the Experiment 09 Tailscale credential stored?", steps=steps)
    made = operate(world, grant, "request_decision", **q)
    stored = cv._act(made["expectation"])["detail"]["presentation"]["steps"]
    assert stored == [s.strip() for s in steps]
    read = decisions_read(world["state"], ids=[made["expectation"]])
    ask = next(e for e in read["expectations"] if e["id"] == made["expectation"])
    assert ask["presentation"]["steps"] == stored
    assert ask["presentation_status"]["state"] == "complete"
    assert "steps" not in question()["presentation"]       # optional: no new mandatory field


# -- C7 -------------------------------------------------------------------------

def test_what_mentis_does_not_hold_is_kept_with_the_ask_and_told(world):
    from mentis.web import decisions_read
    cv = world["cv"]
    _, _, grant = _coordinator(world, a_conversation(world))
    q = free("Is the credential stored as SETUP.md says?",
             steps=["Follow C:\\Work\\homelab\\experiments\\09\\SETUP.md section 2"])
    q["presentation"]["supporting"] = [
        {"kind": "commit", "repository": "homelab", "sha": "a" * 40, "label": "SETUP commit"},
        {"kind": "record", "id": "ent-0123456789ab", "label": "A post this Brain lacks"}]
    made = operate(world, grant, "request_decision", **q)
    want = ["homelab commit aaaaaaaaaaaa", "ent-0123456789ab", "SETUP.md",
            "C:\\Work\\homelab\\experiments\\09\\SETUP.md"]
    assert sorted(made["questions"][0]["unheld"]) == sorted(want)
    assert "not held in Mentis" in made["warnings"][0]
    assert sorted(cv.decision_form(made["form"])["questions"][0]["unheld"]) == sorted(want)
    ask = next(e for e in decisions_read(world["state"], ids=[made["expectation"]])["expectations"]
               if e["id"] == made["expectation"])
    assert sorted(ask["unheld"]) == sorted(want)
    # an ask naming nothing unheld carries nothing
    plain = operate(world, grant, "request_decision", **question("Which chart width?"))
    assert "warnings" not in plain and "unheld" not in cv._act(plain["expectation"])["detail"]


def test_unheld_reads_paths_but_not_ordinary_words():
    got = unheld({"question": "Use /etc/tailscale/key and docs/x.md, e.g. v1.2 or 3.5?",
                  "presentation": {}}, lambda i: True)
    assert got == ["/etc/tailscale/key", "docs/x.md"]


# -- C3 -------------------------------------------------------------------------

def test_a_referenced_post_is_drawn_with_an_excerpt_and_a_text_file_too(world):
    from mentis.fluid.inspect import EXCERPT, _Resolver
    cv = world["cv"]
    cid = a_conversation(world)
    _, _, grant = _coordinator(world, cid)
    long = ("I'll check the report first.\n\n" + "Step: open the console and copy the value. " * 40)
    turn = say(world, cid, long, action="record-only")["turn"]
    q = free("Where is the Experiment 09 Tailscale credential stored?")
    q["presentation"]["primary"] = {"kind": "record", "id": turn, "label": "Builder's setup steps"}
    made = operate(world, grant, "request_decision", **q)
    from mentis.fluid.inspect import about
    got = about(world["state"], [made["expectation"]])["about"][0]
    primary = got["question_references"][0]["primary"]
    assert primary["label"] == "Builder's setup steps"           # the asker's own label is kept
    ex = primary["availability"]["excerpt"]
    assert ex.startswith("I'll check the report first.") and ex.endswith("…")
    assert len(ex) <= EXCERPT + 1
    short = say(world, cid, "Scopes: devices:core, auth_keys.", action="record-only")["turn"]
    assert _Resolver(world["state"]).of(short)["excerpt"] == "Scopes: devices:core, auth_keys."


# -- C5 -------------------------------------------------------------------------

@pytest.mark.parametrize("words,back", [
    ("How do I generate it?", True), ("Before I do, which scopes are needed?", True),
    ("what scopes", True), ("Could you list the steps", True),
    ("Stored at exp09-tailscale-api.", False), ("", False)])
def test_asks_back(words, back):
    from mentis.conversation.posting import asks_back
    assert asks_back(words) is back


def _asked(world):
    cv = world["cv"]
    cid = a_conversation(world)
    _, parent, grant = _coordinator(world, cid)
    made = operate(world, grant, "request_decision",
                   **free("Where is the Experiment 09 Tailscale credential stored?"))
    out = operate(world, grant, "respond", text="Asked where the credential is stored.")
    return cv, cid, parent, made, out["turn"]


def _resumed(cv, parent):
    acts = [a for a in cv._children(parent) if a["act"] == "work-resumed"]
    assert len(acts) == 1
    return acts[0]


@pytest.mark.parametrize("how", ["withdraw", "asked-back"])
def test_the_asker_is_told_to_restate_through_the_existing_resumption(world, how):
    from mentis.web.dispatch import resume_dispatch
    cv, cid, parent, made, turn = _asked(world)
    said = ("I can't act on this: give me the steps." if how == "withdraw"
            else "What scopes does the credential need, and where do I create it?")
    chose = {"expectation": made["expectation"],
             **({"withdraw": True} if how == "withdraw" else {"words": True})}
    got = post(world, f"/api/conversations/{cid}/turns", {
        "author": world["who"]["@brian"], "text": said, "action": "record-only",
        "replies_to": turn, "chose": chose})
    assert "error" not in got, got
    act = _resumed(cv, parent)
    assert act["detail"]["event"]["restate"] == [{
        "question": made["expectation"],
        "why": "withdrawn" if how == "withdraw" else "asked-back", "owner_said": said}]
    work = resume_dispatch(cv, parent, act["id"])["work"]
    assert "restate the request in full and self-contained" in work
    assert said in work and "Where is the Experiment 09 Tailscale credential stored?" in work
    # the one dispatch the resumption already makes carries it; nothing else starts
    assert [s for s in world["sent"] if "restate the request" in s.get("work", "")]


def test_owner_words_over_the_quote_limit_are_cut_with_the_cut_said():
    from mentis.conversation.posting import OWNER_SAID_MAX, _owner_words
    assert _owner_words("  Why?  ", "ent-reply") == "Why?"
    exact = "\u00e9" * OWNER_SAID_MAX
    assert _owner_words(exact, "ent-reply") == exact
    long = "\u00e9" * OWNER_SAID_MAX + "TAIL"
    assert _owner_words(long, "ent-reply") == (
        "\u00e9" * OWNER_SAID_MAX
        + "\u2026 [cut at 2000 of 2004 characters; resolve ent-reply for the rest]")
    assert _owner_words(long, None) == (
        "\u00e9" * OWNER_SAID_MAX + "\u2026 [cut at 2000 of 2004 characters]")


@pytest.mark.parametrize("how", ["withdraw", "asked-back"])
def test_long_owner_words_reach_the_asker_cut_with_the_reply_to_resolve(world, how):
    cv, cid, parent, made, turn = _asked(world)
    said = ("I can't act on this: " if how == "withdraw" else "How do I do this? ") + "x" * 2500
    chose = {"expectation": made["expectation"],
             **({"withdraw": True} if how == "withdraw" else {"words": True})}
    got = post(world, f"/api/conversations/{cid}/turns", {
        "author": world["who"]["@brian"], "text": said, "action": "record-only",
        "replies_to": turn, "chose": chose})
    assert "error" not in got, got
    [restate] = _resumed(cv, parent)["detail"]["event"]["restate"]
    owner_said = restate["owner_said"]
    assert owner_said.startswith(said[:2000] + "\u2026 [cut at 2000 of %d characters; resolve ent-"
                                 % len(said)), owner_said
    assert owner_said.endswith(" for the rest]")
    reply = owner_said.rsplit("resolve ", 1)[1].split(" ", 1)[0]
    assert said in "".join(p.get("text", "") for p in
                                ((cv.corpus.read([reply])[0].get("body") or {}).get("parts") or ()))


def test_an_ordinary_answer_in_words_asks_nobody_to_restate(world):
    cv, cid, parent, made, turn = _asked(world)
    got = post(world, f"/api/conversations/{cid}/turns", {
        "author": world["who"]["@brian"], "text": "Stored as exp09-tailscale-api.",
        "action": "record-only", "replies_to": turn,
        "chose": {"expectation": made["expectation"], "words": True}})
    assert "error" not in got, got
    assert "restate" not in _resumed(cv, parent)["detail"]["event"]
