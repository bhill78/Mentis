"""Python's side of `tests/leases.rs`: the agent door's lease operations, as the door runs them.

    python leases_side.py seed <brain dir>             the runs the steps refer to
    python leases_side.py run <brain dir> <steps.json> one answer per step
    python leases_side.py race <brain dir> <port> <participant> <n>  n claims, as fast as it can

`run` is `web._routes`' `/api/worker` write path for these ops: `opkeys.keyed` around
`worker._operate`, a refusal answered by `refusal.body` (op set by the door), an answer as
`json.dumps(value, default=str)` reads back. Ids, `seam._now` and `leases._clock` come from the
step, so the Rust side writes the same rows.
"""

from __future__ import annotations

import json
import sys
from types import SimpleNamespace

from mentis import opkeys, refusal, worker
from mentis.api import brain, create_corpus, open_corpus
from mentis.operational import leases
from mentis.spine import seam


def _pin(ids, at):
    ids = list(ids)
    seam._new_id = lambda prefix: ids.pop(0)        # noqa: E731
    seam._now = lambda: at                          # noqa: E731
    leases._clock = lambda: at                      # noqa: E731


def seed(root):
    corpus = open_corpus(root)
    _pin([f"opr-5eed{n:08x}" for n in range(10)], 1_795_000_000.0)
    for ex in ("E1", "E2", "E3", "E4"):
        corpus.record_operational(actor="mentis", act="execution-started", execution=ex)
    # E3's run has ended: its leases hold no more.
    corpus.record_operational(actor="mentis", act="result-returned", execution="E3",
                              caused_by="opr-5eed00000002")
    # The hand-started session S3 has ended: neither do its.
    corpus.record_operational(actor="mentis", act="manual-session-ended", execution="S3")
    corpus.close()


def door(surface, corpus, op, args, grant):
    try:
        out = opkeys.keyed(corpus, surface.cv, participant=grant["participant"], op=op,
                           args=args, run=lambda call: worker._operate(surface, op, call, grant),
                           execution=grant["instance"], runtime=grant["runtime"])
        return {"status": 200, "body": json.loads(json.dumps(out, default=str))}
    except worker.NotPermitted as exc:
        if exc.structured and exc.op is None:
            exc.op = op
        return {"status": 403, "body": refusal.body(exc)}


def run(root, steps_file):
    with open(steps_file, encoding="utf-8") as fh:
        steps = json.load(fh)
    corpus = open_corpus(root)
    surface = worker.Surface(root, corpus=corpus)
    out = []
    for s in steps:
        _pin(s["ids"], s["at"])
        grant = {"participant": s["participant"], "instance": s["execution"],
                 "runtime": s["runtime"], "scope": s.get("scope", "worker"), "corpus": root}
        # `session_grant_held`: the executions a live session grant names at this step.
        held = frozenset(s.get("held", ()))
        surface.agents = SimpleNamespace(authority=SimpleNamespace(
            session_held=lambda execution, _corpus, held=held: execution in held))
        out.append(door(surface, corpus, s["op"], s["args"], grant))
    print(json.dumps(out))
    corpus.close()


def race(root, port, participant, n):
    corpus = open_corpus(root)
    surface = worker.Surface(root, corpus=corpus)
    grant = {"participant": participant, "instance": "E4", "runtime": "py",
             "scope": "worker", "corpus": root}
    got = [door(surface, corpus, "claim_resource",
                {"kind": "port", "name": port, "op_key": f"{participant}-{i}"}, grant)["status"]
           for i in range(int(n))]
    print(json.dumps(got))
    corpus.close()


def note_seed(root):
    """Claims inside and outside a workspace: held, released, ended with their run, expired."""
    import time

    corpus = create_corpus(root)
    cv = brain(corpus).conversations
    owner = cv.create_participant("@Owner", about="the owner")
    agent = cv.create_participant("@Agent")
    c = cv.open_conversation("Leases", attributed_to=owner)

    def claim(kind, key, execution=None, run=None, **detail):
        return cv.record_act(actor=agent, act="resource-claimed", conversation=c,
                             execution=execution,
                             detail={"kind": kind, "name": key,
                                     "key": leases.normalize(kind, key), "mode": "exclusive",
                                     **({"run": run} if run else {}), **detail})

    claim("worktree", "/c/srv/work/proj/tree", execution="exe-aaaaaaaaaaaa",
          purpose="building")
    claim("path", "/c/srv/work", mode="shared", ttl_s=900)
    claim("path", "/c/srv/elsewhere/proj", purpose="not inside")
    claim("port", "8080")
    gone = claim("path", "/c/srv/work/proj/released")
    cv.record_act(actor=agent, act="resource-released", conversation=c, about=[gone],
                  detail={})
    started = cv.record_act(actor=agent, act="execution-started", conversation=c,
                            execution="exe-ended", runtime="codex")
    claim("path", "/c/srv/work/proj/ended", execution="exe-ended", run=started)
    cv.record_act(actor=agent, act="result-returned", conversation=c, execution="exe-ended",
                  caused_by=started)
    claim("path", "/c/srv/work/proj/expired", ttl_s=1)
    claim("path", "/c/srv/work/proj/own", execution="exe-own")
    # A hand-started session's: told while its session is open, not once it has ended.
    claim("path", "/c/srv/work/proj/session-open", execution="S-open", session=True)
    claim("path", "/c/srv/work/proj/session-over", execution="S-over", session=True)
    cv.record_act(actor=agent, act="manual-session-ended", execution="S-over")
    claim("path", "/c/srv/work/proj/other-node", node="node-1")
    corpus.close()
    time.sleep(1.2)
    print("{}")


def note(root, workspace, execution):
    from mentis.operational import leases
    corpus = open_corpus(root)
    cv = brain(corpus).conversations
    # Python knows no nodes here: a lease on another node is left out of what it reads.
    said = leases.prompt_lines(cv, workspace=workspace, execution=execution)
    corpus.close()
    print(json.dumps(said))


if __name__ == "__main__":
    if sys.argv[1] == "note-seed":
        note_seed(sys.argv[2])
        sys.exit(0)
    if sys.argv[1] == "note":
        note(*sys.argv[2:5])
        sys.exit(0)
    {"seed": lambda: seed(sys.argv[2]),
     "run": lambda: run(sys.argv[2], sys.argv[3]),
     "race": lambda: race(*sys.argv[2:6])}[sys.argv[1]]()
