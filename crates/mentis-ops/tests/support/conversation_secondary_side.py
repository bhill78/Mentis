"""The M5 window's world (`conversation_window_side.py`), with what a post's secondary fields say, and
Python's answers for every Turn of it.

The window's side script builds the web fixture and its Conversations A, B and C; this opens that
Brain again and adds a Conversation of what the window's world has none of: a later addressing,
a failed delivery's observation, an ask nobody carries (`assignment-unresolved`), one a run
carries live, one answered by a reply that was then edited, what a run returned (held, missing and
unknown), a decision form on an agent's post, and an addressed reply.

Printed: for every Turn of every Conversation, `_turn_view`'s `addressees`, `expectations` and
`returned_with`; Python's `GET /api/turns?ids=&fields=` for some of them; and the live rows the
overlay is made of.
"""
import contextlib
import io
import json
import pathlib
import runpy
import sys
from types import SimpleNamespace

import mentis.api as api
from mentis import artifacts
from mentis.conversation import versions
from mentis.web import _routes, _turn_view

FIELDS = ["addressees", "expectations", "returned_with"]

root, H, N = sys.argv[1], sys.argv[2], sys.argv[3]
window_side = pathlib.Path(__file__).with_name("conversation_window_side.py")
argv, sys.argv = sys.argv, [str(window_side), root, H, N]
with contextlib.redirect_stdout(io.StringIO()) as said:
    runpy.run_path(str(window_side), run_name="__main__")
sys.argv = argv
window = json.loads(said.getvalue())

corpus = api.open_corpus(root, access="write")
brain = api.brain(corpus)
cv = brain.conversations
st = SimpleNamespace(corpus=corpus, cv=cv, brain=brain)
owner, nadia, vera = (cv.resolve_participant(a) for a in ("@brian", "@Nadia", "@Vera"))


def text(words):
    return [{"type": "text", "text": words}]


c = cv.open_conversation("Secondary", about="what a post shows beyond its words")
for p in (owner, nadia, vera):
    cv.join(p, c)
asked = cv.say(c, owner, text("please look at this"), addressed_to=[nadia])
e1 = cv.expect(asked, of=nadia, kind="result", by=owner, because="the plan")
# Addressed later, twice to Vera and once with nobody named; and a failed delivery to Vera.
cv.record_act(actor=owner, act="turn-addressed", conversation=c, turn=asked, about=[vera],
              because="bring Vera in")
cv.record_act(actor=nadia, act="turn-addressed", conversation=c, turn=asked, about=[vera],
              because="again")
cv.record_act(actor=owner, act="turn-addressed", conversation=c, turn=asked, about=[])
cv.observe(asked, "delivery-failed", detail=f"{vera}: unreachable")
cv.observe(asked, "something-else", detail="not a failure")
answer = cv.say(c, nadia, text("first answer"), replies_to=asked)
versions.edit(cv, answer, by=nadia, text="the corrected answer")
cv.say(c, vera, text("Vera replies too"), replies_to=asked, addressed_to=[owner])

nobody = cv.say(c, owner, text("somebody, please"))
e2 = cv.record_act(actor=owner, act="expectation-recorded", conversation=c, turn=nobody,
                   detail={"expects": "result"})
cv.record_act(actor=owner, act="assignment-unresolved", conversation=c, turn=nobody,
              caused_by=e2, because="nobody designated")

running = cv.say(c, owner, text("run this"), addressed_to=[vera])
e3 = cv.expect(running, of=vera, kind="result", by=owner)
cv.begin_execution(participant=vera, conversation=c, for_expectation=e3, runtime="codex")

held = artifacts.hold(corpus, cv, b"returned bytes", act="result-returned-artifact", actor=nadia,
                      source="test:secondary", door="test", claimed_name="out.txt",
                      claimed_media_type="text/plain")
held_id = held.get("admission") or held.get("id") or held.get("ref")
gone = artifacts.hold(corpus, cv, b"bytes then lost", act="result-returned-artifact", actor=nadia,
                      source="test:secondary", door="test", claimed_name="lost.txt")
gone_id = gone.get("admission") or gone.get("id") or gone.get("ref")
lost = pathlib.Path(root, "artifacts", "sha256", gone["digest"][:2], gone["digest"])
lost.unlink()
returned = cv.say(c, nadia, text("here is the result"), replies_to=running)
cv.record_act(actor=nadia, act="result-returned", conversation=c, turn=returned,
              execution="exe-ret", runtime="codex",
              detail={"returned_artifacts": [held_id, gone_id, "ent-nothing-here"]})

# A decision form on an agent's post: whether its questions continue the work is asked of each.
on = cv.say(c, nadia, text("two decisions, please"))
parent = cv.expect(on, of=nadia, kind="request", by=owner, because="the work", conversation=c)
form = cv.record_act(actor=nadia, act="decision-form", conversation=c, turn=on,
                     because="decisions only the owner can make", caused_by=parent,
                     detail={"questions": 1, "on": on})
cv.expect(on, of=owner, kind="decision", by=nadia, caused_by=parent, conversation=c,
          detail={"options": ["a", "b"], "form": form, "index": 0, "question": "Which?"})

# The same features on each of 64 posts, for the statements as the ids asked grow.
many = cv.open_conversation("Many", about="the same features, 64 times")
for p in (owner, nadia, vera):
    cv.join(p, many)
many_roots = []
for i in range(64):
    t = cv.say(many, owner, text(f"ask {i}"), addressed_to=[nadia])
    many_roots.append(t)
    cv.expect(t, of=nadia, kind="result", by=owner)
    if i % 2:
        cv.say(many, nadia, text(f"answer {i}"), replies_to=t)
    if i % 3 == 0:
        cv.record_act(actor=owner, act="turn-addressed", conversation=many, turn=t, about=[vera],
                      because="more")
        cv.observe(t, "delivery-failed", detail=f"{vera}: unreachable")
    if i % 4 == 0:
        cv.record_act(actor=nadia, act="result-returned", conversation=many, turn=t,
                      execution=f"exe-m{i}", detail={"returned_artifacts": [held_id]})

out = {"window": {k: window[k] for k in ("a", "b", "c")}, "secondary": c, "turns": {},
       "many": many, "many_roots": many_roots,
       "conversations": {}, "fields_form": None,
       "active": cv.active_execution_rows(),
       "cases": {"asked": asked, "nobody": nobody, "running": running, "returned": returned,
                 "on": on}}
for conversation in cv.all_conversations():
    cid = conversation["id"]
    ids = []
    for row in cv.turns(cid):
        tid = row["turn"]
        ids.append(tid)
        if tid in out["turns"]:
            continue
        try:
            view = _turn_view(st, versions.presented(corpus, corpus.read([tid])[0]))
            out["turns"][tid] = {k: view[k] for k in FIELDS}
        except Exception as exc:                                  # noqa: BLE001
            out["turns"][tid] = {"error": f"{type(exc).__name__}: {exc}"}
    out["conversations"][cid] = ids
mine = out["conversations"][c]
out["fields_form"] = _routes(st, "/api/turns", {"ids": [",".join(mine)],
                                                "fields": [",".join(FIELDS)]}, {}, "GET")
print(json.dumps(out))
corpus.close()
