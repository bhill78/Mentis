"""Build the ordinary web fixture once and say R4.2's Python answers from that exact Brain."""
import json
import os
import sys
from types import SimpleNamespace

from mentis.web.fixture import build
from mentis import artifacts
from mentis.conversation import anchors, versions
from mentis.spine import held as held_store
from mentis.web import _routes

root = sys.argv[1]
w = build(root)
st = SimpleNamespace(corpus=w["corpus"], cv=w["cv"], brain=w["brain"])
cid = w["design"]
turn = w["cv"].turns(cid)[0]["turn"]
expectation = next(a["id"] for a in w["corpus"].operational(turn=turn)
                   if a["act"] == "expectation-recorded")
# The record already says one instance is open, while the machine-local registry contributes its
# boundary reference.  Raw state therefore has two refs; every R4.2 GET below may expose only bool.
w["cv"].record_act(actor=w["who"]["@Nadia"], act="execution-started",
                   conversation=cid, turn=turn, caused_by=expectation,
                   execution="instance-durable", runtime="codex")
# An unassigned intake request is resumable until a machine-local execution carries it.  This
# exercises intake's liveness branch with an overlay-only reference, not merely its JSON shape.
intake_turn = w["cv"].say(cid, w["who"]["@Nadia"],
                          [{"type": "text", "text": "Please carry this request."}])
intake_expectation = w["cv"].record_act(
    actor=w["who"]["@Nadia"], act="expectation-recorded",
    conversation=cid, turn=intake_turn, detail={"expects": "result"})
w["cv"].record_act(actor=w["who"]["@Nadia"], act="assignment-unresolved",
                   conversation=cid, turn=intake_turn, caused_by=intake_expectation,
                   because="nobody designated")
intake_without_live = _routes(st, "/api/intake", {}, {}, "GET")
w["cv"].begin_execution(participant=w["who"]["@Nadia"], conversation=cid,
                         for_expectation=intake_expectation, runtime="codex")
# A bounded plain thread: no decisions, filings, anchors or edited lines.  It exercises the thread
# projection itself, including a nested reply's descendant counts and the newest-three repliers.
people = list(w["who"].values())
plain_root = w["cv"].say(cid, people[0], [{"type": "text", "text": "Thread root."}])
plain_reply = w["cv"].say(cid, people[1], [{"type": "text", "text": "First reply."}],
                           replies_to=plain_root)
plain_nested = w["cv"].say(cid, people[2], [{"type": "text", "text": "Nested reply."}],
                            replies_to=plain_reply)
plain_last = w["cv"].say(cid, people[0], [{"type": "text", "text": "Last reply."}],
                          replies_to=plain_root)
# A long thread: past the old 64-Turn seam, with a deep chain and a wide root.
long_root = w["cv"].say(cid, people[0], [{"type": "text", "text": "Long thread root."}])
tip = long_root
for n in range(180):
    reply = w["cv"].say(cid, people[n % len(people)], [{"type": "text", "text": f"Reply {n}."}],
                        replies_to=tip if n % 3 else long_root)
    tip = reply
# What Python's writers don't make, and its readers answer: a blank alias shows the reference, and a
# blank runtime is `auto`. These come from R4.1's rules in `lists`, which the views share.
blank = w["corpus"].write(kind="participant", body={"alias": ""}, attributed_to=w["who"]["@Nadia"])
w["cv"].join(blank, cid, attributed_to=w["who"]["@Nadia"])
blank_runtime = w["corpus"].write(kind="runtime-default", body={"participant": blank, "runtime": ""},
                                  attributed_to=w["who"]["@Nadia"])
w["corpus"].establish(blank_runtime, attributed_to=w["who"]["@Nadia"], reason="blank")
form_expectation = next((a["id"] for a in w["corpus"].operational()
                         if a["act"] == "expectation-recorded"
                         and (a.get("detail") or {}).get("form")), None)
cv, corpus = w["cv"], w["corpus"]
# EVERY SHAPE A TURN VIEW SHOWS BEYOND PLAIN WORDS, each on its own Turn.
owner, nadia, vera = (w["who"][a] for a in ("@brian", "@Nadia", "@Vera"))
shapes = cv.open_conversation("Shapes", about="every Turn shape")
elsewhere = cv.open_conversation("Shapes elsewhere", about="linked into")
for conversation in (shapes, elsewhere):
    for p in (owner, nadia, vera):
        cv.join(p, conversation)


def say(who, words, parts=None, **kw):
    return cv.say(shapes, who, parts or [{"type": "text", "text": words}], **kw)


def act(who, name, turn, **kw):
    return cv.record_act(actor=who, act=name, conversation=shapes, turn=turn, **kw)


edited = say(owner, "before the first edit")
ranged = anchors.create_anchor(cv, {"version": edited, "type": "text-range", "part": 0,
                                    "start": 0, "end": 6, "unit": "codepoint",
                                    "expected_excerpt": "before"}, by=owner)["anchor"]
versions.edit(cv, edited, by=owner, text="after the first edit", because="clearer")
versions.edit(cv, edited, by=owner, text="after the second edit")
deleted = say(owner, "to be deleted", addressed_to=[nadia])
versions.delete(cv, deleted, by=owner, because="not needed")
both = say(nadia, "edited and then deleted")
versions.edit(cv, both, by=nadia, text="its second words")
versions.delete(cv, both, by=owner)

topic = cv.open_topic(shapes, "Shapes filed", attributed_to=owner)
spare = cv.open_topic(shapes, "Shapes unfiled", attributed_to=owner)
far = cv.open_topic(elsewhere, "Filed elsewhere", attributed_to=owner)
filed = say(owner, "filed, unfiled and linked")
cv.assign_topic(filed, topic, attributed_to=owner)
cv.assign_topic(filed, spare, attributed_to=owner)
cv.end_filing(filed, spare, by=owner, because="wrong place")
cv.link_into(filed, elsewhere, by=owner)
cv.assign_topic(filed, far, attributed_to=owner)
unlinked = say(owner, "linked and then not")
cv.link_into(unlinked, elsewhere, by=nadia)
cv.unlink(unlinked, elsewhere, by=owner, because="not relevant")

request = say(owner, "please look into this", addressed_to=[nadia])
asked = cv.expect(request, of=nadia, kind="result", by=owner, because="a result is owed",
                  conversation=shapes)
act(owner, "authority-granted", request, caused_by=asked,
    detail={"operations": ["coordinate"], "source": "explicit"})
decision = say(nadia, "which of these do you want?", replies_to=request)
cv.expect(decision, of=owner, kind="decision", by=nadia, caused_by=asked,
          conversation=shapes, because="a choice is needed")
plain_request = say(owner, "and this, with no authority", addressed_to=[vera])
cv.expect(plain_request, of=vera, kind="result", by=owner, conversation=shapes)
plain_back = say(vera, "a question back", replies_to=plain_request)
cv.expect(plain_back, of=owner, kind="decision", by=vera, conversation=shapes)
done_request = say(owner, "work already claimed met", addressed_to=[nadia])
done = cv.expect(done_request, of=nadia, kind="result", by=owner, conversation=shapes)
act(owner, "authority-granted", done_request, caused_by=done,
    detail={"operations": ["coordinate"], "source": "explicit"})
done_ask = say(nadia, "asked under finished work", replies_to=done_request)
cv.expect(done_ask, of=owner, kind="decision", by=nadia, caused_by=done, conversation=shapes)
act(nadia, "expectation-met", done_ask, about=[done], caused_by=done)
answered = say(nadia, "a question that gets an answer")
cv.expect(answered, of=owner, kind="decision", by=nadia, conversation=shapes)
say(owner, "yes, do that", replies_to=answered)

def held_file(data, name):
    got = artifacts.hold(corpus, cv, data, act="result-returned-artifact", actor=nadia,
                         source="test:views", door="test", claimed_name=name,
                         claimed_media_type="text/plain")
    return got.get("admission") or got.get("id") or got.get("ref"), got["digest"]


held, _ = held_file(b"returned bytes", "out.txt")
lost, lost_digest = held_file(b"bytes then lost", "gone.txt")
held_store.path(corpus.root, lost_digest).unlink()
returned = say(nadia, "here is the result", replies_to=request)
act(nadia, "result-returned", returned, execution="exe-shapes", runtime="codex",
    detail={"returned_artifacts": [held, lost, "ent-000000000000"]})
returned_gone = say(nadia, "a result later deleted")
act(nadia, "result-returned", returned_gone, execution="exe-shapes", runtime="codex",
    detail={"returned_artifacts": [held]})
versions.delete(cv, returned_gone, by=owner)
recovered = say(nadia, "recovered reply")
act(owner, "result-recovered", recovered, execution="exe-lost", because="the waiter was gone",
    detail={"evidence": {"source": "runtime log"}, "returned_artifacts": [held]})
ending_only = say(nadia, "answered through respond, ending recovered")
act(owner, "result-recovered", ending_only, execution="exe-lost-2",
    detail={"response_owner": "respond"})

finding = say(nadia, "a finding")
found = cv.expect(finding, of=owner, kind="result", by=nadia, caused_by=asked,
                  conversation=shapes)
act(nadia, "work-discovered", finding, caused_by=asked, about=[found])
orphan = say(nadia, "a finding under nothing")
act(nadia, "work-discovered", orphan, about=[])

later = say(owner, "addressed later", addressed_to=[nadia])
cv.address_turn(later, vera, by=owner, because="you know this")
cv.observe(later, "delivery-failed", detail=f"{nadia}: no runtime")

anchored = say(owner, "a Turn people anchor into")
whole = anchors.create_anchor(cv, {"version": anchored, "type": "version"}, by=nadia)["anchor"]
first = anchors.react(cv, whole, {"token": "+1"}, by=nadia)
anchors.react(cv, whole, {"token": "+1"}, by=vera)
changed = anchors.react(cv, whole, {"token": "-1", "changes": first["reaction"]}, by=nadia)
versions.delete(cv, changed["reaction"], by=nadia)
cv.say(shapes, nadia, [{"type": "text", "text": "about all of it"},
                       {"type": "anchor", "ref": whole}], replies_to=anchored)
cv.say(shapes, vera, [{"type": "anchor", "ref": ranged},
                      {"type": "text", "text": "that word"}], replies_to=edited)
anchors.deep_dive(cv, whole, {"why": "inspect the anchored turn"}, by=owner)

files = say(owner, "", parts=[
    {"type": "text", "text": "see"},
    {"type": "image", "ref": "sha256:" + "0" * 64, "name": "x.png"},
    {"type": "file", "ref": held, "alt": "out.txt"},
    {"type": "file", "ref": lost},
    {"type": "file", "ref": edited},
    {"type": "file", "ref": 7},
    {"type": "turn", "ref": request},
    {"type": "conversation", "ref": elsewhere},
    {"type": "topic", "ref": topic},
])
versions.edit(cv, files, by=owner, text="see this")

cycle_a = say(owner, "one end of a cycle")
cycle_b = say(nadia, "the other end", replies_to=cycle_a)
corpus.write(body={}, attributed_to=owner,
             link={"from": cycle_a, "to": cycle_b, "relation": "replies-to"})

asked_then_edited = say(owner, "addressed, then edited", addressed_to=[nadia, vera])
versions.edit(cv, asked_then_edited, by=owner, text="addressed, edited")
for shown_there in (edited, deleted, request, decision, returned, files, anchored):
    cv.link_into(shown_there, elsewhere, by=owner)
named = {"edited": edited, "deleted": deleted, "both": both, "filed": filed,
         "unlinked": unlinked, "request": request, "decision": decision,
         "plain_back": plain_back, "done_ask": done_ask, "answered": answered,
         "returned": returned, "returned_gone": returned_gone, "recovered": recovered,
         "ending_only": ending_only, "finding": finding, "orphan": orphan, "later": later,
         "anchored": anchored, "files": files, "cycle_a": cycle_a, "cycle_b": cycle_b}

answers = {
    "conversation": cid,
    "turn": turn,
    "expectation": expectation,
    "active": w["cv"].active_execution_rows(),
    "raw_live": w["cv"].expectation_state(expectation)["live_execution"],
    "personas": _routes(st, "/api/personas", {}, {}, "GET"),
    "fields": _routes(st, f"/api/conversations/{cid}",
                      {"fields": ["name,about,participants,topics"]}, {}, "GET"),
    "intake": _routes(st, "/api/intake", {}, {}, "GET"),
    "intake_without_live": intake_without_live,
    "intake_expectation": intake_expectation,
    "turn_view": _routes(st, f"/api/turns/{turn}", {}, {}, "GET"),
    "turns": _routes(st, "/api/turns", {"ids": [turn]}, {}, "GET"),
    "thread": _routes(st, f"/api/conversations/{cid}/thread/{turn}", {}, {}, "GET"),
    "plain_thread_root": plain_root,
    "plain_thread": _routes(st, f"/api/conversations/{cid}/thread/{plain_root}", {}, {}, "GET"),
    "long_thread_root": long_root,
    "long_thread": _routes(st, f"/api/conversations/{cid}/thread/{long_root}", {}, {}, "GET"),
    "decisions": __import__("mentis.fluid", fromlist=["route"]).route(
        st, "/fluid/api/decisions", {"ids": [expectation]}),
    "form_expectation": form_expectation,
}
if form_expectation:
    answers["form_decisions"] = __import__("mentis.fluid", fromlist=["route"]).route(
        st, "/fluid/api/decisions", {"ids": [form_expectation]})
# Every Turn of every Conversation, as Python answers each door.
fluid = __import__("mentis.fluid", fromlist=["route"]).route
answers["every_turn"] = []
answers["every_thread"] = []
for conversation in cv.all_conversations():
    cid_ = conversation["id"]
    for item in cv.turns(cid_):
        tid = item["turn"]
        got = _routes(st, f"/api/turns/{tid}", {}, {}, "GET")
        answers["every_turn"].append({
            "id": tid,
            "answer": got,
            "raw": json.dumps(got),
            "post": fluid(st, "/fluid/api/decisions", {"post": [tid]}),
        })
        got = _routes(st, f"/api/conversations/{cid_}/thread/{tid}", {}, {}, "GET")
        if "error" not in got:
            answers["every_thread"].append({"conversation": cid_, "root": tid, "answer": got})
answers["every_linked"] = []
for conversation in cv.all_conversations():
    cid_ = conversation["id"]
    full = _routes(st, f"/api/conversations/{cid_}", {"batch": ["30"]}, {}, "GET")
    answers["every_linked"].append({
        "conversation": cid_,
        "linked": {"conversation": cid_, "linked": full["linked"],
                   "linked_total": full["linked_total"]},
        "awaiting": {"conversation": cid_, "awaiting": full["awaiting"]},
        "failures": {"conversation": cid_, "failures": full["failures"]},
    })
answers["every_whole"] = []
focus_of = {shapes: topic, elsewhere: far}
for conversation in cv.all_conversations():
    cid_ = conversation["id"]
    ids = [r["turn"] for r in cv.turns(cid_)]
    asks = [{}, {"batch": ["0"]}, {"batch": ["all"]}, {"batch": ["3"]}, {"batch": ["nine"]},
            {"batch": ["3"], "before": ["4"]}, {"batch": ["3"], "after": ["2"]},
            {"batch": ["4"], "around": ["5"]}, {"before": ["1"], "after": ["2"]},
            {"around": ["9999"]}]
    if ids:
        asks.append({"batch": ["2"], "around": [ids[len(ids) // 2]]})
    if cid_ in focus_of:
        asks += [{"topic": [focus_of[cid_]]}, {"topic": [focus_of[cid_]], "batch": ["1"]},
                 {"topic": [focus_of[cid_]], "around": ["1"]}]
    for query in asks:
        got = _routes(st, f"/api/conversations/{cid_}", query, {}, "GET")
        answers["every_whole"].append({"conversation": cid_,
                                       "query": {k: v[0] for k, v in query.items()},
                                       "answer": got, "raw": json.dumps(got)})
answers["shapes"] = named
answers["shapes_conversation"] = shapes
answers["batch_ids"] = list(named.values())
answers["batch"] = _routes(st, "/api/turns", {"ids": [",".join(named.values())]}, {}, "GET")
print(json.dumps(answers))
w["corpus"].close()
