"""Python's side of `tests/session_grant.rs`: `POST /api/worker/session` (`web._routes`).

    python session_grant_side.py seed <brain dir>             session Participants; prints ids
    python session_grant_side.py run <brain dir> <steps.json> one answer per step
    python session_grant_side.py verify <brain dir>           the record's chains, as JSON

`seed` makes, through the route itself and Mentis's own writers, the Participants a session's
grant is resolved against: an owner; defaults created by the route on first use (one renamed to
another runtime's default alias, one given a default runtime, one carrying work the owner
assigned it, one whose recorded work was reassigned away, one Mentis ran on its own runtime and
one it ran on another (D2)); one made by hand under a lowercase
alias; and sessions to renew: live, ended, and one started on another runtime.

`run` answers each step as `_api` does: `_routes`' value, or the status and body its `except`
clauses give. Ids, `seam._now`, `secrets.token_urlsafe` and `uuid.uuid4` come from the step, so
the Rust side writes the same rows. `held` names executions a live grant in this process holds;
`release` gives back grants earlier steps were given.
"""

from __future__ import annotations

import json
import secrets
import sys
import types
import uuid

from mentis import authority as _authority
from mentis import refusal, web
from mentis.api import open_corpus
from mentis.conversation import text
from mentis.spine import seam
from mentis.worker import Surface


_REAL = (seam._new_id, seam._now, secrets.token_urlsafe, uuid.uuid4)


def _unpin():
    seam._new_id, seam._now, secrets.token_urlsafe, uuid.uuid4 = _REAL


def _pin(step):
    ids = list(step.get("ids") or [])
    seam._new_id = lambda prefix: ids.pop(0)                        # noqa: E731
    seam._now = lambda: step["at"]                                  # noqa: E731
    _authority.secrets.token_urlsafe = lambda n=32: step["token"]   # noqa: E731
    _authority.uuid.uuid4 = lambda: uuid.UUID(step["uuid"])         # noqa: E731


def _state(root):
    corpus = open_corpus(root)
    surface = Surface(root, corpus=corpus)
    grants = _authority.Authority()
    agents = types.SimpleNamespace(authority=grants, runtime_names=lambda: [])
    st = types.SimpleNamespace(path=str(__import__("pathlib").Path(root).resolve()),
                               corpus=corpus, cv=surface.cv, brain=None, agents=agents,
                               _refs=surface)
    surface.agents = agents
    return st


def _ask(st, body):
    """`_api`'s answer for one POST of `body`: (status, value)."""
    try:
        got = web._routes(st, "/api/worker/session", {}, body, "POST")
    except refusal.StructuredRefusal as exc:
        return 403, refusal.body(exc)
    except PermissionError as exc:
        return 403, {"error": str(exc), "kind": "PermissionError"}
    except Exception as exc:                                         # noqa: BLE001
        return 400, {"error": str(exc), "kind": type(exc).__name__}
    return 200, got


def seed(root):
    st = _state(root)
    cv = st.cv
    owner = cv.create_participant("@brian", about="the owner")
    n = [0]

    def start(runtime, host, **more):
        n[0] += 1
        _pin({"at": 1_795_000_000.0 + n[0], "token": f"seed-token-{n[0]}",
              "uuid": f"00000000-0000-4000-8000-{n[0]:012x}",
              "ids": [f"ent-seed{n[0]:04x}{i:04x}" for i in range(4)]
              + [f"opr-seed{n[0]:04x}{i:04x}" for i in range(4)]})
        status, got = _ask(st, {"runtime": runtime, "host": host, **more})
        _unpin()
        assert status == 200, got
        return got

    out = {"owner": owner}
    for key, runtime, host in (("load0", "LoadAgent0", "hostA"), ("claude", "claude", "hostA"),
                               ("codex", "codex", "hostB"), ("agent", "LoadAgent1", "hostA"),
                               ("carries", "LoadAgent2", "hostA"), ("away", "LoadAgent3", "hostA"),
                               ("renamed", "LoadAgent6", "hostB"),
                               ("ownrun", "LoadAgent7", "hostA"),
                               ("elsewhere", "LoadAgent8", "hostA")):
        got = start(runtime, host)
        out[key] = got["participant"]
        out[key + "_exe"] = got["execution"]
    # This machine's own default, its host unclaimed.
    out["here"] = start("LoadAgent0", None)["participant"]
    # Ended, as `/end` ends one.
    ended = start("claude", "hostA")
    st.agents.authority.end_session(ended["grant"], st.path)
    cv.record_act(actor=ended["participant"], act="manual-session-ended",
                  execution=ended["execution"], runtime="claude")
    out["ended_exe"] = ended["execution"]
    # An agent somebody relies on: a default runtime declared.
    cv.declare_runtime_default(out["agent"], "codex", by=owner)
    # Work the owner assigned it; and work recorded of it, then reassigned away.
    cid = cv.open_conversation("Asks", attributed_to=owner)
    t = cv.say(cid, owner, [text("please")])
    e1 = cv.expect(t, of=owner, kind="result", by=owner)
    cv.assign(e1, out["carries"], by=owner)
    e2 = cv.expect(t, of=out["away"], kind="result", by=owner)
    cv.assign(e2, owner, by=owner)
    # Run by Mentis on its own runtime (the same author, D2), and on another (somebody else).
    run = "00000000-0000-4000-9000-000000000007"
    cv.record_act(actor=out["ownrun"], act="execution-started", execution=run,
                  runtime="LoadAgent7")
    cv.record_act(actor=out["ownrun"], act="turn-said", execution=run, runtime="LoadAgent7")
    cv.record_act(actor=out["elsewhere"], act="execution-started",
                  execution="00000000-0000-4000-9000-000000000008", runtime="codex")
    # Renamed to the default alias of LoadAgent6 on hostA: found by its current alias. It is the
    # LoadAgent6 agent (its sessions were), so a LoadAgent6 session binds it (release review A-1:
    # a session on another runtime would not); its old alias is a former default alias.
    cv.rename_participant(out["renamed"], "@LoadAgent6-CLI-hostA", by=owner)
    # Made by hand as a session Participant, under a lowercase alias.
    from mentis.session_identity import WRITTEN_BY, describe
    out["lower"] = cv.create_participant("@loadagent4-cli-hosta",
                                         about=describe("LoadAgent4", "hostA"),
                                         written_by=WRITTEN_BY)
    print(json.dumps(out))


def run(root, steps_path):
    st = _state(root)
    steps = json.load(open(steps_path, encoding="utf-8"))
    out = []
    for step in steps:
        for exe in step.get("held") or ():
            # A live grant holding it, in this process's table alone (no row).
            st.agents.authority._grants["held-" + exe] = {
                "instance": exe, "corpus": st.path, "scope": "manual-session"}
        for token in step.get("release") or ():
            st.agents.authority.end_session(token, st.path)
        _pin(step)
        status, got = _ask(st, step["body"])
        out.append({"status": status, "body": json.loads(json.dumps(got, default=str))})
        for exe in step.get("held") or ():
            st.agents.authority._grants.pop("held-" + exe, None)
    print(json.dumps(out))


def verify(root):
    corpus = open_corpus(root)
    print(json.dumps(corpus.verify_chain(), default=str))


if __name__ == "__main__":
    {"seed": seed, "run": run, "verify": verify}[sys.argv[1]](*sys.argv[2:])
