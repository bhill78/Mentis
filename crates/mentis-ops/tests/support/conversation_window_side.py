"""Build the web fixture, add two Conversations M5's window is tested on, and say Python's answers.

A has `H` older Turns and B has `10 * H`, then both get the same newest content: roots, nested
replies, folded agent work (follow-ups of a run and a Magnet's bookkeeping), an edited and a deleted
Turn, a filed reply, replies to and from another Conversation, an attachment Python annotates, and a
thread bigger than a reply page.

Printed: each Turn's light view (`_turn_view` + `_placed`, as the conversation read and the thread
read build them), the fields form, `batch=<N>`'s first and last, the roots, and the big threads.
"""
import json
import sys
from types import SimpleNamespace

from mentis.conversation import versions
from mentis.web import _placed, _reply_chain, _routes, _subtree, _threads_of, _turn_view
from mentis.web.fixture import build

root, H, N = sys.argv[1], int(sys.argv[2]), int(sys.argv[3])
w = build(root)
cv, corpus, who = w["cv"], w["corpus"], w["who"]
owner, nadia, vera = who["@brian"], who["@Nadia"], who["@Vera"]
st = SimpleNamespace(corpus=corpus, cv=cv, brain=w["brain"])

LIGHT = ["id", "number", "parts", "author", "author_alias", "written_by", "at", "topics",
         "answering", "replies", "agent_work", "revision", "deleted", "root",
         "answering_number", "parent_in_scope", "thread_replies", "thread_repliers"]


def text(words):
    return [{"type": "text", "text": words}]


elsewhere = cv.open_conversation("Elsewhere")
for p in (owner, nadia, vera):
    cv.join(p, elsewhere)
far = cv.say(elsewhere, nadia, text("a Turn in another Conversation"))


def conversation(name, older):
    c = cv.open_conversation(name, about="window test")
    for p in (owner, nadia, vera):
        cv.join(p, c)
    for i in range(older):
        cv.say(c, owner if i % 3 else nadia, text(f"older {i}"))
    return c


def newest(c):
    """The same content, newest in both Conversations."""
    topic = cv.open_topic(c, "Plans", attributed_to=owner)
    r1 = cv.say(c, owner, text("root one"), addressed_to=[nadia])
    a = cv.say(c, nadia, text("reply to one"), replies_to=r1)
    b = cv.say(c, vera, text("reply to the reply"), replies_to=a)
    deep = cv.say(c, owner, text("deeper"), replies_to=b)
    cv.assign_topic(a, topic, attributed_to=owner)
    edited = cv.say(c, owner, text("before the edit"))
    versions.edit(cv, edited, by=owner, text="after the edit")
    gone = cv.say(c, owner, text("to be deleted"))
    versions.delete(cv, gone, by=owner, because="not needed")
    cv.say(c, nadia, text("answers a Turn elsewhere"), replies_to=far)
    cv.say(elsewhere, vera, text("answers from elsewhere"), replies_to=r1)
    held = cv.say(c, owner, [{"type": "text", "text": "see"},
                             {"type": "image", "ref": "sha256:" + "0" * 64, "name": "x.png"}])
    big = cv.say(c, owner, text("a big thread"))
    prev = big
    for i in range(30):
        prev = cv.say(c, nadia if i % 2 else vera, text(f"big {i}"),
                      replies_to=prev if i % 3 == 0 else big)
    # A run's follow-ups nobody was addressed by: agent work, folded. One has a reply that isn't.
    for i in range(4):
        cv.say(c, nadia, text(f"agent follow-up {i}"), written_by="exe-fold")
    f = cv.say(c, nadia, text("agent follow-up with a reply"), written_by="exe-fold")
    cv.say(c, vera, text("a reply to it"), replies_to=f)
    # A Magnet's bookkeeping, under the owner: folded.
    m = cv.say(c, owner, text("one page extracted"))
    cv.record_act(actor=owner, act="magnet-extracted", conversation=c, turn=m)
    for i in range(8):
        cv.say(c, owner if i % 2 else vera, text(f"newest root {i}"))
    return {"big": big, "deep": deep, "held": held, "edited": edited, "gone": gone,
            "r1": r1, "mechanics": m}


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


a = conversation("Window", H)
a_ids = newest(a)
b = conversation("Window", 10 * H)
b_ids = newest(b)
out = {"a": a, "b": b, "ids": {a: a_ids, b: b_ids}, "views": {}, "roots": {}, "under": {},
       "fields": {}, "batch": {}}
for cid, since in ((a, 0), (b, 10 * H)):
    views, roots, under = light(cid, since)
    out["views"].update(views)
    out["roots"][cid] = roots
    out["under"].update(under)
    out["fields"][cid] = _routes(st, f"/api/conversations/{cid}",
                                 {"fields": ["name,about,participants,topics"]}, {}, "GET")
    full = _routes(st, f"/api/conversations/{cid}", {"batch": [str(N)]}, {}, "GET")
    out["batch"][cid] = {k: full["batch"][k] for k in ("first", "last", "older", "units_total")}
    out["batch"][cid]["turns_total"] = full["turns_total"]
print(json.dumps(out))
corpus.close()
