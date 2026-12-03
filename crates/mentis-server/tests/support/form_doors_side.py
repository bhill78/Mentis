"""Python's side of `tests/form_doors.rs`: what the owner's doors answer, over HTTP.

    python form_doors_side.py seed <brain dir> owned|ownerless|managed
                                                what the Brain holds; prints the ids
    python form_doors_side.py run <brain dir> <cases.json>       per case, the status and the answer

`run` serves the Brain from a real `mentis.web` handler and sends each case's bytes as they are.
"""

from __future__ import annotations

import base64
import http.client
import json
import sys
import threading
from pathlib import Path
from types import SimpleNamespace

from mentis import worker
from mentis.api import create_corpus, open_corpus
from mentis.conversation import text

TIMER = ("Track this.\n\n```timer version=1 name=focus title=\"Focus\" "
         "box=25m break=5m\n```")


FORM = ("Fill this in.\n\n```form version=1 name=plan\n"
        "when: text \"When?\" required\n"
        "choice: text \"Choose\"\n```")


def managed(root):
    """Response sets in Magnets' Conversations, one for each way the managed Send back can
    refuse: a sound definition (one set already sent back and then added to, one not yet
    sent, one whose Conversation is in Trash), and definitions that are
    unreadable, not a definition, and missing."""
    from mentis.conversation import responses
    from mentis.fluid import commands
    from mentis.fluid.inspect import brain_key
    corpus = open_corpus(root)
    surface = worker.Surface(root, corpus=corpus)
    cv = surface.cv
    owner = cv.create_participant("@Owner", about="the owner")
    agent = cv.create_participant("@Agent")
    fixture = (Path(__file__).parents[4] / "tests" / "fixtures" / "magnet-conformance"
               / "activation" / "artifacts" / "complete.bin")
    definition = json.loads(fixture.read_bytes())["definition"]["raw"]
    magnets = Path(root) / "presentation" / "magnets"
    magnets.mkdir(parents=True, exist_ok=True)

    def sound(n):
        """A sound definition of its own: a Magnet has one Conversation."""
        mid = f"mag-a1c7e2f09b3d4e6{n}"
        (magnets / f"{mid}.json").write_text(
            definition.replace("mag-a1c7e2f09b3d4e68", mid), encoding="utf-8")
        return mid
    (magnets / "mag-unreadable00000.json").write_text("{oops", encoding="utf-8")
    (magnets / "mag-notadefinition0.json").write_text(
        '{"id": "mag-notadefinition0"}', encoding="utf-8")

    def filled(name, magnet):
        cid = cv.open_conversation(name, attributed_to=owner)
        for participant in (owner, agent):
            cv.join(participant, cid, attributed_to=owner)
        cv.record_act(actor=owner, act="own-conversation-claimed", conversation=cid,
                      detail={"magnet": magnet})
        post = cv.say(cid, agent, [text(FORM)], addressed_to=[owner])
        sid = responses.open_set(cv, post, block="plan", by=owner, op=f"{name}-set")["set"]
        responses.answer(cv, sid, field="choice", value="yes", by=owner, owner=owner,
                         op=f"{name}-answer")
        return cid, post, sid

    out = {"owner": owner}
    _, _, out["sent"] = filled("sent", sound(1))
    st = SimpleNamespace(cv=cv, corpus=corpus, brain=surface.brain, path=root, agents=None)
    status, answer, _ = commands.set_send_back(
        st, out["sent"], {"op": "sent-once"},
        written_by=lambda: "unattributed-local-request", brain=brain_key(corpus))
    assert status == 200, answer
    responses.write_words(cv, out["sent"], text="And one more thing.", by=owner,
                          owner=owner, op="sent-more")
    _, _, out["unsent"] = filled("unsent", sound(2))
    cid, _, out["trashed"] = filled("trashed", sound(3))
    cv.change_conversation_state(cid, "trash", by=owner)
    _, _, out["unreadable"] = filled("unreadable", "mag-unreadable00000")
    _, _, out["notone"] = filled("notone", "mag-notadefinition0")
    _, _, out["missing"] = filled("missing", "mag-missing00000000")
    corpus.close()
    return out


def seed(root, kind):
    create_corpus(root).close()
    out = {}
    if kind == "managed":
        out = managed(root)
    elif kind == "owned":
        corpus = open_corpus(root)
        cv = worker.Surface(root, corpus=corpus).cv
        owner = cv.create_participant("@Owner", about="the owner")
        conversation = cv.open_conversation("Doors", attributed_to=owner)
        cv.join(owner, conversation, attributed_to=owner)
        out = {"owner": owner, "post": cv.say(conversation, owner, [text(TIMER)])}
        corpus.close()
    print(json.dumps(out))


def run(root, cases_file):
    from mentis import owner_auth, web
    from mentis.fluid.inspect import brain_key
    owner_auth.for_brain(root).trust_local(owner_auth.TRUSTED_LOCAL_ACCEPTANCE)
    with open(cases_file, encoding="utf-8") as fh:
        cases = json.load(fh)
    state = web._State(root)
    served = brain_key(state.corpus)
    handler = type("H", (web._Handler,), {"state": state})
    httpd = web._Server(("127.0.0.1", 0), handler)
    httpd.handle_error = lambda request, address: None
    threading.Thread(target=httpd.serve_forever, daemon=True).start()
    out = []
    for case in cases:
        raw = base64.b64decode(case["body"])
        headers = {"X-Mentis-Client": "1", "Content-Length": str(len(raw)),
                   "Connection": "close"}
        if case["brain"] != "none":
            headers["X-Mentis-Brain"] = (served if case["brain"] == "$served"
                                         else case["brain"])
        if case["type"] is not None:
            headers["Content-Type"] = case["type"]
        conn = http.client.HTTPConnection("127.0.0.1", httpd.server_address[1],
                                          timeout=60)
        conn.request("POST", case["path"], body=raw, headers=headers)
        answer = conn.getresponse()
        got = json.loads(answer.read())
        got.pop("cursor", None)
        out.append({"status": answer.status, "body": got})
        conn.close()
    httpd.shutdown()
    print(json.dumps(out))


if __name__ == "__main__":
    {"seed": lambda: seed(sys.argv[2], sys.argv[3]),
     "run": lambda: run(sys.argv[2], sys.argv[3])}[sys.argv[1]]()
