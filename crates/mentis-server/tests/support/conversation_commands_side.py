"""Python's side of `tests/conversation_commands.rs`: the owner's Conversation commands.

    python conversation_commands_side.py seed <brain dir>               prints the ids it made
    python conversation_commands_side.py run <brain dir> <steps.json>   one answer per step

`run` is each door itself: Fluid's (`mentis.fluid.commands.open_conversation`,
`rename_conversation`, `conversation_state`, answered as `fluid.route` answers them) and
production's (`web._routes`, `POST /api/conversations` and `/api/conversations/<id>/topics`),
with ids and the clock pinned from the step. `provisional_name` reads the pinned clock, as the
Rust door reads its `now`. A Fluid answer's `cursor` and `projection` are the front's, read after
the commit; they are left out here and checked over HTTP.
"""

from __future__ import annotations

import datetime as _dt
import json
import sys
from types import SimpleNamespace

import mentis.conversation as conversation_module
import mentis.operational.detached as detached_module
from mentis import web
from mentis.api import conversations, open_corpus
from mentis.conversation.erasure import ConversationNotWritable
from mentis.fluid import commands
from mentis.spine import seam


def seed(root):
    # A pinned clock a little before the steps' (`T0` in the test), so a detached operation armed
    # here is still before its deadline when a step asks.
    clock = [1_900_000_000.0]

    def tick():
        clock[0] += 0.01
        return clock[0]

    seam._now = tick
    corpus = open_corpus(root)
    cv = conversations(corpus)
    owner = cv.create_participant("@brian", about="the owner")
    coach = cv.create_participant("@coach")
    c1 = cv.open_conversation("Work", attributed_to=owner)
    cv.join(owner, c1, attributed_to=owner)
    c2 = cv.open_conversation("Second", attributed_to=owner)
    archived = cv.open_conversation("Shelved", attributed_to=owner)
    cv.change_conversation_state(archived, "archive", by=owner)
    binned = cv.open_conversation("Binned", attributed_to=owner)
    cv.change_conversation_state(binned, "trash", by=owner)
    old = cv.open_conversation("Old name", attributed_to=owner)
    version = cv.rename_conversation(old, "New name", by=owner)["version"]
    busy = _busy(cv, owner, coach)
    renamed = cv.create_participant("@Grace")
    cv.rename_participant(renamed, "@Hopper", by=owner)
    later = [x["link"]["from"] for x in corpus.links(
        relation=corpus.superseding_relation(), to=renamed)][0]
    posts = _posts(cv, owner, c1, c2)
    corpus.close()
    print(json.dumps({"owner": owner, "coach": coach, "c1": c1, "c2": c2,
                      "archived": archived, "binned": binned, "old": old,
                      "version": version, "busy": busy, "grace_later": later,
                      "posts": posts}))


def _posts(cv, owner, c1, c2):
    """Posts for members and group: written in c1 and c2, one linked into c1 and filed under a
    Topic there, one in a Conversation in Trash, one deleted, and an edited one's later version."""
    from mentis.conversation import text, versions
    out = {}
    for name, home in (("p1", c1), ("p2", c1), ("q1", c2), ("q2", c2), ("q3", c2),
                       ("filed", c2), ("gone", c2), ("edited", c2)):
        out[name] = cv.say(home, owner, [text(f"post {name}")])
    cv.link_into(out["filed"], c1, by=owner)
    topic = cv.open_topic(c1, "Linked here", attributed_to=owner)
    cv.assign_topic(out["filed"], topic, attributed_to=owner)
    other = cv.open_topic(c1, "Also here", attributed_to=owner)
    cv.assign_topic(out["filed"], other, attributed_to=owner)
    out["topic"] = topic
    bin2 = cv.open_conversation("Binned later", attributed_to=owner)
    out["binned_post"] = cv.say(bin2, owner, [text("in the bin")])
    cv.change_conversation_state(bin2, "trash", by=owner)
    versions.delete(cv, out["gone"], by=owner)
    out["later_version"] = versions.edit(cv, out["edited"], by=owner, text="edited")["version"]
    return out


def _busy(cv, owner, coach):
    """One Conversation per way work can be in flight (`Conversations._flight`), and some whose
    work is settled: name -> Conversation."""
    from mentis.conversation import text
    out = {}

    def conv(name):
        c = cv.open_conversation(f"Busy {name}", attributed_to=owner)
        for p in (owner, coach):
            cv.join(p, c, attributed_to=owner)
        out[name] = c
        return c

    def ask(c, of=coach, by=owner, kind="result", caused_by=None, said_by=None, detail=None):
        t = cv.say(c, said_by or by, [text("please")], addressed_to=[of])
        return t, cv.expect(t, of=of, kind=kind, by=by, caused_by=caused_by, detail=detail)

    def start(c, exp, who=coach, exe=None):
        return cv.record_act(actor=who, act="execution-started", conversation=c,
                             execution=exe or f"E-{exp}", runtime="claude", caused_by=exp)

    def end(c, run, exp, who=coach, act="result-returned", exe=None):
        return cv.record_act(actor=who, act=act, conversation=c, execution=exe or f"E-{exp}",
                             runtime="claude", caused_by=run,
                             detail={"terminal": "reported_done"})

    # R2: a run started, no end.
    c = conv("running")
    _, e = ask(c)
    start(c, e)
    # settled: a run started and ended, answered.
    c = conv("settled")
    t, e = ask(c)
    end(c, start(c, e), e)
    cv.say(c, coach, [text("done")], replies_to=t)
    # an ended run, nothing answered: nothing in flight either.
    c = conv("ended")
    _, e = ask(c)
    end(c, start(c, e), e, act="delivery-failed")
    # W1: the owner carries it, unanswered; and answered.
    c = conv("owner")
    ask(c, of=owner, by=coach, said_by=coach)
    c = conv("owner_answered")
    t, e = ask(c, of=owner, by=coach, said_by=coach)
    cv.say(c, owner, [text("here you are")], replies_to=t)
    # R4: a delegated child not started; given up by recovery; recovered.
    for name, mark in (("delegated", None), ("not_recovered", "delegation-not-recovered"),
                       ("recovered", "delegation-recovered")):
        c = conv(name)
        t, parent = ask(c)
        end(c, start(c, parent), parent)
        ct, child = ask(c, of=owner, by=coach, said_by=coach, caused_by=parent,
                        detail={"returns_to": coach})
        cv.record_act(actor=coach, act="work-delegated", conversation=c, turn=ct,
                      caused_by=parent, about=[child], detail={"participant": owner})
        if mark:
            cv.record_act(actor=owner, act=mark, conversation=c, caused_by=child,
                          about=[child], detail={"reason": "too old"})
    # P1: a decision asked of somebody other than the owner, under ended work; and of the owner.
    for name, of in (("decision", coach), ("decision_owner", owner)):
        c = conv(name)
        _, parent = ask(c)
        end(c, start(c, parent), parent)
        ask(c, of=of, by=coach, said_by=coach, kind="decision", caused_by=parent)
    # R5: resumed after its run ended, no run since.
    c = conv("resumed")
    _, e = ask(c)
    end(c, start(c, e), e)
    cv.record_act(actor=owner, act="work-resumed", conversation=c, caused_by=e)
    # R3: a continuation recorded by the same requester, not started.
    c = conv("continued")
    _, parent = ask(c)
    end(c, start(c, parent), parent)
    _, cont = ask(c, caused_by=parent)
    cv.grant_authority(cont, ["open_topic"], by=owner, source="continued",
                       because="go on", origin=parent)
    # P2: a detached operation armed under the work, no report.
    c = conv("detached")
    _, e = ask(c)
    run = start(c, e)
    end(c, run, e)
    cv.record_act(actor=coach, act="detached-armed", conversation=c, caused_by=e,
                  detail={"what": "a long build", "result_location": "build.log", "pid": 4242})
    # several at once: a running run, an owner question and a pending decision.
    c = conv("several")
    _, e = ask(c)
    start(c, e)
    ask(c, of=owner, by=coach, said_by=coach)
    _, p2 = ask(c)
    end(c, start(c, p2), p2)
    ask(c, of=coach, by=coach, said_by=coach, kind="decision", caused_by=p2)
    return out


def _fluid(st, path, body):
    rest = path[len("/fluid/api/conversations"):].strip("/")
    writer = lambda: "unattributed-local-request"  # noqa: E731
    if not rest:
        return commands.open_conversation(st, body, written_by=writer)
    if rest == "group":
        return commands.group(st, body, written_by=writer)
    cid, verb = rest.split("/")
    if verb == "members":
        return commands.members(st, cid, body, written_by=writer)
    if verb == "name":
        return commands.rename_conversation(st, cid, body, written_by=writer)
    return commands.conversation_state(st, cid, verb, body)


def run(root, steps_file):
    with open(steps_file, encoding="utf-8") as fh:
        steps = json.load(fh)
    corpus = open_corpus(root)
    cv = conversations(corpus)
    st = SimpleNamespace(cv=cv, corpus=corpus, brain=None, path=root, agents=None)
    out = []
    for s in steps:
        ids = list(s["ids"])
        seam._new_id = lambda prefix, ids=ids: ids.pop(0)
        seam._now = lambda at=s["at"]: at
        detached_module.time = SimpleNamespace(time=lambda at=s["at"]: at)
        conversation_module.provisional_name = lambda at=None, now=s["at"]: (
            "Unnamed " + _dt.datetime.fromtimestamp(now, _dt.timezone.utc)
            .strftime("%Y-%m-%dT%H:%M:%SZ"))
        path = s["path"]
        try:
            if path.startswith("/fluid/"):
                status, answer, _later = _fluid(st, path, s["body"])
                if status < 300:
                    answer = {k: v for k, v in answer.items()
                              if k not in ("cursor", "projection", "posts")}
            else:
                status, answer = 200, web._routes(st, path, {}, s["body"], "POST")
        except ConversationNotWritable as exc:
            body = {**exc.refusal, "refused": True}
            if not path.startswith("/fluid/"):
                body["kind"] = "ConversationNotWritable"
            out.append({"status": 409, "body": body})
            continue
        except Exception as exc:  # noqa: BLE001
            out.append({"status": 400, "body": {"error": str(exc),
                                                "kind": type(exc).__name__}})
            continue
        out.append({"status": status, "body": answer})
    print(json.dumps(out))
    corpus.close()


def grow(root, count):
    """`count` unrelated requests in Conversations of their own, each with a run started and
    ended: history Trash's walk must not read."""
    corpus = open_corpus(root)
    cv = conversations(corpus)
    from mentis.conversation import text
    owner = cv.create_participant("@grower", about="unrelated")
    helper = cv.create_participant("@helper")
    count = int(count)
    for at in range(max(1, count // 20)):
        home = cv.open_conversation(f"Unrelated {at}", attributed_to=owner)
        for number in range(20):
            t = cv.say(home, owner, [text(f"unrelated {at} {number}")], addressed_to=[helper])
            e = cv.expect(t, of=helper, kind="result", by=owner)
            run = cv.record_act(actor=helper, act="execution-started", conversation=home,
                                execution=f"U-{e}", runtime="claude", caused_by=e)
            cv.record_act(actor=helper, act="result-returned", conversation=home,
                          execution=f"U-{e}", runtime="claude", caused_by=run,
                          detail={"terminal": "reported_done"})
    corpus.close()
    print(json.dumps({"requests": count}))


if __name__ == "__main__":
    {"grow": lambda: grow(sys.argv[2], sys.argv[3]),
     "seed": lambda: seed(sys.argv[2]),
     "run": lambda: run(sys.argv[2], sys.argv[3])}[sys.argv[1]]()
