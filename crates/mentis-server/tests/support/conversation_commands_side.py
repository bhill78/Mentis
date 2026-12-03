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
from mentis import web
from mentis.api import conversations, open_corpus
from mentis.conversation.erasure import ConversationNotWritable
from mentis.fluid import commands
from mentis.spine import seam


def seed(root):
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
    busy = cv.open_conversation("Busy", attributed_to=owner)
    cv.record_act(actor=owner, act="expectation-recorded", conversation=busy,
                  detail={"expected_of": coach})
    renamed = cv.create_participant("@Grace")
    cv.rename_participant(renamed, "@Hopper", by=owner)
    later = [x["link"]["from"] for x in corpus.links(
        relation=corpus.superseding_relation(), to=renamed)][0]
    corpus.close()
    print(json.dumps({"owner": owner, "coach": coach, "c1": c1, "c2": c2,
                      "archived": archived, "binned": binned, "old": old,
                      "version": version, "busy": busy, "grace_later": later}))


def _fluid(st, path, body):
    rest = path[len("/fluid/api/conversations"):].strip("/")
    writer = lambda: "unattributed-local-request"  # noqa: E731
    if not rest:
        return commands.open_conversation(st, body, written_by=writer)
    cid, verb = rest.split("/")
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
        conversation_module.provisional_name = lambda at=None, now=s["at"]: (
            "Unnamed " + _dt.datetime.fromtimestamp(now, _dt.timezone.utc)
            .strftime("%Y-%m-%dT%H:%M:%SZ"))
        path = s["path"]
        try:
            if path.startswith("/fluid/"):
                status, answer, _later = _fluid(st, path, s["body"])
                if status < 300:
                    answer = {k: v for k, v in answer.items()
                              if k not in ("cursor", "projection")}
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


if __name__ == "__main__":
    {"seed": lambda: seed(sys.argv[2]),
     "run": lambda: run(sys.argv[2], sys.argv[3])}[sys.argv[1]]()
