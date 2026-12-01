"""Python's side of `tests/source_write.rs`: `write_source` through the real worker door.

    python source_write_side.py seed <brain dir>   participants, a Conversation, a folder
                                                   collection and a session's request; ids
    python source_write_side.py run <brain dir>    one JSON step per stdin line
                                                   ({"grant", "args"}), one answer per line
    python source_write_side.py dump <brain dir> <entry seq> <act seq>
                                                   the rows appended after those positions
"""

from __future__ import annotations

import json
import pathlib
import sqlite3
import sys
import threading
import urllib.error
import urllib.request
from http.server import ThreadingHTTPServer

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import source_write_stub  # noqa: E402

from mentis import api, worker  # noqa: E402
from mentis.conversation import text  # noqa: E402
from mentis.web import _Handler, _State  # noqa: E402


def _serve(root):
    state = _State(root)
    server = ThreadingHTTPServer(("127.0.0.1", 0),
                                 type("H", (_Handler,), {"state": state}))
    threading.Thread(target=server.serve_forever, daemon=True).start()
    return state, server


def _post(server, path, body, grant=None):
    headers = {"Content-Type": "application/json", "X-Mentis-Client": "1"}
    if grant is not None:
        headers[worker.CAPABILITY_HEADER] = grant
    request = urllib.request.Request(
        f"http://127.0.0.1:{server.server_address[1]}{path}",
        data=json.dumps(body).encode(), headers=headers, method="POST")
    try:
        with urllib.request.urlopen(request, timeout=60) as response:
            return response.status, json.load(response)
    except urllib.error.HTTPError as exc:
        return exc.code, json.load(exc)


def seed(root):
    api.create_corpus(root).close()
    state, server = _serve(root)
    cv = state.cv
    owner = cv.create_participant("@brian", about="the owner")
    ada = cv.create_participant("@Ada", about="an agent")
    conversation = cv.open_conversation("Sources", attributed_to=owner)
    local = api.sources(state.corpus).declare("Local", declarer=owner)
    status, session = _post(server, "/api/worker/session",
                            {"runtime": "claude", "host": "bench"})
    assert status == 200, session
    status, asked = _post(server, "/api/worker", {"op": "record_request", "args": {
        "conversation": conversation, "text": "follow the orchard feed",
        "authorized_by": {"source": "owner-in-chat", "note": "please follow it"}}},
        session["grant"])
    assert status == 200, asked
    print(json.dumps({
        "owner": owner, "ada": ada, "conversation": conversation,
        "local": local["collection"], "session": session["participant"],
        "session_execution": session["execution"], "request": asked["expectation"],
    }))
    server.shutdown()


def run(root):
    source_write_stub.install()
    state, server = _serve(root)
    for line in sys.stdin:
        step = json.loads(line)
        grant = dict(step["grant"])
        instance = grant.pop("execution")
        state.agents.authority.authorise_for(instance, grant)
        token = state.agents.authority._grant(instance, state.path)
        if "host" in step["grant"]:
            # A session's grant says where it says it runs (`grant_session`).
            state.agents.authority._grants[token]["host"] = step["grant"]["host"]
        status, body = _post(server, "/api/worker",
                             {"op": "write_source", "args": step["args"]}, token)
        print(json.dumps({"status": status, "body": body}), flush=True)
    server.shutdown()


def dump(root, entries_after, acts_after):
    connection = sqlite3.connect(
        pathlib.Path(root, "corpus.db").resolve().as_uri() + "?mode=ro", uri=True)
    entries = [
        {"id": row[0], "family": row[1], "def_name": row[2], "def_version": row[3],
         "body": json.loads(row[4]), "attributed_to": row[5], "written_by": row[6],
         "link_from": row[7], "link_to": row[8], "link_relation": row[9]}
        for row in connection.execute(
            "SELECT id, family, def_name, def_version, body, attributed_to, written_by, "
            "link_from, link_to, link_relation FROM entry WHERE seq > ? ORDER BY seq",
            (int(entries_after),))]
    acts = [
        {"id": row[0], "actor": row[1], "act": row[2], "conversation": row[3],
         "turn": row[4], "execution": row[5], "runtime": row[6], "because": row[7],
         "caused_by": row[8], "about": json.loads(row[9]), "detail": json.loads(row[10])}
        for row in connection.execute(
            "SELECT id, actor, act, conversation, turn, execution, runtime, because, "
            "caused_by, about, detail FROM operational WHERE seq > ? ORDER BY seq",
            (int(acts_after),))]
    last = [connection.execute("SELECT COALESCE(MAX(seq), 0) FROM entry").fetchone()[0],
            connection.execute("SELECT COALESCE(MAX(seq), 0) FROM operational").fetchone()[0]]
    print(json.dumps({"entries": entries, "acts": acts, "last": last}))


if __name__ == "__main__":
    {"seed": seed, "run": run, "dump": dump}[sys.argv[1]](*sys.argv[2:])
