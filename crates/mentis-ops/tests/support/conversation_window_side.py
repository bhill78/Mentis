"""Build the web fixture, add the Conversations M5's window is tested on, and say Python's answers.

A has `H` older Turns and B has `10 * H`, then both get the same newest content: roots, nested
replies, folded agent work (follow-ups of a run and a Magnet's bookkeeping), an edited and a deleted
Turn, a filed reply, replies to and from another Conversation, a Turn whose parts Python annotates
(files held, missing and corrupt, a ref to no artifact, a ref to something that isn't one), anchored
replies (a version anchor, and a text range of a version since edited), a chain of agent work
deeper than a walk reads under a drawn follow-up, a Topic of several Turns (filed replies whose
parents are and aren't filed, a folded follow-up among them), and a thread bigger than a reply page.
C has A's history and A's newest content with ten times A's folded roots interleaved among its
newest drawn roots (`EXTRA` more, about half a run's follow-ups and half a Magnet's bookkeeping), as the
newest window of a big Conversation is on TEST.

`grow <root> <H>` instead opens that Brain again and adds ten times A's history in ten other
Conversations (Turns, replies, acts and folded agent work), touching nothing of A, B or C.

Printed: each Turn's light view (`_turn_view` + `_placed`, as the conversation read and the thread
read build them), the fields form, `batch=<N>`'s first and last, the roots, and the big threads; and
for each Conversation's Topic, its units, each of their views as the focused read places them
(`in_scope` the Topic's Turns), and `batch=<N>&topic=`'s first, last, older and newer.
"""
import json
import os
import sys
from types import SimpleNamespace

from mentis import artifacts
from mentis.conversation import anchors, versions
from mentis.spine import held as held_store
from mentis.web import (_placed, _reply_chain, _routes, _scope_units, _subtree, _threads_of,
                        _turn_view)
from mentis.web.fixture import build

import mentis.api as api


def text(words):
    return [{"type": "text", "text": words}]


# A's newest window folds five roots (the follow-up with a reply is drawn); C's ten times as many.
EXTRA = 45

if sys.argv[1] == "grow":
    root, H = sys.argv[2], int(sys.argv[3])
    corpus = api.open_corpus(root, access="write")
    cv = api.brain(corpus).conversations
    owner, nadia, vera = (cv.resolve_participant(a) for a in ("@brian", "@Nadia", "@Vera"))
    turns = acts = 0
    for k in range(10):
        c = cv.open_conversation(f"Load {k}", about="unrelated history")
        for p in (owner, nadia, vera):
            cv.join(p, c)
        prev = None
        for i in range(H + 70):
            if i % 7 == 3:
                t = cv.say(c, nadia, text(f"load {k} follow-up {i}"), written_by="exe-load")
            elif i % 4 == 1 and prev is not None:
                t = cv.say(c, vera, text(f"load {k} reply {i}"), replies_to=prev)
            else:
                t = cv.say(c, owner if i % 3 else nadia, text(f"load {k} turn {i}"))
            turns += 1
            if i % 5 == 0:
                cv.record_act(actor=owner, act="magnet-extracted", conversation=c, turn=t)
                acts += 1
            prev = t
    corpus.close()
    print(json.dumps({"turns": turns, "acts": acts}))
    sys.exit(0)

root, H, N = sys.argv[1], int(sys.argv[2]), int(sys.argv[3])
w = build(root)
cv, corpus, who = w["cv"], w["corpus"], w["who"]
owner, nadia, vera = who["@brian"], who["@Nadia"], who["@Vera"]
st = SimpleNamespace(corpus=corpus, cv=cv, brain=w["brain"])

LIGHT = ["id", "number", "parts", "author", "author_alias", "written_by", "at", "topics",
         "answering", "replies", "agent_work", "revision", "deleted", "root",
         "answering_number", "parent_in_scope", "thread_replies", "thread_repliers"]


elsewhere = cv.open_conversation("Elsewhere")
for p in (owner, nadia, vera):
    cv.join(p, elsewhere)
far = cv.say(elsewhere, nadia, text("a Turn in another Conversation"))


def conversation(name, older):
    c = cv.open_conversation(name, about="window test")
    for p in (owner, nadia, vera):
        cv.join(p, c)
    linked_home = cv.open_conversation("Linked home")
    cv.join(nadia, linked_home)
    linked_turn = cv.say(linked_home, nadia, text("a Turn in another Conversation"))
    cv.link_into(linked_turn, c, by=owner)
    cv.instruct_conversation(c, "Keep the read bounded.", about="performance",
                             attributed_to=owner)
    cv.place(w["personas"]["Designer"], c, by=owner,
             because="design work here uses the Designer behaviour")
    for i in range(older):
        cv.say(c, owner if i % 3 else nadia, text(f"older {i}"))
    return c


def admitted(data, name, keep=True):
    """An Admission of these bytes, held (or, `keep` False, their file gone: held-but-missing)."""
    digest, _ = held_store.put(corpus.root, data)
    adm = artifacts.admit_generated(corpus, digest, len(data), source="window-test",
                                    door="window-test", name=name, media_type="text/plain",
                                    actor=owner)
    if not keep:
        gone = held_store.path(corpus.root, digest)
        os.chmod(gone, 0o644)
        os.remove(gone)
    return adm


def newest(c, extra=0):
    """The same content, newest in every Conversation; `extra` more folded roots among the newest."""
    topic = cv.open_topic(c, "Plans", attributed_to=owner)
    r1 = cv.say(c, owner, text("root one"), addressed_to=[nadia])
    waiting = cv.say(c, owner, text("awaiting Vera"), addressed_to=[vera])
    cv.expect(waiting, of=vera, kind="result", by=owner,
              because="Vera was asked for the bounded-read result", conversation=c)
    failed = cv.say(c, owner, text("could not reach Nadia"), addressed_to=[nadia])
    cv.observe(failed, "delivery-failed", detail=f"{nadia}: no runtime")
    a = cv.say(c, nadia, text("reply to one"), replies_to=r1)
    b = cv.say(c, vera, text("reply to the reply"), replies_to=a)
    deep = cv.say(c, owner, text("deeper"), replies_to=b)
    cv.assign_topic(a, topic, attributed_to=owner)
    cv.assign_topic(deep, topic, attributed_to=owner)
    edited = cv.say(c, owner, text("before the edit"))
    # A text range of the first version, which the edit leaves behind: its likeness is counted.
    ranged = anchors.create_anchor(cv, {"version": edited, "type": "text-range", "part": 0,
                                        "start": 0, "end": 6, "unit": "codepoint",
                                        "expected_excerpt": "before"}, by=owner)["anchor"]
    versions.edit(cv, edited, by=owner, text="after the edit")
    whole = anchors.create_anchor(cv, {"version": r1, "type": "version"}, by=nadia)["anchor"]
    child = anchors.deep_dive(cv, whole, {"why": "inspect the anchored turn"}, by=owner)[
        "conversation"]
    cv.say(c, nadia, [{"type": "text", "text": "on this version"},
                      {"type": "anchor", "ref": whole}], replies_to=r1)
    cv.say(c, vera, [{"type": "anchor", "ref": ranged}, {"type": "text", "text": "this word"}],
           replies_to=edited)
    cv.assign_topic(edited, topic, attributed_to=owner)
    gone = cv.say(c, owner, text("to be deleted"))
    versions.delete(cv, gone, by=owner, because="not needed")
    cv.say(c, nadia, text("answers a Turn elsewhere"), replies_to=far)
    cv.say(elsewhere, vera, text("answers from elsewhere"), replies_to=r1)
    corrupt = admitted(f"to be corrupted in {c}".encode(), "c.txt")
    spoiled = held_store.path(corpus.root, artifacts.describe(corpus, corrupt,
                                                              verify=False)["digest"])
    os.chmod(spoiled, 0o644)
    spoiled.write_bytes(b"not what was held")
    held = cv.say(c, owner, [
        {"type": "text", "text": "see"},
        {"type": "image", "ref": "sha256:" + "0" * 64, "name": "x.png"},
        {"type": "file", "ref": admitted(f"held in {c}".encode(), "a.txt"), "alt": "a.txt"},
        {"type": "file", "ref": admitted(f"never held in {c}".encode(), "m.txt", keep=False)},
        {"type": "file", "ref": corrupt, "artifact": "replaced in place"},
        {"type": "link", "ref": admitted(f"linked in {c}".encode(), "l.txt")},
        {"type": "file", "ref": r1},
        {"type": "file", "ref": 7},
    ])
    big = cv.say(c, owner, text("a big thread"))
    cv.assign_topic(big, topic, attributed_to=owner)
    prev = big
    for i in range(30):
        prev = cv.say(c, nadia if i % 2 else vera, text(f"big {i}"),
                      replies_to=prev if i % 3 == 0 else big)
        if i in (0, 4, 9):
            cv.assign_topic(prev, topic, attributed_to=owner)
    # A run's follow-ups nobody was addressed by: agent work, folded. One has a reply that isn't.
    for i in range(4):
        fu = cv.say(c, nadia, text(f"agent follow-up {i}"), written_by="exe-fold")
        if i == 2:
            cv.assign_topic(fu, topic, attributed_to=owner)
    f = cv.say(c, nadia, text("agent follow-up with a reply"), written_by="exe-fold")
    cv.say(c, vera, text("a reply to it"), replies_to=f)
    # Agent work ten deep under it: a walk from one of them alone reads further than a walk from
    # all of them, so each is classified as it would be alone.
    prev = f
    for i in range(10):
        prev = cv.say(c, nadia, text(f"agent chain {i}"), written_by="exe-fold", replies_to=prev)
    # A Magnet's bookkeeping, under the owner: folded.
    m = cv.say(c, owner, text("one page extracted"))
    cv.record_act(actor=owner, act="magnet-extracted", conversation=c, turn=m)
    for i in range(8):
        for j in range(extra // 8 + (i < extra % 8)):
            if j % 2:
                x = cv.say(c, owner, text(f"page {i}.{j} extracted"))
                cv.record_act(actor=owner, act="magnet-extracted", conversation=c, turn=x)
            else:
                cv.say(c, nadia, text(f"agent follow-up {i}.{j}"), written_by="exe-fold")
        cv.say(c, owner if i % 2 else vera, text(f"newest root {i}"))
    return {"big": big, "deep": deep, "held": held, "edited": edited, "gone": gone,
            "r1": r1, "mechanics": m, "topic": topic, "chained": f, "child": child}


def light(cid, since):
    """Every Turn numbered above `since`, as the conversation read places it."""
    rows = cv.turns(cid)
    chain = _reply_chain(corpus, [r["turn"] for r in rows])
    root_of, _ = _threads_of(rows, chain)
    under = _subtree(rows, chain)
    numbers = {r["turn"]: r["number"] for r in rows}
    in_scope = set(numbers)
    views = {}
    for r in rows:
        if r["number"] <= since:
            continue
        v = _placed(_turn_view(st, r["entry"], r["number"]), r["turn"], root_of=root_of,
                    chain=chain, under=under, in_scope=in_scope, numbers=numbers)
        views[r["turn"]] = {k: v[k] for k in LIGHT}
    roots = [r["turn"] for r in rows if root_of[r["turn"]] == r["turn"]]
    return views, roots, {t: [x["turn"] for x in under.get(t, [])] for t in roots}


def focused(cid, topic):
    """The focused read's units, and each one's light view as it places them."""
    rows = cv.turns(cid)
    chain = _reply_chain(corpus, [r["turn"] for r in rows])
    root_of, _ = _threads_of(rows, chain)
    under = _subtree(rows, chain)
    numbers = {r["turn"]: r["number"] for r in rows}
    wanted = set(x["id"] for x in cv.topic_contributions(topic))
    units, unit = _scope_units(rows, wanted, root_of)
    assert unit == "turn"
    views = {}
    for r in units:
        v = _placed(_turn_view(st, r["entry"], r["number"]), r["turn"], root_of=root_of,
                    chain=chain, under=under, in_scope=wanted, numbers=numbers)
        views[r["turn"]] = {k: v[k] for k in LIGHT}
    return [r["turn"] for r in units], views


a = conversation("Window", H)
a_ids = newest(a)
b = conversation("Window", 10 * H)
b_ids = newest(b)
c = conversation("Window", H)
c_ids = newest(c, EXTRA)
out = {"a": a, "b": b, "c": c, "extra": EXTRA, "ids": {a: a_ids, b: b_ids, c: c_ids}, "views": {}, "roots": {}, "under": {},
       "fields": {}, "batch": {}, "topic": {}, "instructions": {}, "linked": {},
       "awaiting": {}, "failures": {}, "owed": {},
       "origin": {a: anchors.origin(cv, a),
                  a_ids["child"]: anchors.origin(cv, a_ids["child"]),
                  b_ids["child"]: anchors.origin(cv, b_ids["child"])}}
for cid, since in ((a, 0), (b, 10 * H), (c, H)):
    views, roots, under = light(cid, since)
    out["views"].update(views)
    out["roots"][cid] = roots
    out["under"].update(under)
    out["fields"][cid] = _routes(st, f"/api/conversations/{cid}",
                                 {"fields": ["name,about,participants,topics"]}, {}, "GET")
    full = _routes(st, f"/api/conversations/{cid}", {"batch": [str(N)]}, {}, "GET")
    out["instructions"][cid] = full["instructions"]
    out["linked"][cid] = {"conversation": cid, "linked": full["linked"],
                           "linked_total": full["linked_total"]}
    out["awaiting"][cid] = {"conversation": cid, "awaiting": full["awaiting"]}
    out["failures"][cid] = {"conversation": cid, "failures": full["failures"]}
    out["owed"][cid] = {"conversation": cid, "owed": full["owed"]}
    out["batch"][cid] = {k: full["batch"][k] for k in ("first", "last", "older", "units_total")}
    out["batch"][cid]["turns_total"] = full["turns_total"]
    topic = out["ids"][cid]["topic"]
    units, views = focused(cid, topic)
    got = _routes(st, f"/api/conversations/{cid}", {"batch": [str(N)], "topic": [topic]}, {},
                  "GET")
    out["topic"][cid] = {"units": units, "views": views,
                         "batch": {k: got["batch"][k] for k in
                                   ("first", "last", "older", "newer", "units_total")}}
print(json.dumps(out))
corpus.close()
