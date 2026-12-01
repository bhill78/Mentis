"""Python's side of `tests/magnet_scope.rs`: a Magnet world built as `tests/test_magnet_scope.py`
builds it (a real committed collection batch, a real managed exchange through the request door),
then `mentis.magnet.scope.why_not` asked of a matrix of calls under several grants. Prints the
cases and Python's answers as JSON, and leaves the Brain closed for Rust to open.

Usage: magnet_scope_side.py <root>
"""
from __future__ import annotations

import json
import sys
import uuid

import tests.conftest  # noqa: F401  -- the suite's owner credential, as the door expects it
from mentis.conversation import text as text_part
from mentis.conversation.owner import _owner
from mentis.fluid import commands, message_context as MC
from mentis.fluid.inspect import brain_key
from mentis.magnet import scope as S
from mentis.web import _surface, dispatch as D, fixture
from tests.test_magnet_activation import MAGNET, World, artifact_of, ask_commit, define_from
from tests.test_magnet_scope import CONFIGURED_COLLECTION, elsewhere, exchange


def build(root):
    fixture.build(root)
    w = World(root)
    import mentis.web as web
    web.dispatch_soon = lambda st, **kw: None
    raw = artifact_of(w, op="scope-batch")
    define_from(w, raw)
    answer = ask_commit(w, raw)["body"]
    assert answer["state"] == "complete", answer
    w.batch = answer["artifact"]
    w.cid = answer["conversation"]
    w.owner = _owner(w.cv)
    config = json.loads(w.definition_path.read_text(encoding="utf-8"))
    config["sources"] = [*config.get("sources", ()),
                         {"kind": "file", "collection": CONFIGURED_COLLECTION}]
    w.define(config)
    return w


def selector_for(w, post):
    from mentis.conversation.versions import lineage
    line = lineage(w.corpus, post)
    digest = MC.digest(line["current"]["body"].get("parts") or [])
    return {"version": 1, "mode": "ordinary", "perspective": None,
            "configuration_digest": MC.digest(MC.definition_body(
                commands._magnet_config(w.state, MAGNET))),
            "references": [{"kind": "post", "ref": post, "version": line["current"]["id"],
                            "digest": digest}]}


def anchors_for(w, mine, other):
    """Anchors a reaction may name: on a post of the Magnet's own Conversation (also spaced), on
    a post of another Conversation, and an anchor-Kind entry in no Turn."""
    from mentis.conversation import anchors as A
    from mentis.conversation.versions import lineage
    out = []
    for i, post in enumerate((mine, other)):
        vid = lineage(w.corpus, post)["current"]["id"]
        made = A.create_anchor(w.cv, {"version": vid, "type": "version", "op": f"anc-{i}"},
                               by=w.owner)
        out.append(made["anchor"])
    out.append(f" {out[0]}	")
    out.append(w.corpus.write(kind=A.ANCHOR, body={"selector": {}}, attributed_to=w.owner))
    return out


def main(root):
    w = build(root)
    away = elsewhere(w)
    mine = w.cv.say(w.cid, w.owner, [text_part("a post in the Magnet's own Conversation")])
    topic = w.cv.open_topic(w.cid, "a Topic of the Magnet's Conversation")
    ex = exchange(w)
    picked = w.cv.say(w.cid, w.owner, [text_part("the row I mean")])
    selected = exchange(w, selector=selector_for(w, picked))
    in_scope_participants = w.cv.participants(w.cid)
    anchors = anchors_for(w, mine, away["post"])
    batch = w.batch["ref"]
    grants = {
        "conversation": {"scope": D._magnet_scope(ex["managed"]), "expectation": ex["expectation"]},
        "selected": {"scope": "magnet:" + MAGNET, "expectation": selected["expectation"]},
        "synthesis": {"scope": "magnet-synthesis:" + MAGNET, "expectation": ex["expectation"]},
        "no-request": {"scope": "magnet:" + MAGNET, "expectation": None},
        "unknown-magnet": {"scope": "magnet:mag-nothinghere", "expectation": ex["expectation"]},
        "no-id": {"scope": "magnet:", "expectation": ex["expectation"]},
        "bad-id": {"scope": "magnet-synthesis:not an id", "expectation": ex["expectation"]},
    }
    for g in grants.values():
        g["run"] = "opr-" + uuid.uuid4().hex[:12]
    # The exchange grants' runs, started as a dispatch records them (one execution per grant name,
    # `exe-<name>`), so a write that checks its run's identity (`respond`) finds it.
    asking = {ex["expectation"]: ex["turn"], selected["expectation"]: selected["turn"]}
    for gname in ("conversation", "selected", "synthesis"):
        g = grants[gname]
        g["run"] = w.cv.record_act(actor=ex["agent"], act="execution-started",
                                   conversation=w.cid, turn=asking[g["expectation"]],
                                   execution=f"exe-{gname}", runtime="claude",
                                   caused_by=g["expectation"])
    refs = {
        "own conversation": w.cid, "own post": mine, "asking turn": ex["turn"],
        "own topic": topic, "picked post": picked, "batch": batch, "magnet id": MAGNET,
        "other conversation": away["conversation"], "other post": away["post"],
        "other participant": away["participant"], "expectation": ex["expectation"],
        "made-up adm": "adm-" + "0" * 12, "made-up entry": "ent-" + "0" * 12,
        "spaced own post": f"  {mine}\t", "empty": "", "quoted": "it's \"odd\"",
    }
    refs.update({f"participant {i}": p for i, p in enumerate(in_scope_participants)})
    calls = [("kinds", {}), ("capabilities", {}), ("check_rendering", {"parts": []}),
             ("claim_resource", {"kind": "port", "name": 1}), ("resources", {}),
             ("orient", {}), ("orient", {"conversation": w.cid}),
             ("orient", {"conversation": f" {w.cid} "}),
             ("orient", {"conversation": away["conversation"]}),
             ("history", {}), ("history", {"set": "opr-x"}), ("history", {"participant": "x"}),
             ("history", {"conversation": w.cid}),
             ("history", {"conversation": away["conversation"]}),
             ("resolve", {}), ("resolve", {"ref": 5}), ("read_artifact", {}),
             ("find", {"text": "anything"}), ("delegate", {}), ("brief", {}),
             ("sources", {}), ("react", {"anchor": "anc-x", "reaction": "+1"}),
             *[("react", {"anchor": a, "reaction": "+1"}) for a in anchors],
             ("respond", {"text": "words"}), ("answer", {"post": ex["turn"]})]
    for r in refs.values():
        calls += [("resolve", {"ref": r}), ("history", {"turn": r}),
                  ("read_artifact", {"ref": r}), ("respond", {"results": [r]}),
                  ("respond", {"parts": [{"type": "artifact", "ref": r}]}),
                  ("request_input", {"post": r}), ("request_decision", {"on": r}),
                  ("record_discovered_work", {"regarding": r}), ("anchor", {"version": r})]
    surface = _surface(w.state)
    cases = []
    for gname, g in grants.items():
        grant = {**g, "instance": "magnet-run", "participant": ex["agent"], "runtime": "claude"}
        confined = S.parsed(g["scope"])
        for op, args in calls:
            why = S.why_not(surface, confined, grant, op, args)
            cases.append({"grant": gname, "scope": g["scope"], "expectation": g["expectation"],
                          "run": g["run"], "op": op, "args": args, "python": why})
    key = brain_key(w.corpus)
    w.stop()
    w.state.agents.close()
    w.corpus.close()
    print(json.dumps({"cases": cases, "agent": ex["agent"], "brain": key,
                      "grants": grants, "refs": refs,
                      "anchors": anchors}))


if __name__ == "__main__":
    main(sys.argv[1])
