"""Python's side of `tests/form_doors.rs`: what the owner's doors answer, over HTTP.

    python form_doors_side.py seed <brain dir> owned|ownerless   what the Brain holds; prints the ids
    python form_doors_side.py run <brain dir> <cases.json>       per case, the status and the answer

`run` serves the Brain from a real `mentis.web` handler and sends each case's bytes as they are.
"""

from __future__ import annotations

import base64
import http.client
import json
import sys
import threading

from mentis import worker
from mentis.api import create_corpus, open_corpus
from mentis.conversation import text

TIMER = ("Track this.\n\n```timer version=1 name=focus title=\"Focus\" "
         "box=25m break=5m\n```")


def seed(root, kind):
    create_corpus(root).close()
    out = {}
    if kind == "owned":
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
                   "X-Mentis-Brain": served if case["brain"] == "$served"
                   else case["brain"], "Connection": "close"}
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
