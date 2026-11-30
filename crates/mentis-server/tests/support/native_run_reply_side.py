"""Python's side of `tests/native_run_reply.rs`: the answer post of an ended run.

    python native_run_reply_side.py seed <brain dir>             prints the runs to end, in order
    python native_run_reply_side.py end <brain dir> <runs json>  what the dispatcher does with each
    python native_run_reply_side.py rows <brain dir> <seq json> <value json>
        what was written after the seed, and `value`, with new ids named by order of appearance

The end is `dispatch`'s completion path for the reply it wrote: `render_check.of_turn`,
`prose_decisions.raise_from_reply`, `render_check.with_choices`, `_attach_answer_forms`; for a run
that had already answered (`respond`), only the last.
"""

from __future__ import annotations

import json
import pathlib
import sqlite3
import sys
import uuid

from mentis.api import brain, create_corpus, open_corpus
from mentis.conversation import render_check, text

#: Replies a run ends with. Each is one run; `by` says who asked for its work.
REPLIES = [
    ("plain", "owner", "Done. The cache is rebuilt and the suite passes."),
    ("asked", "owner", "Both are ready.\n\nWhich should I do first?\n\n- A) rebuild the cache\n- B) *ship* `it`"),
    ("leave", "owner", "All checks pass.\n\nShould I merge it now?"),
    ("list-and-leave", "owner", "Pick one:\n- keep it\n- drop it\n\nWant me to record that?"),
    ("not-the-owners", "helper", "Which one do you want?\n- the first\n- the second"),
    ("addressed", "helper", "Which one do you want?\n- the first\n- the second"),
    ("asked-already", "owner", "Which of these should it be?\n- left\n- right"),
    ("report", "owner", "What I decided:\n- A) keep the index\n- B) drop the column"),
    ("same-lead", "owner", "Choose one:\n- a\n- b\n\nChoose one:\n- c\n- d"),
    ("one-label", "owner", "Choose one:\n- same\n- **same**"),
    ("too-many", "owner", "\n\n".join(f"Pick one for part {n}:\n- yes\n- no" for n in range(21))),
    ("checklist", "owner", "```checklist version=1 title=\"Pick one\"\n- [ ] red\n- [ ] blue\n```"),
    ("bad-block", "owner", "```chart version=1 form=bar x=item y=value\nnot,a,chart\n```\n\nShould I fix it?"),
    ("timer-about", "owner", "```timer version=1 name=t about=ent-000000000000\n```"),
    ("empty-title", "owner", "```checklist title=\"\"\n- a\n- b\n```\n\nShould I?  Should I go on?"),
    ("pending-form", "owner", "Both asked; see the form."),
    ("answered", "owner", "Answered already, with a form waiting."),
]


def seed(root):
    corpus = create_corpus(root)
    b = brain(corpus)
    cv = b.conversations
    owner = cv.create_participant("@Owner", about="the owner")
    agent = cv.create_participant("@Agent")
    helper = cv.create_participant("@Helper")
    c = cv.open_conversation("Replies", attributed_to=owner)
    for p in (owner, agent, helper):
        cv.join(p, c, attributed_to=owner)
    runs = []
    for case, by, words in REPLIES:
        asker = {"owner": owner, "helper": helper}[by]
        turn = cv.say(c, asker, [text(f"Do {case}.")], addressed_to=[agent], written_by=asker)
        request = cv.expect(turn, of=agent, kind="result", by=asker)
        execution = str(uuid.uuid4())
        started = cv.record_act(actor=agent, act="execution-started", conversation=c, turn=turn,
                                execution=execution, runtime="codex", caused_by=request,
                                because="seeded", detail={})
        reply = cv.say(c, agent, [text(words)], replies_to=turn, written_by="codex/seeded")
        if case == "addressed":
            cv.record_act(actor=helper, act="turn-addressed", conversation=c, turn=reply,
                          about=[owner], because="for the owner")
        if case in ("asked-already", "pending-form", "answered"):
            # What `request_decision` with no `on` leaves: a form on no post, and the ask.
            form = cv.record_act(actor=agent, act="decision-form", conversation=c, turn=None,
                                 execution=execution, runtime="codex", caused_by=request,
                                 because="decisions only the owner can make",
                                 detail={"questions": 1, "on": None, "requester": asker})
            ask = cv.expect(None, of=owner, kind="decision", by=agent, caused_by=request,
                            conversation=c, because="a decision only the owner can make",
                            detail={"form": form, "index": 0, "question": f"{case}?",
                                    "requester": asker})
            cv.record_act(actor=agent, act="decision-requested", conversation=c, turn=None,
                          execution=execution, runtime="codex", caused_by=request,
                          about=[ask, form], detail={"form": form})
        runs.append({"case": case, "owner": owner, "actor": agent, "conversation": c,
                     "turn": turn, "request": request, "execution": execution,
                     "start": started, "reply": reply, "text": words,
                     "answered": case == "answered"})
    db = sqlite3.connect(pathlib.Path(root) / "corpus.db")
    seq = {"entry": db.execute("SELECT COALESCE(MAX(seq), 0) FROM entry").fetchone()[0],
           "operational": db.execute("SELECT COALESCE(MAX(seq), 0) FROM operational").fetchone()[0]}
    db.close()
    corpus.close()
    print(json.dumps({"runs": runs, "seq": seq}))


def end(root, runs):
    from mentis.web import dispatch as D
    from mentis.web.prose_decisions import raise_from_reply

    corpus = open_corpus(root)
    cv = brain(corpus).conversations
    said = []
    for run in json.loads(runs):
        rendering = None
        if not run["answered"]:
            rendering = render_check.of_turn(cv.corpus, run["reply"])
            asked = raise_from_reply(cv, run["execution"], run["reply"], run["request"],
                                     actor=run["actor"], runtime="codex")
            rendering = render_check.with_choices(
                rendering, render_check.texts_of_turn(cv.corpus, run["reply"]),
                cv.corpus, run["execution"], asked=asked["form"] if asked else None)
        unattached = D._attach_answer_forms(cv, run["execution"], run["reply"], run["actor"])
        said.append({"case": run["case"], "rendering": rendering, "unattached": unattached})
    corpus.close()
    print(json.dumps(said, ensure_ascii=False))


def rows(root, seq, value):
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

    def named(item):
        if isinstance(item, str):
            for held, name in new.items():
                item = item.replace(held, name)
            return item
        if isinstance(item, list):
            return [named(v) for v in item]
        if isinstance(item, dict):
            return {k: named(v) for k, v in item.items()}
        return item

    for r in written:
        for key in ("body", "about", "detail"):
            if isinstance(r.get(key), str):
                r[key] = json.loads(r[key])
    print(json.dumps({"rows": [named(r) for r in written], "value": named(json.loads(value))},
                     ensure_ascii=False))


{"seed": lambda: seed(sys.argv[2]),
 "end": lambda: end(sys.argv[2], sys.stdin.buffer.read().decode("utf-8")),
 "rows": lambda: rows(sys.argv[2], json.loads(sys.argv[3]),
                      sys.stdin.buffer.read().decode("utf-8"))}[sys.argv[1]]()
