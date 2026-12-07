"""Python's side of `tests/artifacts.rs`: the agent door's `read_artifact` and `return_artifact`.

    python artifacts_side.py seed <brain dir>             a Conversation of work; prints its ids
    python artifacts_side.py run <brain dir> <steps.json> one answer per step

`seed` builds, through Mentis's own writers, what the reach rules read: an owner's request asked
with attachments, one named by id and one in a referenced Turn; work delegated two deep and picked
up; a finding; restricted work; another Conversation; a purged artifact, a missing blob, an image
over the read cap, and a deleted Turn's attachment.

`run` is `web._routes`' `/api/worker` write path for these ops: `opkeys.keyed` around
`worker._operate`, a refusal answered by `refusal.body` (op set by the door), an answer as
`json.dumps(value, default=str)` reads back. Ids and `seam._now` come from the step, so the Rust
side writes the same rows.
"""

from __future__ import annotations

import json
import os
import sys

from mentis import artifacts, opkeys, refusal, worker
from mentis.api import open_corpus
from mentis.conversation import text, versions
from mentis.sources import apply, latest, source_id
from mentis.spine import held, seam


def _pin(ids, at):
    ids = list(ids)
    seam._new_id = lambda prefix: ids.pop(0)        # noqa: E731
    seam._now = lambda: at                          # noqa: E731


PNG = b"\x89PNG\r\n\x1a\n"


def acquired(corpus, cv, root, owner):
    """Two swept collections: images, a text file, a PDF, an object since gone, a purged image,
    one whose blob is lost and one over the read cap. Returns the Admissions by name."""
    def declare(col, name):
        cv.record_act(actor=owner, act="source-collection-declared", about=[col],
                      because="a Bulk Source collection declared",
                      detail={"collection": col, "name": name, "connector": "filesystem",
                              "include": ["*"], "exclude": [], "declared_by": owner,
                              "declared_at": 1700000000.0, "written_by": None})

    def sweep(col, files, then=None):
        observed = []
        for obj, data, kind in files:
            digest, _ = held.put(root, data)
            observed.append({"object": obj, "state": "present", "retention": "held",
                             "digest": digest, "size": len(data), "payload_type": kind,
                             "encoding": None, "relations": []})
        source = source_id("filesystem", col)
        for batch in [observed] + ([observed[:then]] if then is not None else []):
            apply(corpus, cv, source=source, collection=col, connector="filesystem",
                  observations=batch, examined=lambda o: True, withheld=set(),
                  scope={"include": ["*"], "exclude": []}, act_detail={}, actor=owner,
                  observed_at=1700000000.0)
        return {o: e["id"] for o, e in latest(corpus, source).items()}

    declare("col-maps", "Maps é")
    now = sweep("col-maps", [
        ("map.png", PNG + b"the map", "image/png"),
        ("words.md", b"# words\n", "text/markdown"),
        ("paper.pdf", b"%PDF-1.7 paper", "application/pdf"),
        ("photo.jpg", b"\xff\xd8\xff photo", "text/plain"),
        ("purged.png", PNG + b"to be purged", "image/png"),
        ("lost.png", PNG + b"to be lost", "image/png"),
        ("huge.png", PNG + b"\0" * (artifacts.READ_IMAGE_MAX + 1), "image/png"),
        ("gone.png", PNG + b"going", "image/png"),
    ], then=7)
    artifacts.purge(corpus, cv, now["purged.png"], by=owner, because="the owner ended it")
    lost = corpus.read([now["lost.png"]])[0]["body"]["locator"]
    os.remove(held.path(root, held.digest_of(lost)))
    out = {"acq " + name.split(".")[0] + "_" + name.split(".")[1]: ref
           for name, ref in now.items()}
    # A collection never declared: it is named all the same.
    out["acq undeclared"] = sweep("col-undeclared", [
        ("loose.png", PNG + b"loose", "image/png")])["loose.png"]
    return out


def seed(root):
    corpus = open_corpus(root)
    surface = worker.Surface(root, corpus=corpus)
    cv = surface.cv
    owner = cv.create_participant("@brian")
    coach = cv.create_participant("@Coach")
    planner = cv.create_participant("@Planner")
    builder = cv.create_participant("@Builder")
    stranger = cv.create_participant("@Stranger")
    c1 = cv.open_conversation("Work", attributed_to=owner)
    c2 = cv.open_conversation("Elsewhere", attributed_to=owner)
    for p in (owner, coach, planner, builder, stranger):
        cv.join(p, c1, attributed_to=owner)
    cv.join(owner, c2, attributed_to=owner)

    def attach(cid, author, data, name, words, media=None, extra=()):
        digest, _ = held.put(root, data)
        view = artifacts.treatment(data, media)["view"]
        with corpus.atomic():
            adm = artifacts.admit_generated(
                corpus, digest, len(data), source=f"submission:{author}",
                door="human-ingress", name=name,
                media_type=media or "application/octet-stream", actor=author)
            turn = cv.say(cid, author, [text(words), *extra,
                                        {"type": "image" if view == "image" else "file",
                                         "ref": adm, "alt": name}])
            artifacts.record_generated(
                corpus, cv, adm, act=artifacts.SUBMITTED, actor=author,
                conversation=cid, turn=turn,
                because="attached by its author to this Turn",
                detail={"digest": digest, "size": len(data), "claimed_name": name})
        return adm, turn

    named, _ = attach(c1, owner, PNG + b"named by id", "named.png", "an earlier shot")
    in_ref, ref_turn = attach(c1, owner, b"# notes\n", "notes.md", "the notes",
                              media="text/markdown")
    purged, _ = attach(c1, owner, b"purge me", "gone.txt", "soon gone")
    artifacts.purge(corpus, cv, purged, by=owner, because="the owner ended it")
    missing, _ = attach(c1, owner, b"lost bytes", "lost.txt", "lost")
    os.remove(held.path(root, held.digest_of(corpus.read([missing])[0]["body"]["locator"])))
    big, _ = attach(c1, owner, PNG + b"\0" * (artifacts.READ_IMAGE_MAX + 1), "big.png",
                    "a big one")
    html, _ = attach(c1, owner, b"<b>hi</b>", "page.html", "a page", media="text/html; x=1")
    blob, _ = attach(c1, owner, b"\xff\xfe\x00binary", "x.bin", "binary")
    asked, t1 = attach(c1, owner, PNG + b"article view", "article.png",
                       f"@Coach restore it, as in {named} and see #2",
                       extra=[{"type": "turn", "ref": ref_turn}])
    root_exp = cv.expect(t1, of=coach, kind="result", by=owner)
    elsewhere, _ = attach(c2, owner, b"elsewhere", "far.txt", "far away")
    deleted, t_del = attach(c1, owner, b"deleted", "del.txt", "to be deleted")
    versions.delete(cv, t_del, by=owner, because="never mind")

    # @Coach hands the plan to @Planner, who hands a part to @Builder; both return to their caller.
    def delegated(by, to, under, words):
        turn = cv.say(c1, by, [text(words)])
        child = cv.expect(turn, of=to, kind="result", by=by, caused_by=under,
                          detail={"returns_to": under})
        cv.record_act(actor=by, act="work-delegated", conversation=c1, turn=turn,
                      caused_by=under, about=[child])
        return child

    child = delegated(coach, planner, root_exp, "@Planner write the plan")
    grand = delegated(planner, builder, child, "@Builder build part one")
    # A finding, kept under the request, then picked up for @Builder.
    found_turn = cv.say(c1, coach, [text("found: the cache is stale")])
    finding = cv.expect(found_turn, of=None, kind="result", by=coach, caused_by=root_exp)
    cv.record_act(actor=coach, act="work-discovered", conversation=c1, turn=found_turn,
                  caused_by=root_exp, about=[finding])
    unpicked = cv.expect(found_turn, of=None, kind="result", by=coach, caused_by=root_exp)
    cv.record_act(actor=coach, act="work-discovered", conversation=c1, turn=found_turn,
                  caused_by=root_exp, about=[unpicked])
    hand = cv.say(c1, coach, [text("@Builder take the cache finding")])
    cv.assign(finding, builder, by=coach, detail={"picked_up_under": root_exp})
    cv.record_act(actor=coach, act="work-delegated", conversation=c1, turn=hand,
                  caused_by=root_exp, about=[finding])
    # The owner's second request, restricted; and a third, bounded to what it was made with.
    t2 = cv.say(c1, owner, [text("@Coach something private")])
    private = cv.expect(t2, of=coach, kind="result", by=owner)
    artifacts.restrict(cv, private, by=owner, because="the owner keeps it")
    t3 = cv.say(c1, owner, [text("@Stranger something else")])
    other = cv.expect(t3, of=stranger, kind="result", by=owner)
    t4 = cv.say(c1, owner, [text("@Stranger only this")])
    bounded = cv.expect(t4, of=stranger, kind="result", by=owner, detail={"reach": "work"})
    side = delegated(stranger, builder, other, "@Builder unrelated")
    # Governing material that draws on held artifacts: one standing and directing work, one
    # superseded, one that states rather than directs, and a link somebody ended.
    styled, _ = attach(c2, owner, b"house style", "style.md", "the style", media="text/markdown")
    extra, _ = attach(c2, owner, b"another reference", "ref.txt", "a reference")
    rule = corpus.create_and_establish(kind="conversation-instruction",
                                       body={"text": "follow the house style", "about": ""},
                                       attributed_to=owner)
    corpus.write(body={"role": "reference", "label": "the style"}, attributed_to=owner,
                 link={"from": rule, "to": styled, "relation": "draws-on"})
    corpus.write(body={"role": "example"}, attributed_to=owner,
                 link={"from": rule, "to": purged, "relation": "draws-on"})
    corpus.write(body={"role": "check", "label": ""}, attributed_to=owner,
                 link={"from": rule, "to": ref_turn, "relation": "draws-on"})
    ended = corpus.write(body={"role": "reference", "label": "old"}, attributed_to=owner,
                         link={"from": rule, "to": extra, "relation": "draws-on"})
    cv._end_link(ended, by=owner, because="no longer")
    candidate = corpus.write(kind="conversation-instruction",
                             body={"text": "not established", "about": ""},
                             attributed_to=owner)
    corpus.write(body={"role": "reference"}, attributed_to=owner,
                 link={"from": candidate, "to": extra, "relation": "draws-on"})
    # Acquired material, and a request asked with two pieces of it.
    swept = acquired(corpus, cv, root, owner)
    t6 = cv.say(c1, owner, [text("@Stranger look at these"),
                            {"type": "image", "ref": swept["acq map_png"]},
                            {"type": "file", "ref": swept["acq words_md"]}])
    sourced = cv.expect(t6, of=stranger, kind="result", by=owner, detail={"reach": "work"})
    corpus.close()
    print(json.dumps({
        **swept, "sourced": sourced,
        "owner": owner, "coach": coach, "planner": planner, "builder": builder,
        "stranger": stranger, "c1": c1, "c2": c2,
        "root": root_exp, "child": child, "grand": grand, "finding": finding,
        "unpicked": unpicked, "private": private, "other": other, "bounded": bounded,
        "side": side,
        "named": named, "in_ref": in_ref, "asked": asked, "purged": purged,
        "missing": missing, "big": big, "html": html, "blob": blob,
        "elsewhere": elsewhere, "deleted": deleted, "styled": styled, "extra": extra,
        "rule": rule, "candidate": candidate}))


def door(surface, corpus, op, args, grant):
    try:
        out = opkeys.keyed(corpus, surface.cv,
                           participant=grant.get("participant") or grant["instance"], op=op,
                           args=args, run=lambda call: worker._operate(surface, op, call, grant),
                           execution=grant.get("instance"), runtime=grant.get("runtime"))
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
        grant = {**s["grant"], "corpus": root}
        out.append(door(surface, corpus, s["op"], s["args"], grant))
    print(json.dumps(out))
    corpus.close()


def caretaker_seed(root):
    """Fixture only: native P2 tests run without a Python server or connector."""
    from mentis.api import create_corpus
    from mentis.bootstrap.baseline import OWNER_ABOUT
    from mentis.conversation import anchors
    from mentis.fluid import workspace_manifest as wm
    from mentis.conversation import erasure

    corpus = create_corpus(root)
    surface = worker.Surface(root, corpus=corpus)
    cv = surface.cv
    owner = cv.create_participant("@brian", about=OWNER_ABOUT)
    caretaker = cv.create_participant("@Steward")  # deliberately not an alias test
    ordinary = cv.create_participant("@Caretaker")
    persona = cv.define_persona("Steward", "The designated steward")
    designation = cv.designate_intake_carrier(caretaker, persona)
    a = cv.open_conversation("Source evidence", attributed_to=owner)
    b = cv.open_conversation("Authorized objective", attributed_to=owner)
    for cid in (a, b):
        for who in (owner, caretaker, ordinary):
            cv.join(who, cid, attributed_to=owner)

    def request(cid, who, words):
        turn = cv.say(cid, owner, [text(words)])
        return cv.expect(turn, of=who, kind="result", by=owner), turn

    objective, objective_turn = request(b, caretaker, "Investigate selected evidence")
    unrelated, unrelated_turn = request(b, ordinary, "Ordinary unrelated work")
    private, source_turn = request(a, ordinary, "Internal restricted work")
    # AN AGENT'S restriction of work (reach discipline): the Caretaker's awareness passes it.
    artifacts.restrict(cv, private, by=ordinary, because="internal restriction")
    # THE OWNER'S restriction (owner-marked confidentiality): it holds against the Caretaker.
    confidential, confidential_turn = request(a, ordinary, "Owner-confidential work")
    artifacts.restrict(cv, confidential, by=owner, because="owner: confidential")
    evidence = {}

    def returned(name, data, *, turn=source_turn, cid=a, restricted=True, under=None):
        got = artifacts.hold(corpus, cv, data, act=artifacts.RETURNED, actor=ordinary,
                             source="execution:source-run", door="agent-return",
                             execution="source-run", runtime="codex", conversation=cid,
                             turn=turn,
                             caused_by=under or (private if restricted else None),
                             claimed_name=name, claimed_media_type="text/plain")
        evidence[name] = got
        return got["admission"]

    returned("restricted", "Original evidence é — 完整\n".encode())
    returned("confidential", b"owner confidential evidence", turn=confidential_turn,
             under=confidential)
    returned("foreign", b"foreign unrestricted", restricted=False)
    returned("missing", b"missing evidence")
    returned("corrupt", b"corrupt evidence")
    returned("purged", b"purged evidence")
    returned("large-image", PNG + b"x" * (artifacts.READ_IMAGE_MAX + 1))
    # A genuine human-ingress attachment and its producing act.
    data = b"human attachment"
    digest, _ = held.put(root, data)
    adm = artifacts.admit_generated(corpus, digest, len(data), source="submission:owner",
                                   door="human-ingress", name="attachment.txt", actor=owner,
                                   media_type="text/plain")
    attached_turn = cv.say(a, owner, [text("Attached evidence"), {"type": "file", "ref": adm}])
    act = artifacts.record_generated(corpus, cv, adm, act=artifacts.SUBMITTED, actor=owner,
                                     conversation=a, turn=attached_turn, because="attachment",
                                     detail={"digest": digest, "size": len(data)})
    evidence["attachment"] = {"admission": adm, "act": act, "digest": digest, "size": len(data)}
    deleted_turn = cv.say(a, owner, [text("Deleted source")])
    returned("deleted-turn", b"held despite deleted source", turn=deleted_turn)
    versions.delete(cv, deleted_turn, by=owner, because="soft deletion")
    deleted_conv = cv.open_conversation("Soft deleted Conversation", attributed_to=owner)
    gone_turn = cv.say(deleted_conv, owner, [text("Soft deleted context")])
    returned("deleted-conversation", b"held in deleted Conversation", turn=gone_turn,
             cid=deleted_conv, restricted=False)
    # Historical soft-deleted Conversations remain readable; current Trash erases nothing.
    deletion = corpus.write(kind="deletion", body={"reason": "legacy soft deletion"},
                            attributed_to=owner)
    corpus.write(body={"reason": "legacy soft deletion"}, attributed_to=owner,
                 link={"from": deletion, "to": deleted_conv, "relation": "supersedes"})

    erased_conv = cv.open_conversation("Permanently erased", attributed_to=owner)
    erased_turn = cv.say(erased_conv, owner, [text("Erase this")])
    returned("erased", b"permanently erased bytes", turn=erased_turn,
             cid=erased_conv, restricted=False)
    cv.change_conversation_state(erased_conv, "trash", by=owner)
    erasure.delete(cv, erased_conv, by=owner, token=erasure.impact(cv, erased_conv)["token"])

    for name in ("missing", "corrupt"):
        path = held.path(root, evidence[name]["digest"])
        if name == "missing":
            os.remove(path)
        else:
            with open(path, "wb") as fh:
                fh.write(b"not the original")
    artifacts.purge(corpus, cv, evidence["purged"]["admission"], by=owner, because="purged")
    swept = acquired(corpus, cv, root, owner)

    def ref(kind, target, **more):
        return {"kind": kind, "ref": target,
                "provenance": {"source": {"kind": "evidence", "ref": source_turn},
                               "by": ordinary, **more}}

    workspace = wm.create(root, {"name": "Curated evidence", "objects": [
        ref("file", evidence["restricted"]["admission"]),
        ref("evidence", source_turn), ref("conversation", a),
        ref("participant", ordinary), ref("evidence", deleted_turn),
        ref("file", swept["acq words_md"]),
        ref("other", "uninterpreted external path"),
        ref("file", evidence["deleted-turn"]["admission"]),
    ]})["id"]
    for turn in (objective_turn, unrelated_turn):
        cv.record_act(actor=owner, act="agent-request-routed", conversation=b, turn=turn,
                      detail={"rule": "workspace", "digest": anchors.digest({
                          "from": ["workspace", workspace], "destination": None})})

    grants = {}
    for who, exp, turn, label in ((caretaker, objective, objective_turn, "caretaker"),
                                  (ordinary, unrelated, unrelated_turn, "ordinary")):
        execution = "p2-" + label
        run_id = cv.record_act(actor=who, act="execution-started", conversation=b,
                               turn=turn, caused_by=exp, execution=execution, runtime="codex")
        grants[label] = {"participant": who, "instance": execution, "runtime": "codex",
                         "scope": "worker", "expectation": exp, "conversation": b,
                         "run": run_id, "delivered": [], "operations": []}
    corpus.close()
    print(json.dumps({"owner": owner, "caretaker": caretaker, "ordinary": ordinary,
                      "designation": designation, "a": a, "b": b, "private": private,
                      "confidential": confidential,
                      "source_turn": source_turn, "deleted_turn": deleted_turn,
                      "deleted_conversation": deleted_conv, "evidence": evidence,
                      "grants": grants, "workspace": workspace, "acquired": swept}))


if __name__ == "__main__":
    {"seed": lambda: seed(sys.argv[2]),
     "caretaker-seed": lambda: caretaker_seed(sys.argv[2]),
     "run": lambda: run(sys.argv[2], sys.argv[3])}[sys.argv[1]]()
