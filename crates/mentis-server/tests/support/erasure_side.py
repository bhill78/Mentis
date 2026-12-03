"""Python's side of `tests/conversation_erasure.rs`: permanent deletion (`conversation.erasure`).

    python erasure_side.py seed <brain dir> [entangled]
    python erasure_side.py read <brain dir> <fluid path after /fluid/api/>
    python erasure_side.py command <brain dir> <delete|cleanup> <cid> <body json> <first id hex> <at>
    python erasure_side.py trash <brain dir> <cid> <by>
    python erasure_side.py delete <brain dir> <cid> <by>
    python erasure_side.py rows <brain dir>

`read` answers as `fluid.handle_get` does for these paths: (status, json.dumps(body)). `command`
runs `fluid.commands.delete_conversation` / `cleanup_conversation` with ids and time pinned and
the cleanup run in the request (`cleanup_later=False` is what the one-shot thread does at once).
"""

from __future__ import annotations

import json
import sys
import time
from types import SimpleNamespace

from mentis import artifacts, worker
from mentis.api import open_corpus
from mentis.conversation import erasure as ER
from mentis.conversation import posting, versions
from mentis.conversation.versions import Refused
from mentis.spine import seam


def text(s):
    return [{"type": "text", "text": s}]


def _post_file(cv, corpus, cid, me, data, name, words="with a file"):
    st = artifacts.stage(corpus.root, data, "text/plain")
    out, _ = posting.post(cv, corpus, cid, {"author": me, "parts": [
        {"type": "text", "text": words},
        {"type": "file", "ref": st["staged"], "alt": name,
         "media_type": "text/plain"}]}, written_by=lambda: None)
    post = out.get("turn") or out.get("id")
    body = corpus.read([post])[0]["body"]
    adm = [p["ref"] for p in body["parts"] if p.get("type") == "file"][0]
    return post, adm, st["digest"]


def _world(root):
    corpus = open_corpus(root)
    surface = worker.Surface(root, corpus=corpus)
    return corpus, surface.cv


def seed(root, entangled=None):
    corpus, cv = _world(root)
    me = cv.create_participant("@brian", about="the owner")
    vera = cv.create_participant("@Vera", about="an agent")
    nadia = cv.create_participant("@Nadia", about="an agent")
    c = cv.open_conversation("SEEDNAME-q7Zr2", attributed_to=me)
    cv.join(me, c, attributed_to=me)
    cv.rename_conversation(c, "SEEDRENAMED-k3Lw9", by=me)
    p1 = cv.say(c, me, text("SEEDPOST-a1Bx4 the first post"))
    p2 = cv.say(c, me, text("SEEDREPLY-c9Dy5 a reply"), replies_to=p1)
    p3 = cv.say(c, me, text("to be edited"))
    versions.edit(cv, p3, by=me, text="SEEDEDITED-e2Fz6 edited words")
    t = cv.open_topic(c, "SEEDTOPIC-g4Hv7", attributed_to=me)
    cv.assign_topic(p1, t)
    fx, adm_x, dig_x = _post_file(cv, corpus, c, me, b"SEEDBYTES-m8Np0 exclusive",
                                  "SEEDFILENAME-i6Ju8-x.txt")
    fs, adm_s, _ = _post_file(cv, corpus, c, me, b"shared admission", "shared.txt")
    _post_file(cv, corpus, c, me, b"same bytes twice", "same-bytes.txt")
    _, adm_r, _ = _post_file(cv, corpus, c, me, b"cited by a note", "cited.txt")
    _, adm_a, _ = _post_file(cv, corpus, c, me, b"also an avatar", "avatar.png")
    other = cv.open_conversation("Elsewhere", attributed_to=me)
    away = cv.say(other, me, text("placed into it"))
    cv.link_into(away, c, by=me)
    cv.say(other, me, [{"type": "text", "text": "same admission"},
                       {"type": "file", "ref": adm_s}])
    _post_file(cv, corpus, other, me, b"same bytes twice", "same-bytes-elsewhere.txt")
    note = corpus.create_and_establish(
        kind="note", body={"text": "a note citing a file"}, attributed_to=me)
    corpus.write(body={"cite": None}, attributed_to=me,
                 link={"from": note, "to": adm_r, "relation": "extracted-from"})
    corpus.write(body={"reason": "chosen as this Participant's picture"},
                 attributed_to=me, link={"from": vera, "to": adm_a,
                                         "relation": "pictured-by"})
    lesson = corpus.create_and_establish(
        kind="lesson", body={"text": "  lesson kept from the first post  "}, attributed_to=me)
    corpus.write(body={"cite": None}, attributed_to=me,
                 link={"from": lesson, "to": p1, "relation": "extracted-from"})
    rule = corpus.create_and_establish(
        kind="rule", body={"text": "régle " + "x" * 200}, attributed_to=me)
    corpus.write(body={"cite": None}, attributed_to=me,
                 link={"from": rule, "to": p1, "relation": "extracted-from"})
    outcome = corpus.create_and_establish(
        kind="outcome", body={"text": "outcome kept", "result": "met"}, attributed_to=me)
    corpus.write(body={}, attributed_to=me,
                 link={"from": outcome, "to": p2, "relation": "outcome-of"})
    corpus._store.append_delivery({
        "id": "dlv-" + "1" * 12, "execution": "exe-" + "2" * 12,
        "conversation": c, "participant": nadia,
        "runtime": "claude", "mechanism": "stub", "at": 1_900_000_000.0,
        "material": {"text": "SEEDMATERIAL-o1Pq2 delivered"},
        "behavioural_sources": [], "operation_ok": True})
    cv.record_act(actor=nadia, act="turn-said", conversation=c, turn=p2, about=[p2],
                  detail={"said": "SEEDDETAIL-s3Rt4 in an act"})
    said_there = None
    if entangled:
        # a post of the one to be deleted, placed into a live Conversation and replied to there
        cv.link_into(p2, other, by=me)
        said_there = cv.say(other, me, text("a reply to a placed post"), replies_to=p2)
    cv.change_conversation_state(c, "trash", by=me)
    # a second Conversation, deleted here, for its tombstone; and an active one
    gone = cv.open_conversation("GONE-w2", attributed_to=me)
    g1 = cv.say(gone, me, text("GONEPOST-z1 a post"))
    kept = corpus.create_and_establish(
        kind="lesson", body={"text": "kept from gone"}, attributed_to=me)
    corpus.write(body={"cite": None}, attributed_to=me,
                 link={"from": kept, "to": g1, "relation": "extracted-from"})
    cv.change_conversation_state(gone, "trash", by=me)
    ER.delete(cv, gone, by=me, token=ER.impact(cv, gone)["token"])
    active = cv.open_conversation("Still here", attributed_to=me)
    cv.say(active, me, text("an active post"))
    empty = cv.open_conversation("Nothing in it", attributed_to=me)
    cv.change_conversation_state(empty, "trash", by=me)
    worked, busy = _worked(cv, me, nadia)
    corpus.close()
    print(json.dumps({"owner": me, "vera": vera, "c": c, "other": other, "gone": gone,
                      "active": active, "empty": empty, "p1": p1, "adm_x": adm_x,
                      "dig_x": dig_x, "lesson": lesson, "worked": worked, "busy": busy,
                      "p2": p2, "away": away, "t": t, "rule": rule, "outcome": outcome,
                      "g1": g1, "nadia": nadia, "said_there": said_there}))


def _worked(cv, me, coach):
    """Two Conversations in Trash with work recorded in them (Trash's work check walks it): in
    `worked` the work is settled (a request, its run started and ended, answered); in `busy` it
    was settled when it was trashed, and then a child of it, asked of the owner, was recorded in
    another Conversation -- the walk follows work by cause wherever it lives (W1: waiting)."""
    def conv(name):
        c = cv.open_conversation(name, attributed_to=me)
        for p in (me, coach):
            cv.join(p, c, attributed_to=me)
        return c

    def settled(c, words):
        t = cv.say(c, me, text(words), addressed_to=[coach])
        e = cv.expect(t, of=coach, kind="result", by=me)
        run = cv.record_act(actor=coach, act="execution-started", conversation=c,
                            execution=f"E-{e}", runtime="claude", caused_by=e)
        cv.record_act(actor=coach, act="result-returned", conversation=c, execution=f"E-{e}",
                      runtime="claude", caused_by=run,
                      detail={"terminal": "reported_done", "said": "WORKDETAIL-u5 done"})
        cv.say(c, coach, text("WORKREPLY-v6 done"), replies_to=t)
        return e

    worked = conv("Worked in")
    settled(worked, "WORKASK-t4 please")
    cv.change_conversation_state(worked, "trash", by=me)
    busy = conv("Busy after Trash")
    parent = settled(busy, "BUSYASK-x7 please")
    cv.change_conversation_state(busy, "trash", by=me)
    away = conv("Away")
    ct = cv.say(away, coach, text("a question under it"), addressed_to=[me])
    cv.expect(ct, of=me, kind="result", by=coach, caused_by=parent,
              detail={"returns_to": coach})
    return worked, busy


def delete(root, cid, by):
    """The owner's permanent deletion, its physical cleanup run at once."""
    corpus, cv = _world(root)
    ER._cleanup_soon = lambda cv, cid, by: ER.cleanup(cv, cid, by=by)  # noqa: E731
    ER.delete(cv, cid, by=by, token=ER.impact(cv, cid)["token"])
    corpus.close()


def read(root, path):
    from mentis import fluid
    from mentis.fluid import read as _read
    corpus, cv = _world(root)
    st = SimpleNamespace(corpus=corpus, cv=cv)
    try:
        status, body = 200, fluid.route(st, fluid.PREFIX + path, {})
    except Refused as exc:
        status = 409 if exc.refusal.get("code") == "not-in-trash" else 422
        body = {**exc.refusal, "refused": True}
    except _read.NotFound:
        status, body = 404, {"error": "no such Fluid surface", "path": fluid.PREFIX + path}
    corpus.close()
    print(json.dumps({"status": status, "body": json.dumps(body)}))


def _pin(first, at):
    """Ids `<prefix>-<12 hex>` counted up from `first`, the deletion act's `uuid4` among them,
    and the clock stopped at `at`: as the native side is given them."""
    n = [int(first, 16)]

    def hexed():
        got = f"{n[0]:012x}"
        n[0] += 1
        return got
    seam._new_id = lambda prefix: f"{prefix}-{hexed()}"  # noqa: E731
    ER.uuid = SimpleNamespace(uuid4=lambda: SimpleNamespace(hex=hexed()))
    seam._now = lambda: at  # noqa: E731
    time.time = lambda: at  # noqa: E731


def command(root, verb, cid, body, first, at):
    from mentis.fluid import commands
    corpus, cv = _world(root)
    st = SimpleNamespace(corpus=corpus, cv=cv, agents=None)
    _pin(first, float(at))
    ER._cleanup_soon = lambda cv, cid, by: (ER.cleanup(cv, cid, by=by),  # noqa: E731
                                            ER.retry_pending(cv, by=by, besides={cid}))
    fn = commands.delete_conversation if verb == "delete" else commands.cleanup_conversation
    status, out, _ = fn(st, cid, json.loads(body))
    corpus.close()
    print(json.dumps({"status": status, "body": json.dumps(out)}))


def trash(root, cid, by):
    corpus, cv = _world(root)
    cv.change_conversation_state(cid, "trash", by=by)
    corpus.close()


if __name__ == "__main__":
    what = sys.argv[1]
    if what == "seed":
        seed(*sys.argv[2:4])
    elif what == "read":
        read(sys.argv[2], sys.argv[3])
    elif what == "command":
        command(*sys.argv[2:8])
    elif what == "delete":
        delete(*sys.argv[2:5])
    elif what == "trash":
        trash(*sys.argv[2:5])
