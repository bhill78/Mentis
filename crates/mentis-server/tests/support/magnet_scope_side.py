"""Python's side of `tests/magnet_scope.rs`: a Magnet world built as `tests/test_magnet_scope.py`
builds it (a real committed collection batch, a real managed exchange through the request door),
with acquired collections (configured, opened by the owner for one exchange, and neither), a
forged authorization and an exchange asked on a decision form; then `mentis.magnet.scope.why_not`
asked of a matrix of calls under several grants. Prints the cases and Python's answers as JSON,
and leaves the Brain closed for Rust to open. With a second path, the Brain is first copied there
as it stood before Python decided anything, so Rust writes its own outside-read notes.

Usage: magnet_scope_side.py <root> [<pristine copy>]
"""
from __future__ import annotations

import json
import os
import pathlib
import shutil
import sqlite3
import sys
import uuid

import tests.conftest  # noqa: F401  -- the suite's owner credential, as the door expects it
from mentis import worker
from mentis.conversation import text as text_part
from mentis.conversation.owner import _owner
from mentis.fluid import commands, message_context as MC
from mentis.fluid.inspect import brain_key
from mentis.magnet import scope as S
from mentis.sources import apply, latest, source_id
from mentis.spine import held
from mentis.web import _surface, dispatch as D, fixture
from tests.test_magnet_activation import MAGNET, World, artifact_of, ask_commit, define_from
from tests.test_magnet_scope import CONFIGURED_COLLECTION, elsewhere, exchange


REPO = pathlib.Path(__file__).resolve().parents[4]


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


FORM = ('When may it start?\n\n```form version=1 name=cutover\n'
        'when: text "When?" required\n```')
OPENED = "col-opened"
UNRELATED = "col-unrelated"
PNG = b"\x89PNG\r\n\x1a\n"


def acquire(w):
    """Three declared and swept collections: the configured one, one the owner opens for one
    exchange, and one nobody does. Each holds an image and a text file; the configured one also an
    object since gone. Returns the Admissions by name."""
    refs = {}
    for col, name in ((CONFIGURED_COLLECTION, "Configured"), (OPENED, "Opened"),
                      (UNRELATED, "Unrelated")):
        w.cv.record_act(
            actor=w.owner, act="source-collection-declared", about=[col],
            because="a Bulk Source collection declared",
            detail={"collection": col, "name": name, "connector": "filesystem",
                    "include": ["*"], "exclude": [], "declared_by": w.owner,
                    "declared_at": 1700000000.0, "written_by": None})
        observed = []
        for obj, data, kind in (("pictures/map.png", PNG + col.encode(), "image/png"),
                                ("notes/a.md", b"words of " + col.encode(), "text/markdown"),
                                ("gone.md", b"going " + col.encode(), "text/markdown")):
            digest, _ = held.put(w.corpus.root, data)
            observed.append({"object": obj, "state": "present", "retention": "held",
                             "digest": digest, "size": len(data), "payload_type": kind,
                             "encoding": {"text": True} if "markdown" in kind else None,
                             "relations": []})
        source = source_id("filesystem", col)
        for batch in (observed, observed[:2]):
            apply(w.corpus, w.cv, source=source, collection=col, connector="filesystem",
                  observations=batch, examined=lambda o: True, withheld=set(),
                  scope={"include": ["*"], "exclude": []}, act_detail={}, actor=w.owner,
                  observed_at=1700000000.0)
        now = latest(w.corpus, source)
        first = {}
        for e in w.corpus.admissions_from(source):
            first.setdefault(e["body"]["envelope"]["bulk_source"]["object"], e["id"])
        label = col[4:]
        refs[f"{label} image"] = now["pictures/map.png"]["id"]
        refs[f"{label} text"] = now["notes/a.md"]["id"]
        refs[f"{label} gone"] = now["gone.md"]["id"]
        refs[f"{label} gone, as it was"] = first["gone.md"]
    return refs


def authorizations(w, ex, forged, agent):
    """The owner opens one collection and the runtime's search for `ex`; on `forged` stand only
    acts that open nothing: an execution's, an agent's, and the owner's naming too much."""
    S.authorize(w.state, MAGNET, turn=ex["turn"], by=w.owner, op="open-for-one",
                opens=[{"kind": "collection", "collection": f" {OPENED} "},
                       {"kind": "runtime-web-search"}])
    detail = {"magnet": MAGNET, "turn": forged["turn"], "exchange": forged["turn"],
              "opens": [{"kind": "collection", "collection": OPENED}]}
    w.cv.record_act(actor=w.owner, act=S.AUTHORIZED, conversation=w.cid, turn=forged["turn"],
                    execution="exe-forged", runtime="claude", detail=detail)
    w.cv.record_act(actor=agent, act=S.AUTHORIZED, conversation=w.cid, turn=forged["turn"],
                    detail=detail)
    w.cv.record_act(actor=w.owner, act=S.AUTHORIZED, conversation=w.cid, turn=forged["turn"],
                    detail={**detail, "opens": [{"kind": "collection", "collection": OPENED,
                                                 "and": "more"}]})


def question_of_a_form(surface, w, ex, run):
    """A question the exchange's run asks the owner: an expectation asked on the form's post."""
    grant = {"scope": "worker", "instance": "exe-conversation", "participant": ex["agent"],
             "runtime": "claude", "expectation": ex["expectation"], "conversation": w.cid,
             "run": run, "operations": ["request_decision"], "corpus": w.state.path}
    worker._operate(surface, "request_decision",
                    {"questions": [{
                        "question": "Which row?", "because": "two rows fit the words",
                        "options": [{"label": "The first", "consequence": "it is read"},
                                    {"label": "The second", "consequence": "it is read"}],
                        "presentation": {"version": 1, "type": "choice", "scope": "this answer",
                                         "stages": ["design"], "primary": None,
                                         "primary_reason": "nothing to show yet"}}]}, grant)
    asked = [a for a in w.corpus.operational(act="expectation-recorded")
             if (a.get("detail") or {}).get("form")]
    return asked[-1]["id"]


def copied(root, to):
    shutil.copytree(root, to, ignore=shutil.ignore_patterns("corpus.db*"))
    source = sqlite3.connect(os.path.join(root, "corpus.db"))
    target = sqlite3.connect(os.path.join(to, "corpus.db"))
    with target:
        source.backup(target)
    target.execute("PRAGMA journal_mode=WAL")
    target.close()
    source.close()


def main(root, pristine=None):
    w = build(root)
    away = elsewhere(w)
    mine = w.cv.say(w.cid, w.owner, [text_part("a post in the Magnet's own Conversation")])
    topic = w.cv.open_topic(w.cid, "a Topic of the Magnet's Conversation")
    ex = exchange(w)
    picked = w.cv.say(w.cid, w.owner, [text_part("the row I mean")])
    selected = exchange(w, selector=selector_for(w, picked))
    blocks = {name: w.cv.say(where, who, [text_part(FORM)])
              for name, where, who in (("own form", w.cid, w.owner),
                                       ("other form", away["conversation"], away["participant"]))}
    acquired = acquire(w)
    opening = exchange(w, words="and the other folder?")
    forged = exchange(w, words="and again?")
    authorizations(w, opening, forged, ex["agent"])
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
        "authorized": {"scope": "magnet:" + MAGNET, "expectation": opening["expectation"]},
        "authorized-synthesis": {"scope": "magnet-synthesis:" + MAGNET,
                                 "expectation": opening["expectation"]},
        "forged": {"scope": "magnet:" + MAGNET, "expectation": forged["expectation"]},
        # A definition `mentis.magnet.read` calls Unreadable (a renderer no build draws), naming
        # this Magnet's own Conversation and sources: it reaches nothing.
        "unreadable-magnet": {"scope": "magnet:mag-unreadable0", "expectation": None},
    }
    unreadable = json.loads(w.definition_path.read_text(encoding="utf-8"))
    unreadable.update(id="mag-unreadable0", presentation={"renderer": "nope"},
                      conversation=w.cid)
    (w.definition_path.parent / "mag-unreadable0.json").write_text(
        json.dumps(unreadable), encoding="utf-8")
    # TEST's Brain's own Magnet definitions (crates/mentis-ops/tests/fixtures/test-brain-magnets):
    # each as it is, under its own id with no request (its Conversation and collections are not in
    # this world), and each moved into this world (its id `mag-real-<i>`, this Magnet's
    # Conversation, the configured collection added to its own sources) under this Magnet's
    # exchange. Every call of the matrix is asked under both.
    real = sorted((REPO / "crates" / "mentis-ops" / "tests" / "fixtures"
                   / "test-brain-magnets").glob("mag-*.json"))
    for i, path in enumerate(real):
        (w.definition_path.parent / path.name).write_bytes(path.read_bytes())
        grants[f"real {path.stem}"] = {"scope": "magnet:" + path.stem, "expectation": None}
        moved = json.loads(path.read_text(encoding="utf-8"))
        moved.update(id=f"mag-real-{i}", conversation=w.cid,
                     sources=[*moved.get("sources", ()),
                              {"kind": "file", "collection": CONFIGURED_COLLECTION}])
        (w.definition_path.parent / f"mag-real-{i}.json").write_text(
            json.dumps(moved), encoding="utf-8")
        grants[f"real-moved {path.stem}"] = {"scope": f"magnet:mag-real-{i}",
                                              "expectation": ex["expectation"]}
    for g in grants.values():
        g["run"] = "opr-" + uuid.uuid4().hex[:12]
    # The exchange grants' runs, started as a dispatch records them (one execution per grant name,
    # `exe-<name>`), so a write that checks its run's identity (`respond`) finds it.
    asking = {e["expectation"]: e["turn"] for e in (ex, selected, opening, forged)}
    for gname in ("conversation", "selected", "synthesis", "authorized"):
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
    refs.update(acquired)
    refs.update(blocks)
    surface = _surface(w.state)
    grants["form"] = {"scope": "magnet:" + MAGNET, "run": grants["conversation"]["run"],
                      "expectation": question_of_a_form(surface, w, ex,
                                                        grants["conversation"]["run"])}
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
    reads = ("sources", "source_history", "source_links", "read_source", "search_sources")
    named = [{}, {"collection": CONFIGURED_COLLECTION}, {"collection": f"  {OPENED}  "},
             {"collection": OPENED}, {"collection": UNRELATED}, {"collection": "it's \"odd\""},
             {"collection": ""}, {"collection": 5}, {"collections": [CONFIGURED_COLLECTION]},
             {"ref": "  "}, {"ref": 7}]
    named += [{"ref": r} for r in refs.values()]
    named += [{"collection": UNRELATED, "ref": acquired["configured text"]}]
    calls += [(op, args) for op in reads for args in named]
    if pristine:
        copied(root, pristine)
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
    main(*sys.argv[1:3])
