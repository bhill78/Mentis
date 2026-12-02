"""Conversations past the read caps the Rust reads once forwarded at (512 Turns a batch or thread,
64 or 512 linked Turns), and Python's answers to them from that exact Brain.

The Rust reads now answer any size with batch reads; these cases hold them to Python's answers
above each old cap, byte for byte."""
import json
import sys
from types import SimpleNamespace

from mentis.web.fixture import build
from mentis.web import _routes

root = sys.argv[1]
w = build(root)
st = SimpleNamespace(corpus=w["corpus"], cv=w["cv"], brain=w["brain"])
cv = w["cv"]
owner, nadia, vera = (w["who"][a] for a in ("@brian", "@Nadia", "@Vera"))
people = [owner, nadia, vera]

big = cv.open_conversation("Past the caps", about="more than any old cap")
plain_home = cv.open_conversation("Linked plainly", about="many plain linked Turns")
many_home = cv.open_conversation("Linked richly", about="more than 512 linked Turns")
for conversation in (big, plain_home, many_home):
    for p in people:
        cv.join(p, conversation)
topic = cv.open_topic(big, "Every tenth", attributed_to=owner)


def say(n, **kw):
    return cv.say(big, people[n % 3], [{"type": "text", "text": f"Turn {n}."}], **kw)


# 530 threads of one Turn, every tenth filed under a Topic, every 97th asking someone.
roots = []
for n in range(530):
    kw = {"addressed_to": [people[(n + 1) % 3]]} if n % 97 == 0 else {}
    turn = say(n, **kw)
    if n % 10 == 0:
        cv.assign_topic(turn, topic, attributed_to=owner)
    roots.append(turn)
# One thread of 540 Turns: a deep chain and a wide root, as people answer.
long_root = say(1000)
tip = long_root
thread = [long_root]
for n in range(539):
    reply = say(1001 + n, replies_to=tip if n % 3 else long_root)
    thread.append(reply)
    tip = reply
# 70 plain Turns (nothing filed, asked or answered) linked into one Conversation: past the plain
# read's old 64.
plain = [turn for n, turn in enumerate(roots) if n % 10 and n % 97][:70]
for turn in plain:
    cv.link_into(turn, plain_home, by=nadia)
# 520 linked into another, replies among them: past 512, read one Turn view at a time.
for turn in thread[:520]:
    cv.link_into(turn, many_home, by=vera)

answers = {"big": big, "plain_home": plain_home, "many_home": many_home,
           "long_root": long_root, "topic": topic, "whole": [], "linked": []}
asks = [{}, {"batch": ["30"]}, {"batch": ["all"]}, {"batch": ["600"]},
        {"batch": ["520"], "before": ["600"]}, {"batch": ["515"], "after": ["3"]},
        {"batch": ["600"], "around": [roots[300]]}, {"topic": [topic], "batch": ["all"]}]
for query in asks:
    got = _routes(st, f"/api/conversations/{big}", query, {}, "GET")
    answers["whole"].append({"conversation": big, "query": {k: v[0] for k, v in query.items()},
                             "answer": got, "raw": json.dumps(got)})
for home in (plain_home, many_home):
    got = _routes(st, f"/api/conversations/{home}", {"batch": ["0"]}, {}, "GET")
    answers["whole"].append({"conversation": home, "query": {"batch": "0"},
                             "answer": got, "raw": json.dumps(got)})
    answers["linked"].append({"conversation": home,
                              "linked": {"conversation": home, "linked": got["linked"],
                                         "linked_total": got["linked_total"]}})
got = _routes(st, f"/api/conversations/{big}/thread/{long_root}", {}, {}, "GET")
answers["thread"] = got
answers["thread_raw"] = json.dumps(got)
print(json.dumps(answers))
w["corpus"].close()
