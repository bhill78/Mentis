"""Python's side of `tests/native_reconsider.rs`: finished and unfinished trunks with findings.

    python native_reconsider_side.py seed <brain dir>            prints the requests to end, in order
    python native_reconsider_side.py offer <brain dir> <ids...>  `reconsider_after` for each
    python native_reconsider_side.py rows <brain dir> <seq json>  what was written after the seed
"""

from __future__ import annotations

import json
import pathlib
import sqlite3
import sys

from mentis.api import brain, create_corpus, open_corpus
from mentis.conversation import text
from mentis.operational import reconsider_after, resolve_reconsideration_decision


def seed(root):
    corpus = create_corpus(root)
    b = brain(corpus)
    cv = b.conversations
    owner = cv.create_participant("@Owner", about="the owner")
    agent = cv.create_participant("@Agent")
    helper = cv.create_participant("@Helper")
    c = cv.open_conversation("Findings", attributed_to=owner)
    for p in (owner, agent, helper):
        cv.join(p, c, attributed_to=owner)

    def request(words, by=owner, of=agent, caused_by=None, detail=None):
        turn = cv.say(c, by, [text(words)], addressed_to=[of], written_by=by)
        extra = {} if caused_by is None else {"caused_by": caused_by}
        return cv.expect(turn, of=of, kind="result", by=by, detail=detail, **extra), turn

    def finding(parent, work, because=None):
        turn = cv.say(c, agent, [text(work)])
        exp = cv.expect(turn, of=None, kind="result", by=agent, caused_by=parent,
                        because=because or work)
        cv.record_act(actor=agent, act="work-discovered", conversation=c, turn=turn,
                      caused_by=parent, about=[exp], because=because or work)
        return exp

    def met(exp, by=agent):
        act = cv._act(exp)
        return cv.record_act(actor=by, act="expectation-met", conversation=c, turn=act["turn"],
                             caused_by=exp, because="done", detail={"result": "met"})

    out = []
    # One finding whose reason says more than its words.
    one, _ = request("Do the first thing.")
    finding(one, "Reconcile the base branch.",
            "Both worktrees were branched from origin/main\n   before the change landed.")
    met(one)
    out.append(one)
    # Several, long words cut at a word, a reason equal to the words, and one the child found.
    many, _ = request("Do the second thing.")
    finding(many, "Look at " + "a very long tail of words, " * 40 + "end.")
    finding(many, "Same words.", "Same   words.")
    child, _ = request("A part of it.", by=agent, of=helper, caused_by=many)
    finding(child, "Found by the part.\nSecond line.", "Why: " + "because " * 60)
    met(child, helper)
    met(many)
    out.append(many)
    out.append(many)                                      # asked once per completion
    # Not finished: a part it needs back is still owed.
    owed, _ = request("Do the third thing.")
    finding(owed, "Set aside while unfinished.")
    request("Still owed.", by=agent, of=helper, caused_by=owed,
            detail={"resume_on_return": True, "returns_to": agent})
    met(owed)
    out.append(owed)
    # A part nobody waits on holds nothing open.
    loose, _ = request("Do the thing with a loose part.")
    finding(loose, "Set aside beside a loose part.")
    request("Nobody waits on this.", by=agent, of=helper, caused_by=loose)
    met(loose)
    out.append(loose)
    # Not claimed met at all, and a trunk with nothing found.
    open_, _ = request("Do the fourth thing.")
    finding(open_, "Set aside, never finished.")
    out.append(open_)
    bare, _ = request("Do the fifth thing.")
    met(bare)
    out.append(bare)
    # A finding the owner already decided to keep deferred is not asked again.
    kept, _ = request("Do the sixth thing.")
    held = finding(kept, "Deferred once already.")
    met(kept)
    offer = reconsider_after(b, kept)
    resolve_reconsideration_decision(b, offer["detail"]["decision_expectation"], actor=owner,
                            defer=[held])
    met(kept)
    out.append(kept)
    # A finding picked up and finished is the root of its own trunk, owned through its origin.
    deep, _ = request("Do the seventh thing.")
    sub = finding(deep, "A finding with its own findings.")
    inner = finding(sub, "Found under a finding.")
    cv.record_act(actor=agent, act="expectation-assigned", conversation=c,
                  turn=cv._act(sub)["turn"], caused_by=sub, about=[agent], detail={})
    met(sub)
    out.append(sub)
    db = sqlite3.connect(pathlib.Path(root) / "corpus.db")
    seq = {"entry": db.execute("SELECT COALESCE(MAX(seq), 0) FROM entry").fetchone()[0],
           "operational": db.execute("SELECT COALESCE(MAX(seq), 0) FROM operational").fetchone()[0]}
    db.close()
    corpus.close()
    print(json.dumps({"requests": out, "seq": seq}))


def offer(root, requests):
    corpus = open_corpus(root)
    b = brain(corpus)
    for request in requests:
        reconsider_after(b, request)
    corpus.close()
    print("{}")


def rows(root, seq):
    """Every record written after the seed, in write order, ids named by order of appearance and
    clocks by their presence."""
    db = sqlite3.connect(f"file:{pathlib.Path(root) / 'corpus.db'}?mode=ro", uri=True)
    db.row_factory = sqlite3.Row
    written = []
    for row in db.execute("SELECT family, def_name, def_version, body, attributed_to, written_by, "
                          "origin, link_from, link_to, link_relation, id FROM entry "
                          "WHERE seq > ? ORDER BY seq", (seq["entry"],)):
        written.append({"table": "entry", **dict(row)})
    for row in db.execute("SELECT id, actor, act, conversation, turn, execution, runtime, because, "
                          "caused_by, about, detail FROM operational WHERE seq > ? ORDER BY seq",
                          (seq["operational"],)):
        written.append({"table": "operational", **dict(row)})
    db.close()
    new = {r["id"]: f"<new#{n}>" for n, r in enumerate(written)}

    def named(value):
        if isinstance(value, str):
            for held, name in new.items():
                value = value.replace(held, name)
            return value
        if isinstance(value, list):
            return [named(v) for v in value]
        if isinstance(value, dict):
            return {k: named(v) for k, v in value.items()}
        return value

    for r in written:
        for key in ("body", "about", "detail"):
            if isinstance(r.get(key), str):
                r[key] = json.loads(r[key])
    print(json.dumps([named(r) for r in written], ensure_ascii=False))


{"seed": lambda: seed(sys.argv[2]),
 "offer": lambda: offer(sys.argv[2], sys.argv[3:]),
 "rows": lambda: rows(sys.argv[2], json.loads(sys.argv[3]))}[sys.argv[1]]()
