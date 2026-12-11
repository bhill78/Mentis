"""The other side of the moved reads' byte test: what Python's door gives `json.dumps` for each case,
on a changed BRAIN-SEED.

    worker_reads_side.py change <brain>    what `agent_reads_side.py change` writes, and some more
    worker_reads_side.py wire <brain>      print every case as JSON: op, args, then body or raises

The Rust side answers each case with `worker_reads::read` and compares bytes, or shows it forwarded.
Cases in `forward` are ones the door has to hand on whatever Python makes of them.
"""

import json
import pathlib
import sqlite3
import sys

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parents[3] / "mentis-ops" / "tests" / "support"))

import agent_reads_side  # noqa: E402
from agent_reads_side import AT, _text  # noqa: E402
from mentis import worker  # noqa: E402

import python_side  # noqa: E402

#: Stored as is, by hand: what a body read back has to come out of Python's `json` as. A repeated
#: key, floats written every way, an escaped letter, a lone surrogate, and characters outside ASCII
#: both raw and escaped.
ODD_BODY = ('{"z": 1.10, "a": [1E2, 1e16, 1e-05, -0.0, -0, 12345678901234567890123], '
            '"z": {"again": true}, "\\u0061b": "\\u00E9 caf\\u00e9 über \U0001f600", '
            '"lone": "\\ud800", "ctl": "\\u0001\\u007f\\/", "text": "an odd body"}')


def change(brain):
    agent_reads_side.change(brain)
    corpus, cv = python_side._open(brain)
    owner = cv.resolve_participant("@r1-owner")
    known = python_side._named(corpus, "conversation", "R1 known conversation")
    # Details and bodies holding what `json.dumps` writes in its own way, by the ordinary writers.
    said = cv.say(known, owner, _text("a turn with über \U0001f600 words\nand \"quotes\" \\ too"))
    cv.record_act(actor=owner, act="something-odd", conversation=known, turn=said,
                  because="während", about=[said],
                  detail={"f": 1.5e300, "small": 1e-7, "whole": 3.0, "n": -0.0, "u": "Ü\U0001f600",
                          "big": 123456789012345678901234567890, "nested": {"z": [1, {"y": None}]}})
    note = corpus.write(kind="note", attributed_to=owner, body={"text": "to copy"})
    _posts(corpus, cv, owner)
    _response_sets(corpus, cv, owner)
    _held_files(brain, corpus, cv, owner)
    _work_lines(corpus, cv, owner)
    _listings(corpus, cv, owner, known)
    corpus.close()
    db = sqlite3.connect(f"{brain}/corpus.db")
    with db:
        db.execute(
            "INSERT INTO entry (id, body, hash, family, def_name, def_version, attributed_to, "
            "written_by, recorded_at, origin, link_from, link_to, link_relation, "
            "link_relation_version, prev_hash) "
            "SELECT 'ent-oddbodyoddbody', ?, 'not-checked', family, def_name, def_version, "
            "attributed_to, written_by, recorded_at, origin, link_from, link_to, link_relation, "
            "link_relation_version, prev_hash FROM entry WHERE id = ?", (ODD_BODY, note))
    db.close()


def _posts(corpus, cv, owner):
    """A Conversation whose posts read every way `history`'s posts view shows them: replies, an
    edit, a deletion, two of one moment, a long first line, one that starts on a later line,
    and references and media with no words."""
    from mentis.conversation import versions
    from mentis.spine import seam
    place = cv.open_conversation("R1 posts", attributed_to=owner)
    writer = cv.create_participant("@r1-writer")
    cv.join(owner, place)
    cv.join(writer, place)
    first = cv.say(place, owner, _text("  \n\n the first line \r\nand a second"))
    reply = cv.say(place, writer, _text("a reply " + "é😀" * 150), replies_to=first)
    edited = cv.say(place, owner, _text("before the edit"))
    versions.edit(cv, edited, text="after the edit" + chr(0x2028) + "not shown", by=owner)
    gone = cv.say(place, writer, _text("to be deleted"), replies_to=reply)
    versions.delete(cv, gone, by=writer, because="never mind")
    held = seam._now
    moment = held()
    seam._now = lambda: moment
    cv.say(place, owner, _text("of one moment, written first"))
    cv.say(place, writer, _text("of one moment, written second"))
    seam._now = held
    cv.say(place, owner, [{"type": "turn", "ref": first, "text": "#1"},
                          {"type": "text", "text": " cited"}])
    cv.say(place, owner, [{"type": "turn", "ref": first}])
    cv.say(place, writer, _text(""))


def _response_sets(corpus, cv, owner):
    """Response sets as `resolve` shows them, written by the ordinary writers: answered, in
    conflict, marked ready, with own words (a replaced version) and every sort of interpretation,
    one whose post was edited out from under an answer, and one whose post was deleted."""
    from mentis.conversation import responses, versions
    place = cv.open_conversation("R1 forms", attributed_to=owner)
    coach = cv.create_participant("@r1-coach")
    cv.join(owner, place)
    cv.join(coach, place)

    def form(name, *fields):
        return f'```form version=1 name={name}\n' + "\n".join(fields) + "\n```"

    when = 'when: text "When may it start?" required'
    how = 'how: text "How?"'
    post = cv.say(place, coach, [{"type": "text", "text": "Fill in the window.\n\n" + form(
        "cutover", when, how) + "\n\n" + form("rollback", 'how: text "How is it rolled back?" required')}],
        addressed_to=[owner])
    shared = responses.open_set(cv, post, block="cutover", by=coach)["set"]
    responses.answer(cv, shared, field="when", value="tonight", by=owner)
    responses.answer(cv, shared, field="how", value="by hand é", by=coach, note="a note")
    responses.mark_ready(cv, shared, by=owner)
    responses.answer(cv, shared, field="when", value="tomorrow", by=coach)
    words_set = responses.open_set(cv, post, block="rollback", mode="each", by=owner)["set"]
    one = responses.write_words(cv, words_set, text="tonight, maybe", by=owner)["words"]
    said = responses.write_words(cv, words_set, text="tonight at nine \U0001f600", replaces=[one],
                                 by=owner)["words"]

    def read(proposes, start, end):
        return responses.interpret(cv, words_set, words=said, by=coach, proposes=proposes,
                                   passage={"start": start, "end": end,
                                            "expected_excerpt": "tonight at nine"[start:end]}
                                   )["interpretation"]

    yes = read({"type": "set-field", "field": "how", "value": "21:00"}, 8, 15)
    responses.reply(cv, yes, outcome="confirmed", by=owner)
    no = read({"type": "set-field", "field": "how", "value": "20:00"}, 0, 7)
    responses.reply(cv, no, outcome="declined", by=owner, reason="not eight")
    read({"type": "set-field", "field": "how", "value": "later"}, 0, 15)
    responses.answer(cv, words_set, field="how", value="by hand", by=owner)
    versions.edit(cv, post, text="Changed.\n\n" + form("cutover", when), by=coach)
    gone = cv.say(place, coach, [{"type": "text", "text": "Gone.\n\n" + form("cutover", when)}])
    deleted_set = responses.open_set(cv, gone, block="cutover", by=coach)["set"]
    responses.answer(cv, deleted_set, field="when", value="never", by=owner)
    versions.delete(cv, gone, by=coach, because="withdrawn")


def _held_files(brain, corpus, cv, owner):
    """Held artifacts as `resolve` shows them: an image, a PDF and a text file attached by their
    author, one purged, one whose file is lost, one returned on a Turn since deleted, one whose
    attaching Turn was deleted, and one nothing produced."""
    from mentis import artifacts
    from mentis.conversation import versions
    from mentis.spine import held
    place = cv.open_conversation("R1 files", attributed_to=owner)
    cv.join(owner, place)

    def attach(data, name, act=artifacts.SUBMITTED, media="application/octet-stream"):
        digest, _ = held.put(brain, data)
        with corpus.atomic():
            adm = artifacts.admit_generated(
                corpus, digest, len(data), source=f"submission:{owner}",
                door="human-ingress", name=name, media_type=media, actor=owner)
            turn = cv.say(place, owner, [*_text(f"here is {name}"),
                                         {"type": "file", "ref": adm, "alt": name}])
            artifacts.record_generated(
                corpus, cv, adm, act=act, actor=owner, conversation=place, turn=turn,
                because="attached by its author to this Turn",
                detail={"digest": digest, "size": len(data), "claimed_name": name})
        return adm, turn, digest

    attach(b"\x89PNG\r\n\x1a\n a picture", "shot é.png", media="image/png")
    attach(b"%PDF-1.7 paper", "paper.pdf", media="application/pdf")
    attach(b"# words\n", "words.md", media="text/markdown")
    purged = attach(b"to be purged", "gone.txt")[0]
    artifacts.purge(corpus, cv, purged, by=owner, because="the owner ended it")
    lost = attach(b"lost bytes", "lost.txt")[2]
    pathlib.Path(held.path(brain, lost)).unlink()
    for data, act in ((b"returned then deleted", artifacts.RETURNED),
                      (b"attached then deleted", artifacts.SUBMITTED)):
        _, turn, _ = attach(data, "deleted.txt", act=act)
        versions.delete(cv, turn, by=owner, because="withdrawn")
    digest, _ = held.put(brain, b"nothing produced this")
    artifacts.admit_generated(corpus, digest, 21, source="import", door="import",
                              name=None, media_type="text/plain", actor=owner)


def _work_lines(corpus, cv, owner):
    """A line of work as `resolve` and `history` show it natively (Caretaker C2): the owner's
    request, a delegation to a helper on the builder's Turn, the helper's run, its result Turn,
    returns and a claim with more evidence than is shown, the owner's replies to the result and to
    the request, a continuation, and a deleted Turn that answered work."""
    from mentis.conversation import versions
    place = cv.open_conversation("R1 work", attributed_to=owner)
    builder = cv.create_participant("@r1-builder")
    helper = cv.create_participant("@r1-helper")
    for who in (owner, builder, helper):
        cv.join(who, place)
    asked = cv.say(place, owner, _text("Please build the thing é\nwith care"),
                   addressed_to=[builder])
    request = cv.record_act(actor=owner, act="expectation-recorded", conversation=place,
                            turn=asked, about=[builder], detail={"expects": "result"})
    handing = cv.say(place, builder, _text("Handing the tests to the helper"), replies_to=asked)
    child = cv.record_act(actor=builder, act="expectation-recorded", conversation=place,
                          turn=handing, caused_by=request, about=[helper],
                          detail={"expects": "result", "reach": "work"})
    cv.record_act(actor=builder, act="work-delegated", conversation=place, turn=handing,
                  caused_by=request, about=[child])
    started = cv.record_act(actor=helper, act="execution-started", conversation=place,
                            turn=handing, execution="r1-work-run", runtime="r1-runtime",
                            caused_by=child, detail={"authority": {"scope": "worker"}})
    result = cv.say(place, helper, _text("Tests written; all pass"), replies_to=handing)
    cv.record_act(actor=helper, act="result-returned", conversation=place, turn=result,
                  execution="r1-work-run", runtime="r1-runtime", caused_by=started)
    for n in range(10):
        cv.record_act(actor=helper, act="artifact-returned", conversation=place, turn=result,
                      execution="r1-work-run", caused_by=child, about=[f"adm-r1work{n:04d}"])
    cv.record_act(actor=helper, act="outcome-claimed", conversation=place, turn=result,
                  execution="r1-work-run", caused_by=child,
                  detail={"result": "met", "summary": "tests über all",
                          "evidence": [f"e{n}" for n in range(8)], "results": ["r1"]})
    cv.record_act(actor="mentis", act="something-later", conversation=place,
                  execution="r1-work-run", detail={"n": 1})
    cv.say(place, owner, _text("Thanks, that result is fine"), replies_to=result)
    again = cv.say(place, owner, _text("One more thing on the request"), replies_to=asked)
    cv.record_act(actor=owner, act="expectation-recorded", conversation=place, turn=again,
                  caused_by=request, about=[builder], detail={"expects": "result"})
    answered = cv.say(place, builder, _text("Answered, then withdrawn"), replies_to=asked)
    cv.record_act(actor=builder, act="turn-said", conversation=place, turn=answered,
                  detail={"answers_request": request})
    versions.delete(cv, answered, by=builder, because="withdrawn")


def _listings(corpus, cv, owner, known):
    """More than a page of each paged listing: Participants past `participants`' default page, one
    of them a CLI-session Participant and some in the known Conversation, and decision questions
    past `owner_decisions`' default, answered and open."""
    from mentis.conversation import versions
    from mentis.session_identity import WRITTEN_BY, describe
    cli = cv.resolve_participant("@Claude-CLI-r1host", about=describe("claude", "r1host"),
                                 written_by=WRITTEN_BY)
    cv.join(cli, known)
    for n in range(45):
        who = cv.resolve_participant(f"@r1-listed-{n:02d}", about=f"listed participant {n}")
        if n % 3 == 0:
            cv.join(who, known)
    # Taking part in `known` without a `participates-in` link (`artifacts.participation`): one only
    # posted, one only addressed, and one whose only post (addressing a fourth) was deleted, so
    # neither of those two takes part.
    poster = cv.resolve_participant("@r1-tp-poster", about="only posted")
    named = cv.resolve_participant("@r1-tp-named", about="only addressed")
    gone = cv.resolve_participant("@r1-tp-gone", about="its post deleted")
    away = cv.resolve_participant("@r1-tp-away", about="addressed by a deleted post")
    cv.say(known, poster, _text("posted without joining"))
    cv.say(known, owner, _text("for you"), addressed_to=[named])
    lost = cv.say(known, gone, _text("said, then deleted"), addressed_to=[away])
    versions.delete(cv, lost, by=owner, because="withdrawn")
    for n in range(13):
        said = cv.say(known, owner, _text(f"decide {n}?"))
        asked = cv.record_act(actor=owner, act="expectation-recorded", conversation=known,
                              turn=said, detail={"expects": "decision", "question": f"decide {n}?"})
        if n % 2 == 0:
            cv.record_act(actor=owner, act="decision-answered", conversation=known,
                          turn=said, caused_by=asked, detail={"label": f"yes {n}"})


def posts_id(brain):
    corpus, cv = python_side._open(brain)
    print(next(c["id"] for c in cv.all_conversations() if c["body"]["name"] == "R1 posts"))
    corpus.close()


def grow(brain):
    """Two thousand Turns and their acts in a Conversation that is none of the posts view's."""
    corpus, cv = python_side._open(brain)
    owner = cv.resolve_participant("@r1-owner")
    place = cv.open_conversation("R1 unrelated", attributed_to=owner)
    cv.join(owner, place)
    with corpus.atomic():
        for n in range(2000):
            said = cv.say(place, owner, _text(f"unrelated {n}"))
            cv.record_act(actor=owner, act="something-odd", conversation=place, turn=said)
    corpus.close()


def _sort_of(op, args, value):
    """What an answer is, for the counts: a `resolve` by what it says it is, the rest by branch."""
    if op == "resolve":
        return "not known" if value.get("known") is False else value.get("what", "?")
    if op == "history" and args.get("set"):
        return "set changes: refused" if "refused" in value else "set changes"
    if op == "history" and value.get("view") == "posts":
        return "posts"
    if op in ("history", "owner_decisions", "governed", "participants"):
        return "refused" if "refused" in value or "error" in value else "page"
    return "answer"


def wire(brain):
    corpus, cv = python_side._open(brain)
    surface = worker.Surface(brain, corpus=corpus)
    worker.time.time = lambda: AT
    db = sqlite3.connect(f"file:{brain}/corpus.db?mode=ro", uri=True)
    ids = [r[0] for r in db.execute("SELECT id FROM entry ORDER BY seq")]
    conversations = [r[0] for r in db.execute(
        "SELECT id FROM entry WHERE def_name = 'conversation' AND family = 'entry' "
        "AND link_relation IS NULL ORDER BY seq DESC LIMIT 6")]
    participants = [r[0] for r in db.execute(
        "SELECT actor FROM operational GROUP BY actor ORDER BY COUNT(*) DESC LIMIT 4")]
    turns = [r[0] for r in db.execute(
        "SELECT turn FROM operational WHERE turn IS NOT NULL "
        "GROUP BY turn ORDER BY COUNT(*) DESC LIMIT 4")]
    sets = [r[0] for r in db.execute(
        "SELECT id FROM entry WHERE def_name = 'response-set' AND family = 'entry' ORDER BY seq DESC")]
    forms = [r[0] for r in db.execute(
        "SELECT id FROM operational WHERE act = 'decision-form' ORDER BY seq DESC")]
    db_posts = next(c["id"] for c in cv.all_conversations() if c["body"]["name"] == "R1 posts")
    db.close()
    known = python_side._named(corpus, "conversation", "R1 known conversation")

    cases = []  # (op, args, must the door forward whatever Python says?)
    def answerable(op, *many):
        cases.extend((op, args, False) for args in many)

    def forwarded(op, *many):
        cases.extend((op, args, True) for args in many)

    # -- capabilities, kinds --------------------------------------------------------------------
    answerable("capabilities", {}, {"anything": 1})
    answerable("kinds", {}, {"anything": 1})

    # -- resolve --------------------------------------------------------------------------------
    answerable("resolve", *[{"ref": one} for one in ids])
    answerable("resolve", *[{"ref": one} for one in (
        "ent-nothing-holds-this", "", " ", "it's", "café \U0001f600", "a\nb", "a\"b\\c")])
    forwarded("resolve", {}, {"ref": None}, {"ref": 5}, {"ref": True}, {"ref": ["x"]}, {"ref": {}},
              {"ref": "a\0b"})

    # -- history --------------------------------------------------------------------------------
    filters = [{}, *[{"conversation": c} for c in conversations],
               *[{"turn": t} for t in turns], *[{"participant": p} for p in participants],
               {"conversation": known, "turn": turns[0]},
               {"conversation": known, "participant": participants[0]},
               {"turn": "ent-nothing", "participant": "nobody"},
               {"conversation": ""}, {"turn": ""}, {"participant": ""},
               {"conversation": None, "turn": None, "participant": None}, {"since": ""},
               {"since": None}, {"set": ""}, {"set": None}, {"set": "", "since": ""}]
    for one in filters:
        answerable("history", one, {**one, "limit": None},
                   *[{**one, "limit": n} for n in (1, 3, 40, 1000)])
    # `view` (Workstream R): acts as before; a Conversation alone, or posts, its posts.
    answerable("history", *[{**one, "view": v} for one in filters[:3]
                            for v in ("acts", " acts ", "", None)],
               {"view": "acts", "turn": turns[0]})
    place = db_posts
    for c in [place, *conversations, "ent-nothing", turns[0], " " + place, "it's", "café"]:
        given = {"conversation": c}
        answerable("history", given, {**given, "view": "posts"}, {**given, "view": " posts "},
                   {**given, "view": "  "}, *[{**given, "limit": n} for n in (1, 2, 3, 40, 1000)],
                   {**given, "view": "posts", "turn": turns[0], "limit": 2})
    answerable("history", {"view": "posts"}, {"view": "posts", "conversation": ""},
               {"view": "posts", "conversation": None, "turn": turns[0]},
               {"view": "nonsense"}, {"view": "it's", "conversation": known})
    forwarded("history", {"view": 5})
    answerable("history", {"since": "x"}, {"since": "  "}, {"since": "it's", "limit": 3},
               {"since": "x", "conversation": known}, {"set": "", "since": "x"})
    forwarded("history", *[{"limit": n} for n in (0, -1, 1001, 1.5, 2.0, "3", "", True, False, [], {}, 1e3)],
              {"conversation": 5}, {"conversation": 0}, {"turn": ["x"]}, {"participant": True},
              {"since": 1}, {"since": 0}, {"set": 5}, {"set": 0}, {"set": True},
              {"since": "x", "limit": 0})

    # -- history work=, execution=, before= (Caretaker C2) -------------------------------------
    work_place = next(c["id"] for c in cv.all_conversations() if c["body"]["name"] == "R1 work")
    request = next(a["id"] for a in cv.history(conversation=work_place)
                   if a["act"] == "expectation-recorded" and not a.get("caused_by"))
    child = next(a["id"] for a in cv.history(conversation=work_place)
                 if a["act"] == "expectation-recorded" and a.get("caused_by")
                 and (a.get("detail") or {}).get("reach"))
    helper = cv.resolve_participant("@r1-helper")
    for one in ({"work": request}, {"work": child}, {"execution": "r1-work-run"},
                {"work": request, "participant": helper}, {"work": request, "turn": turns[0]},
                {"work": request, "conversation": work_place},
                {"execution": "r1-work-run", "participant": helper},
                {"work": request, "execution": "r1-work-run"},
                {"work": request, "execution": "nothing"},
                {"work": "opr-nothing-holds-this"}, {"execution": "nothing"},
                {"work": "", "execution": ""}, {"before": ""}):
        answerable("history", one, *[{**one, "limit": n} for n in (1, 3, 40)])
    for one in ({"work": request}, {"execution": "r1-work-run"}, {"participant": helper}, {},
                {"conversation": work_place, "view": "acts"}):
        page = surface.history(**{k: v for k, v in one.items() if k != "view"},
                               view=one.get("view"), limit=3)
        while page.get("next"):
            given = {**one, "limit": 3, "before": page["next"]}
            answerable("history", given)
            page = surface.history(**{k: v for k, v in given.items() if k != "view"},
                                   view=one.get("view"))
        answerable("history", {**one, "before": "opr-nothing-holds-this"},
                   {**one, "before": request, "limit": 2})
    page = surface.history(conversation=work_place, limit=2)
    while page.get("next"):
        given = {"conversation": work_place, "limit": 2, "before": page["next"]}
        answerable("history", given, {**given, "view": "posts"})
        page = surface.history(**given)
    answerable("history", {"conversation": work_place, "before": "ent-nothing"},
               {"conversation": work_place, "before": request})
    forwarded("history", {"work": 5}, {"execution": True}, {"before": ["x"]})

    # -- history set= ---------------------------------------------------------------------------
    for one in [*sets, *forms, "ent-nothing", known, "  ", " " + (forms or [known])[0] + " ", "it's"]:
        first = surface.set_changes(one.strip())
        mids = [c["entry"] for c in first.get("changes", ())]
        for since in [None, "", one.strip(), "  ", "not-a-member", "it's", *mids[:2], *mids[-1:],
                      " " + (mids or ["x"])[0] + " "]:
            given = {"set": one} if since is None else {"set": one, "since": since}
            answerable("history", given, *[{**given, "limit": n} for n in (1, 2, 40, 200)])
    forwarded("history", *[{"set": (forms or [known])[0], "limit": n}
                           for n in (0, -1, 201, 1.5, "3", True)],
              {"set": (forms or [known])[0], "since": 1})

    # -- owner_decisions ------------------------------------------------------------------------
    for one in [*conversations, "ent-nothing", " " + known + " ", "it's", "café", "", "  ", None]:
        given = {} if one is None else {"conversation": one}
        answerable("owner_decisions", given, {**given, "most": None},
                   *[{**given, "most": n} for n in (1, 2, 5, 40)])
    answerable("owner_decisions", {"conversation": None})
    forwarded("owner_decisions", *[{"conversation": known, "most": n}
                                   for n in (0, -1, 41, 100, 1.5, "3", "", True, [], {})],
              {"conversation": 5}, {"conversation": ["x"]}, {"conversation": True})

    # -- governed -------------------------------------------------------------------------------
    grid = [{}, *[{"kind": k} for k in (
                "rule", "lesson", "persona", " rule ", "contribution", "note", "no-such-kind", "",
                "it's", None)],
            *[{"q": q} for q in ("", None, "replace", "a standing rule", "ZZZZ", "r1-owner",
                                 "Überblick", "reviewer", "proposal number", "the rule")],
            *[{"state": s} for s in ("proposed", "recorded", "standing", "history", "unknown",
                                     "x", " standing ", "", None, "it's")],
            {"kind": "rule", "state": "history", "q": "rule", "limit": 3},
            {"state": "x", "kind": "no-such-kind"}, {"cursor": "g1.1"},
            {"limit": None}, {"kind": "rule", "limit": None}]
    answerable("governed", *grid, *[{"limit": n} for n in (1, 2, 40, 1000)])
    forwarded("governed", *[{"limit": n} for n in (0, -1, 1001, 1.5, "3", "", True, [], {})],
              {"kind": 5}, {"q": 5}, {"state": 5}, {"kind": 0}, {"q": []}, {"state": False})

    # -- the paged listings (D5): every page, walked to its end -----------------------------------
    for one in [{}, {"conversation": known}, {"q": "listed"}, {"q": "r1-listed-1"},
                {"conversation": known, "q": "cli"}, {"q": "ZZZZ"}]:
        for limit in (None, 1, 7, 40, 200, 500):
            given = dict(one) if limit is None else {**one, "limit": limit}
            answerable("participants", given)
            page = surface.participants(given.get("conversation"), given.get("q"),
                                        given.get("limit"))
            while page.get("next_offset") is not None and limit in (7, 40):
                given = {**given, "offset": page["next_offset"]}
                answerable("participants", given)
                page = surface.participants(given.get("conversation"), given.get("q"),
                                            given.get("limit"), given.get("offset"))
    # Who takes part in each Conversation, by its Turns as they now read (edited, deleted).
    answerable("participants", *[{"conversation": c, "limit": 200} for c in conversations])
    answerable("participants", {"offset": 0}, {"offset": 10_000}, {"offset": -1},
               {"limit": 0}, {"limit": -3}, {"conversation": ""}, {"conversation": "  "},
               {"conversation": "ent-nothing"}, {"conversation": "it's"},
               {"conversation": " " + known + " "}, {"conversation": None})
    forwarded("participants", {"limit": "3"}, {"limit": 1.5}, {"offset": "2"}, {"offset": 1.5},
              {"offset": True}, {"conversation": 5}, {"q": 5})
    for most in (None, 1, 2, 5):
        given = {"conversation": known} if most is None else {"conversation": known, "most": most}
        page = surface.owner_decisions(known, most)
        while page.get("next_offset") is not None:
            given = {**given, "offset": page["next_offset"]}
            answerable("owner_decisions", given)
            page = surface.owner_decisions(known, most, page["next_offset"])
    answerable("owner_decisions", {"conversation": known, "offset": 0},
               {"conversation": known, "offset": 500}, {"conversation": known, "offset": -2})
    forwarded("owner_decisions", {"conversation": known, "offset": "1"},
              {"conversation": known, "offset": 1.5})
    for one in ({}, {"kind": "rule"}, {"state": "standing"}):
        page = surface.governed(**one, limit=2, cursor="start")
        answerable("governed", {**one, "limit": 2, "cursor": "start"},
                   {**one, "limit": 2, "cursor": ""})
        while page.get("next_cursor"):
            answerable("governed", {**one, "limit": 2, "cursor": page["next_cursor"]})
            page = surface.governed(**one, limit=2, cursor=page["next_cursor"])
    answerable("governed", {"cursor": "g1.x"}, {"cursor": "nonsense"}, {"cursor": "g1.-1"},
               {"limit": 1}, {"limit": 1, "kind": "rule"})

    out = []
    for op, args, forward in cases:
        case = {"op": op, "args": args, "forward": forward}
        try:
            with surface.cv.reading():
                value = worker._result(surface, op, dict(args))
            case["body"] = json.dumps(value, default=str)
            case["sort"] = _sort_of(op, args, value)
        except Exception as failure:  # noqa: BLE001  what is compared is that it failed
            case["raises"] = type(failure).__name__
            case["sort"] = "Python raised"
        out.append(case)
    # `/fluid/api/participants`' pages (`fluid.read.participants`), walked by `next_offset`.
    from mentis.fluid import read as fluid_read
    fluid_pages = []
    for limit, runtimes, q in ((7, False, None), (10, True, None), (3, True, "listed-1"),
                               (100, False, None)):
        at = 0
        while at is not None:
            got = fluid_read.participants(cv, q=q, limit=limit, runtimes=runtimes, offset=at)
            fluid_pages.append({"limit": limit, "runtimes": runtimes, "q": q, "offset": at,
                                "answer": got})
            at = got.get("next_offset")
    # Python's side of the renderer alone, on the raw text.
    print(json.dumps({"at": AT, "cases": out, "fluid_participants": fluid_pages,
                      "odd_body": ODD_BODY,
                      "odd_body_dumped": json.dumps(json.loads(ODD_BODY), default=str)}))
    corpus.close()


if __name__ == "__main__":
    what, where = sys.argv[1], sys.argv[2]
    if what == "change":
        change(where)
    elif what == "wire":
        wire(where)
    elif what == "posts-id":
        posts_id(where)
    elif what == "grow":
        grow(where)
    else:
        raise SystemExit(f"no {what!r}")
