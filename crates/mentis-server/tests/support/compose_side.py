"""Python's side of lane npcompose's tests: `tests/artifact_serve.rs` (`GET /api/artifacts/<ref>`)
and `tests/compose_reads.rs` (`GET /fluid/api/result-ref`, `GET /api/continuation`).

    python compose_side.py seed <brain dir>             artifacts_side's seed, plus a corrupt
                                                                blob; prints the ids
    python compose_side.py serve <brain dir> <cases>    each case's whole HTTP answer, as
                                                                Python's own handler writes it
    python compose_side.py fluid <brain dir> <cases>    `fluid.route`'s answer to each [rest, query]
    python compose_side.py routes <brain dir> <cases>   `web._routes`' answer to each [path, query]

`serve` runs the real `_Handler._artifact` (the method `do_GET` hands `/api/artifacts/<ref>` to after
its Host, private-surface and owner-read checks, which the front shares with every route) on a handler
whose socket is a buffer: the status line, every header in Python's order, and the body, exactly as
`http.server` would write them. `Date` is dropped by the caller, since the two sides answer at
different moments.
"""

from __future__ import annotations

import base64
import contextlib
import email.message
import io
import json
import os
import sys
import types
import urllib.parse

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

import artifacts_side  # noqa: E402

from mentis import web  # noqa: E402
from mentis.api import open_corpus  # noqa: E402
from mentis.spine import held  # noqa: E402


#: Everything a hostile SVG would try if its bytes ran in the Mentis origin.
HOSTILE_SVG = (
    b'<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" '
    b'width="10" height="10" onload="fetch(\'/api/working\')">'
    b'<script>fetch("/api/working")</script>'
    b'<image href="http://203.0.113.1/beacon.png" width="1" height="1"/>'
    b'<style>@import url(http://203.0.113.1/x.css);</style>'
    b'<a xlink:href="javascript:alert(1)"><rect width="10" height="10"/></a></svg>')


def seed(root):
    out = io.StringIO()
    with contextlib.redirect_stdout(out):
        artifacts_side.seed(root)
    ids = json.loads(out.getvalue())
    corpus = open_corpus(root)
    # A file there that does not hash to its name.
    digest = held.digest_of(corpus.read([ids["elsewhere"]])[0]["body"]["locator"])
    path = held.path(root, digest)
    os.chmod(path, 0o644)
    with open(path, "wb") as f:
        f.write(b"other bytes entirely")
    # Work a reply may continue: the owner's request of @Coach with organising authority, one of
    # @Stranger's, and a reply from @Coach to it.
    from mentis import worker
    from mentis.conversation import text
    cv = worker.Surface(root, corpus=corpus).cv
    coach, c1 = ids["coach"], ids["c1"]
    # The Brain's owner (`conversation.owner._owner`: the Participant the baseline says is).
    owner = cv.create_participant("@owner", about="the owner")
    cv.join(owner, c1, attributed_to=owner)
    asked = cv.say(c1, owner, [text("@Coach organise the release")])
    organised = cv.expect(asked, of=coach, kind="result", by=owner)
    cv.grant_authority(organised, ["coordinate", "respond"], by=owner, source="granted",
                       because="the owner said it may organise")
    answered = cv.say(c1, coach, [text("on it: the plan follows")], replies_to=asked)
    # SVG an execution returned, as `return_artifact` records it: claimed as SVG (a hostile one),
    # claimed as nothing under a `.svg` name, and claimed as plain text, which is believed.
    from mentis import artifacts
    for key, data, name, media in (
            ("svg", HOSTILE_SVG, "route.svg", "image/svg+xml"),
            ("svg_unclaimed", b'<?xml version="1.0"?>\n<svg xmlns="http://www.w3.org/2000/svg"/>',
             "Map.SVG", None),
            ("svg_as_text", b"<svg/>", "source.svg", "text/plain")):
        ids[key] = artifacts.hold(
            corpus, cv, data, act=artifacts.RETURNED, actor=coach, source=f"return:{coach}",
            door="worker-return", claimed_name=name, claimed_media_type=media,
            conversation=c1)["admission"]
    corpus.close()
    ids.update({"corrupt": ids["elsewhere"], "organised": organised, "organised_turn": asked,
                "coach_reply": answered, "the_owner": owner})
    print(json.dumps(ids))


def answer(corpus, target, headers):
    parsed = urllib.parse.urlparse(target)
    h = web._Handler.__new__(web._Handler)
    msg = email.message.Message()
    for name, value in headers:
        msg[name] = value
    h.headers = msg
    h.command = "GET"
    h.path = target
    h.request_version = "HTTP/1.1"
    h.requestline = f"GET {target} HTTP/1.1"
    h.client_address = ("127.0.0.1", 0)
    h.close_connection = False
    h._framing_ok = True
    h._body_read = True
    h._body_left = False
    h._counted = False
    h._head_gone = False
    h.rfile = io.BytesIO(b"")
    h.wfile = io.BytesIO()
    h.state = types.SimpleNamespace(corpus=corpus, path=corpus.root)
    h.log_request = lambda *a, **k: None
    h._artifact(parsed.path[len("/api/artifacts/"):],
                describe="describe=1" in (parsed.query or "").split("&"))
    return h.wfile.getvalue()


def serve(root, cases_file):
    with open(cases_file, encoding="utf-8") as f:
        cases = json.load(f)
    corpus = open_corpus(root, access="read")
    out = []
    for case in cases:
        raw = answer(corpus, case["target"], case.get("headers", []))
        out.append(base64.b64encode(raw).decode("ascii"))
    corpus.close()
    print(json.dumps(out))


def fluid(root, cases_file):
    """`handle_get`'s answer to each `/fluid/api/<rest>?<query>` case, as far as `route` says it:
    `{"status", "body"}`, or `{"raises"}` where Python fails (Rust forwards those)."""
    from mentis import worker
    from mentis.fluid import PREFIX, read as fluid_read, route as fluid_route
    with open(cases_file, encoding="utf-8") as f:
        cases = json.load(f)
    corpus = open_corpus(root, access="read")
    cv = worker.Surface(root, corpus=corpus).cv
    st = types.SimpleNamespace(corpus=corpus, cv=cv, agents=None)
    out = []
    for rest, query in cases:
        try:
            value = fluid_route(st, PREFIX + rest, urllib.parse.parse_qs(query))
        except fluid_read.BadRequest as exc:
            out.append({"status": 400,
                        "body": json.dumps({"error": str(exc), "kind": "BadRequest"})})
            continue
        except Exception as exc:                          # noqa: BLE001
            out.append({"raises": f"{type(exc).__name__}: {exc}"})
            continue
        out.append({"status": 200, "body": json.dumps(value, default=str)})
    corpus.close()
    print(json.dumps(out))


def routes(root, cases_file):
    """`web._routes`' answer to each [path, query] GET case: `{"status": 200, "body"}`, or
    `{"raises"}`."""
    from mentis import worker
    with open(cases_file, encoding="utf-8") as f:
        cases = json.load(f)
    corpus = open_corpus(root, access="read")
    cv = worker.Surface(root, corpus=corpus).cv
    st = types.SimpleNamespace(corpus=corpus, cv=cv, brain=None, agents=None)
    out = []
    for path, query in cases:
        try:
            value = web._routes(st, path, urllib.parse.parse_qs(query), None, "GET")
        except Exception as exc:                          # noqa: BLE001
            out.append({"raises": f"{type(exc).__name__}: {exc}"})
            continue
        out.append({"status": 200, "body": json.dumps(value, default=str)})
    corpus.close()
    print(json.dumps(out))


if __name__ == "__main__":
    if sys.argv[1] == "seed":
        seed(sys.argv[2])
    elif sys.argv[1] == "serve":
        serve(sys.argv[2], sys.argv[3])
    elif sys.argv[1] == "fluid":
        fluid(sys.argv[2], sys.argv[3])
    elif sys.argv[1] == "routes":
        routes(sys.argv[2], sys.argv[3])
    else:
        raise SystemExit(f"unknown command {sys.argv[1]!r}")
