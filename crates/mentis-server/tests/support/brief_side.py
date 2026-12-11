"""Python's side of `tests/brief_parity.rs`: what `Surface.brief` answers at the worker door.

    python brief_side.py seed <brain dir>        # seed, ask, print
    python brief_side.py real <brain dir> [n]    # ask a real Brain's busiest Conversations, read only

`seed` takes the Brain `compose_side.py` seeds (every shape of governing material the composer
reads) and adds work in every state a brief lists: delegation trees, open and failed runs, answered
and met work, decisions, forms of follow-up permission, a session's request with its Workflow,
taken-up work, a declared repository and a request replying to a post. Both then print one JSON
object, `{"asks": [{args, grant, answer}]}`: for each ask the arguments, the grant it was made
under and the door's answer as Python serialises it, with the context cache's observation
normalised (this composes every brief from the record). Nothing is written after the asks are
answered, so the Brain the Rust side opens is the one Python answered from.
"""

from __future__ import annotations

import io
import json
import os
import sys
from contextlib import redirect_stdout

HERE = os.path.dirname(os.path.abspath(__file__))
OPS = os.path.join(HERE, "..", "..", "..", "mentis-ops", "tests", "support")


def _text(words):
    return [{"type": "text", "text": words}]


def compose_seed(root):
    source = open(os.path.join(OPS, "compose_side.py"), encoding="utf-8").read()
    source = source.replace("\nseed(sys.argv[1])\n", "\n")
    scope = {"__name__": "compose_side", "__file__": os.path.join(OPS, "compose_side.py")}
    exec(compile(source, "compose_side.py", "exec"), scope)
    out = io.StringIO()
    with redirect_stdout(out):
        scope["seed"](root)


def work_seed(root):
    from mentis.api import brain, open_corpus
    corpus = open_corpus(root)
    cv = brain(corpus).conversations
    people = {cv.alias(p["id"]).lstrip("@"): p["id"] for p in cv.all_participants()}
    owner, agent, helper = people["brian"], people["Ada"], people["Zed"]

    def entries(kind):
        return [e["id"] for e in corpus.entries_of_kind(kind)
                if corpus.stands(e["id"])["stands"]]

    flows = {(corpus.read([i])[0].get("body") or {}).get("name"): i
             for i in entries("workflow")}
    personas = {(corpus.read([i])[0].get("body") or {}).get("name"): i
                for i in entries("persona")}
    flow = flows["Mentis release"]
    builder = personas["Builder"]
    home = cv.open_conversation("Work — in every state", about="Where work stands.",
                                attributed_to=owner)
    for p in (owner, agent, helper):
        cv.join(p, home, attributed_to=owner)

    def post(words, by=owner, **more):
        return cv.say(home, by, _text(words), written_by=by, **more)

    def ask(words, of=agent, by=owner, kind="result", **more):
        return cv.expect(post(words, by=by), of=of, kind=kind, by=by, conversation=home, **more)

    def act(actor, what, on, **more):
        cv.record_act(actor=actor, act=what, caused_by=on, conversation=home, **more)

    plain = ask("Prepare the release notes for this change.")
    worn = ask("Build it as the Builder.", detail={"persona": builder, "workflow": flow,
                                                   "follow_up": "unrestricted"})
    deep = ask("Coordinate the delegated work.", detail={"follow_up": {"depth": 2}})
    act(agent, "execution-started", deep, execution="exe-deep",
        detail={"persona": builder, "runtime": "claude"})
    child_post = post("Do the child part.", by=agent)
    child = cv.expect(child_post, of=helper, kind="result", by=agent, caused_by=deep,
                      conversation=home)
    act(agent, "work-delegated", deep, about=[child], turn=child_post,
        detail={"participant": helper})
    grand_post = post("And the grandchild.", by=helper)
    grand = cv.expect(grand_post, of=owner, kind="result", by=helper, caused_by=child,
                      conversation=home)
    act(helper, "work-delegated", child, about=[grand], turn=grand_post,
        detail={"participant": owner})
    running = ask("A run is open on this one.")
    act(agent, "execution-started", running, execution="exe-open",
        detail={"runtime": "codex"})
    # the helper ran twice: only the later run says what it wore
    act(helper, "execution-started", running, execution="exe-helper-1",
        detail={"persona": "Superseded", "runtime": "claude"})
    act(helper, "execution-started", running, execution="exe-helper-2",
        detail={"persona": builder, "runtime": "claude"})
    failed = ask("Retry the failed work.")
    act(agent, "delivery-failed", failed, because="no runtime",
        detail={"before_execution_started": True})
    answered = ask("Answer me.")
    reply = post("The first round is ready.", by=agent, replies_to=cv._act(answered)["turn"])
    act(agent, "turn-said", answered, turn=reply, detail={"answers_request": answered})
    again = post("Good; continue with the second round.", replies_to=reply)
    continuation = cv.expect(again, of=agent, kind="result", by=owner, conversation=home)
    met = ask("Already completed work.")
    act(agent, "expectation-met", met, detail={})
    withdrawn = ask("Withdrawn work.")
    act(owner, "expectation-withdrawn", withdrawn, because="never mind", detail={})
    decision = cv.expect(post("Which colour?", by=agent), of=owner, kind="decision", by=agent,
                         caused_by=plain, conversation=home,
                         detail={"question": "Which colour?"})
    session = ask("A session's own request.", of=helper, by=helper,
                  detail={"manual_session": True, "governed": [flow],
                          "repository": {"path": "C:\\Work\\oatmeal"}})
    act(helper, "expectation-assigned", session, about=[helper],
        detail={"governed": [flow, flows[next(n for n in sorted(flows) if n != "Mentis release")]]})
    taken = ask("Side work a session took up.", of=helper, by=agent,
                detail={"workflow": flow})
    act(helper, "expectation-assigned", taken, about=[helper],
        detail={"taken_up": True, "picked_up_under": session, "governed": [flow],
                "repository": "C:/Work/Mentis-workspace/x"})
    long = [ask(f"Outstanding item number {n}: " + "word " * 30) for n in range(30)]
    elsewhere = cv.open_conversation("Nobody's work", attributed_to=owner)
    cv.join(owner, elsewhere, attributed_to=owner)
    # Taking part without a `participates-in` link (`artifacts.taking_part`): one only posted, one
    # only addressed, and one whose only post (addressing a fourth) was deleted -- neither listed.
    from mentis.conversation import versions
    shared = cv.open_conversation("Taking part", attributed_to=owner)
    cv.join(owner, shared, attributed_to=owner)
    poster, named, gone, away = (cv.resolve_participant(f"@tp-{n}", about=n)
                                 for n in ("poster", "named", "gone", "away"))
    cv.say(shared, poster, _text("Posted without joining."), written_by=poster)
    cv.say(shared, owner, _text("For you."), written_by=owner, addressed_to=[named])
    lost = cv.say(shared, gone, _text("Said, then deleted."), written_by=gone,
                  addressed_to=[away])
    versions.delete(cv, lost, by=owner, because="withdrawn")
    corpus.close()
    return dict(owner=owner, agent=agent, helper=helper, home=home, builder=builder, flow=flow,
                requests=[plain, worn, deep, child, grand, running, failed, answered,
                          continuation, met, withdrawn, decision, session, taken, long[0]])


def seeded_asks(root, made):
    from mentis.api import brain, open_corpus
    corpus = open_corpus(root, access="read")
    cv = brain(corpus).conversations
    people = {cv.alias(p["id"]).lstrip("@"): p["id"] for p in cv.all_participants()}
    owner, agent, helper = people["brian"], people["Ada"], people["Zed"]
    conversations = [e["id"] for e in corpus.entries_of_kind("conversation")
                     if not e.get("link")]

    def entries(kind):
        return [e["id"] for e in corpus.entries_of_kind(kind)]

    asks = []

    def ask(args, participant=agent, grant=None):
        asks.append({"args": args, "grant": {"participant": participant, **(grant or {})}})

    for c in conversations:
        ask({"conversation": c})
        ask({"conversation": c}, participant=owner, grant={"conversation": c})
        ask({"conversation": c, "work": "prepare the release notes; zebrafish pipeline"})
    home, builder, flow = made["home"], made["builder"], made["flow"]
    for request in made["requests"]:
        ask({"conversation": home, "expectation": request})
        ask({"conversation": home}, participant=helper,
            grant={"expectation": request, "conversation": home})
        ask({"conversation": home, "expectation": " " + request + " ",
             "work": "release the parser"})
    for persona in [builder, "Builder", "  Builder ", "Old", "Nobody at all", "ent-000000000000",
                    flow, *entries("persona")]:
        ask({"conversation": home, "persona": persona})
    for workflow in [flow, "Mentis release", builder, "ent-000000000000", *entries("workflow")]:
        ask({"conversation": home, "workflow": workflow})
        ask({"conversation": home, "persona": builder, "workflow": workflow,
             "work": "ship the release"})
    for follow_up in ["ask", "unrestricted", {"depth": 1}, {"depth": 3}, {"depth": 0},
                      {"depth": True}, "bogus", 4, [1]]:
        ask({"conversation": home, "follow_up": follow_up})
        ask({"conversation": home, "expectation": made["requests"][3],
             "follow_up": follow_up})
    # the detailed form, over every Conversation and the ways a Persona, Workflow and work arrive
    for c in conversations:
        ask({"conversation": c, "detail": True})
        ask({"conversation": c, "detail": True, "work": "prepare the release notes; zebrafish"},
            participant=owner, grant={"conversation": c})
    for request in made["requests"]:
        ask({"conversation": home, "expectation": request, "detail": True})
    for persona in [builder, "Old", "Nobody at all", *entries("persona")]:
        ask({"conversation": home, "persona": persona, "detail": True})
    for workflow in [flow, *entries("workflow")]:
        ask({"conversation": home, "persona": builder, "workflow": workflow, "detail": True,
             "work": "ship the release"})
    ask({"conversation": home, "detail": "yes", "follow_up": "unrestricted"})
    ask({})
    ask({"conversation": ""})
    ask({"conversation": "   "})
    ask({"conversation": "ent-000000000000"})
    ask({"conversation": builder})
    ask({"conversation": 5})
    ask({"conversation": home}, participant=None)
    ask({"conversation": "ent-000000000000"}, participant=None)
    ask({"conversation": " " + home + " "})
    ask({"conversation": home, "expectation": "act-000000000000"})
    ask({"conversation": home, "detail": False, "persona": "", "work": "  "})
    ask({"conversation": home, "participant": owner})
    ask({"conversation": home}, participant=people.get("Proposed") or builder)
    corpus.close()
    return asks


def real_asks(root, most):
    """The busiest Conversations of a real Brain, asked as sessions and dispatched runs ask."""
    import sqlite3
    db = sqlite3.connect(f"file:{os.path.join(root, 'corpus.db')}?mode=ro", uri=True)
    busiest = [r[0] for r in db.execute(
        "SELECT conversation FROM operational WHERE act='expectation-recorded' AND conversation "
        "IS NOT NULL GROUP BY conversation ORDER BY max(seq) DESC LIMIT ?", (most,))]
    asks = []
    for c in busiest:
        requests = db.execute(
            "SELECT id, json_extract(detail,'$.expects'), actor FROM operational WHERE "
            "conversation=? AND act='expectation-recorded' ORDER BY seq DESC LIMIT 3", (c,))
        participant = db.execute(
            "SELECT actor FROM operational WHERE conversation=? AND act='execution-started' "
            "ORDER BY seq DESC LIMIT 1", (c,)).fetchone()
        member = db.execute(
            "SELECT link_from FROM entry WHERE link_relation='participates-in' AND link_to=? "
            "ORDER BY seq DESC LIMIT 1", (c,)).fetchone()
        who = (participant or member or [None])[0]
        asks.append({"args": {"conversation": c}, "grant": {"participant": who}})
        for request, _, _ in requests.fetchall():
            asks.append({"args": {"conversation": c},
                         "grant": {"participant": who, "expectation": request,
                                   "conversation": c}})
        asks.append({"args": {"conversation": c,
                              "work": "port the remaining Python routes to Rust with parity"},
                     "grant": {"participant": who}})
        asks.append({"args": {"conversation": c, "detail": True,
                              "work": "release the build to TEST and verify it"},
                     "grant": {"participant": who, "conversation": c}})
    db.close()
    return asks


def answer(root, asks):
    from mentis import worker
    from mentis.api import open_corpus
    corpus = open_corpus(root, access="read")
    surface = worker.Surface(root, corpus=corpus)
    for one in asks:
        grant = one["grant"]
        scope = (f"conversation:{grant['conversation']}" if grant.get("conversation")
                 else "brain")
        try:
            got = worker._result(surface, "brief", one["args"],
                                 participant=grant.get("participant"), grant=grant, scope=scope)
        except Exception as exc:                          # noqa: BLE001
            one["raises"] = f"{type(exc).__name__}: {exc}"
            continue
        if "cache" in got:
            got = {**got, "cache": {"hit": False, "coalesced": False}}
        one["answer"] = json.dumps(got, default=str)
    corpus.close()
    return asks


def more_runs(root, count):
    """`count` further runs of the home Conversation's helper, each told much; the last of them
    wears no Persona."""
    from mentis.api import brain, open_corpus
    corpus = open_corpus(root)
    cv = brain(corpus).conversations
    people = {cv.alias(p["id"]).lstrip("@"): p["id"] for p in cv.all_participants()}
    home = next(e["id"] for e in corpus.entries_of_kind("conversation")
                if e["body"].get("name") == "Work — in every state")
    for n in range(count):
        cv.record_act(actor=people["Zed"], act="execution-started", conversation=home,
                      execution=f"exe-more-{count}-{n}",
                      detail={"runtime": "claude", "told": "t" * 20000})
    corpus.close()
    return {"conversation": home}


def main():
    what, root, *rest = sys.argv[1:]
    if what == "more":
        print(json.dumps(more_runs(root, int(rest[0]))))
        return
    if what == "seed":
        compose_seed(root)
        asks = seeded_asks(root, work_seed(root))
    else:
        asks = real_asks(root, int(rest[0]) if rest else 8)
    print(json.dumps({"asks": answer(root, asks)}))


if __name__ == "__main__":
    main()
