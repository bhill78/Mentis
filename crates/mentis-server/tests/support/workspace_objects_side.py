"""Python's side of `tests/workspace_objects.rs`: the agent door's `workspace_objects`.

    python workspace_objects_side.py world <brain dir>      routed work and workspaces; prints each
                                                            call with what Python's door answered
    python workspace_objects_side.py variants <brain dir>   manifest files, well formed and not;
                                                            prints how Python reads each

`world` builds through the real doors (`/fluid/api/requests`, `/api/worker`, the workspace and
Conversation writers) and asks every call over `/api/worker` with a real grant. The answers are
computed after the last change, so the Rust side reads the same Brain and the same files.

ONE THING IS REORDERED, and only this: the keys inside each curated reference. Python builds them
from a `frozenset`, whose order differs between its own processes; they are put in the order the
manifest's types declare, which is what Rust writes.
"""

from __future__ import annotations

import json
import pathlib
import sys
import threading
from http.server import ThreadingHTTPServer

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parents[4]))

import tests.conftest                                  # noqa: E402,F401  the owner's session
from mentis import artifacts                                       # noqa: E402
from mentis.conversation import versions                           # noqa: E402
from mentis.fluid import workspace_manifest as wm                  # noqa: E402
from mentis.fluid.inspect import brain_key                          # noqa: E402
from mentis.web import _Handler, _State, _surface, fixture         # noqa: E402
from mentis.sources import apply, latest, source_id                 # noqa: E402
from mentis.spine import held as blobs                              # noqa: E402
import mentis.web as web                                           # noqa: E402
from tests._loop import _answer, _continue, a_conversation, say    # noqa: E402
from tests.gravity_choice import owner_chooses                     # noqa: E402
from tests import test_workspace_objects as T                      # noqa: E402

ORDER = {"object": ("id", "kind", "ref", "curated", "observed", "provenance"),
         "provenance": ("brain", "by", "at", "source", "by_withheld", "brain_withheld"),
         "source": ("kind", "ref"),
         "observed": ("version", "at")}


def ordered(got: dict, order: str) -> dict:
    keys = ORDER[order]
    assert set(got) <= set(keys), (order, sorted(got))
    return {k: got[k] for k in keys if k in got}


def declared(reference: dict) -> dict:
    if "provenance" not in reference:
        return reference                  # withheld or missing: fixed order already
    out = ordered(reference, "object")
    p = ordered(out["provenance"], "provenance")
    if not p["source"].get("withheld"):
        p["source"] = ordered(p["source"], "source")
    out["provenance"] = p
    if "observed" in out:
        # insertion order already: version, then at
        assert list(out["observed"]) == [k for k in ORDER["observed"] if k in out["observed"]]
    return out


def serve(root):
    state = _State(root)
    web.dispatch_soon = lambda st, **kw: None
    handler = type("H", (_Handler,), {"state": state})
    httpd = ThreadingHTTPServer(("127.0.0.1", 0), handler)
    threading.Thread(target=httpd.serve_forever, daemon=True).start()
    return state, httpd


def world_of(root):
    built = fixture.build(root)
    state, httpd = serve(root)
    cv = state.cv
    steward = cv.create_participant("@Steward", about="carries what nobody was named for")
    persona = cv.define_persona("Steward", "Answer if you can; delegate if you should.")
    cv.designate_intake_carrier(steward, persona)
    return {"base": f"http://127.0.0.1:{httpd.server_address[1]}", "state": state, "cv": cv,
            "who": built["who"], "conversations": built, "sent": [], "root": root}, httpd


def world(root):
    w, httpd = world_of(root)
    cv, owner = w["cv"], w["who"]["@brian"]
    reference, a_workspace, routed = T.reference, T.a_workspace, T.routed
    calls = []

    def run_of(expectation, **kw):
        token = T.a_run(w, expectation, **kw)
        grant = w["state"].agents.authority.grant_for(token, w["state"].path)
        return token, grant

    def ask(label, token_grant, **args):
        calls.append((label, token_grant, args))

    def delegate(token, **kw):
        kw.setdefault("participant", w["agent"])
        status, handed = T.door(w, token, op="delegate", **kw)
        assert status == 200, handed
        return handed["expectation"]

    # -- every kind of reference, inside reach and outside it ------------------------------------
    outside = a_conversation(w, "Outside")
    theirs = say(w, outside, "Not for this run")["turn"]
    stranger = cv.create_participant("@Stranger")
    curator = cv.create_participant("@Curator")
    wide = a_workspace(w, reference("magnet", "mag-one"))
    first = routed(w, {"workspace": wide}, **T.coordinating(w))
    cid = first["route"]["conversation"]
    mine = say(w, cid, "A Turn here")["turn"]
    gone = say(w, cid, "Soon gone")["turn"]
    member = w["agent"]

    def attached(conversation, data):
        return artifacts.hold(cv.corpus, cv, data, act=artifacts.RETURNED, actor=w["agent"],
                              source="test", door="test", conversation=conversation)["admission"]

    here, there = attached(cid, b"here bytes"), attached(outside, b"there bytes")

    def swept(col, obj, data):
        """One acquired object, by the real sweep: read with `read_source` by any grant."""
        cv.record_act(actor=owner, act="source-collection-declared", about=[col],
                      because="a Bulk Source collection declared",
                      detail={"collection": col, "name": col, "connector": "filesystem",
                              "include": ["*"], "exclude": [], "declared_by": owner,
                              "declared_at": 1700000000.0, "written_by": None})
        digest, _ = blobs.put(cv.corpus.root, data)
        source = source_id("filesystem", col)
        apply(cv.corpus, cv, source=source, collection=col, connector="filesystem",
              observations=[{"object": obj, "state": "present", "retention": "held",
                             "digest": digest, "size": len(data),
                             "payload_type": "text/markdown", "encoding": {"text": True},
                             "relations": []}],
              examined=lambda o: True, withheld=set(), scope={"include": ["*"], "exclude": []},
              act_detail={}, actor=owner, observed_at=1700000000.0)
        return latest(cv.corpus, source)[obj]["id"]

    words = swept("col-refs", "notes/words.md", b"words of the folder")
    d12 = "0123456789ab"
    extractor = f"pdf-text@1.2+{d12}"
    objects = [
        reference("report", f"live:{mine}:key", source=("evidence", theirs), by=stranger,
                  brain=theirs, at=5),
        reference("evidence", mine, source=("conversation", cid), by=member, brain=mine, at=5.5),
        reference("evidence", f"brain:{mine}", source=("chat", outside), brain="nothing-held"),
        reference("evidence", f"live:{theirs}:key"),
        reference("evidence", f"brain:{theirs}"),
        reference("report", theirs),
        reference("report", gone, source=("other", f"see {theirs}")),
        reference("conversation", cid, source=("participant", member)),
        reference("chat", outside),
        reference("conversation", outside),
        reference("participant", member, source=("participant", curator)),
        reference("participant", curator),
        reference("file", here, source=("file", here), by=curator),
        reference("file", there, source=("image", there)),
        reference("image", f"live:{mine}:image"),
        reference("report", "adm-0123456789ab"),
        reference("evidence", f"{here}@{d12}[0:4]"),
        reference("evidence", f"{there}@{d12}~{extractor}/{d12}[2:9]{{page/1:3}}"),
        reference("other", f"see {theirs}", source=("other", "free words")),
        reference("magnet", "mag-two", source=("magnet", "mag-chosen"), brain=owner),
        reference("file", words, source=("file", words)),
        reference("evidence", f"{words}@{d12}[0:4]"),
        reference("evidence", first["post"], source=("report", first["post"])),
    ]
    objects[0]["observed"] = {"version": f"seen in {outside}"}
    objects[1]["observed"] = {"version": "v1", "at": 3}
    objects[7]["observed"] = {"at": 3.25}
    objects[0]["extraObject"] = {"nested": ["kept in the file", 1.5, None]}
    for o in objects:
        wm.add_object(root, wide, {"object": o})
    versions.delete(cv, gone, by=owner)
    parent_expectation = first["expectations"][0]
    parent = run_of(parent_expectation)
    child = run_of(delegate(parent[0], work="Do the part"))
    helper = cv.create_participant("@Helper")      # nobody delegates to whoever asked them
    grandchild = run_of(delegate(child[0], work="Do a smaller part", participant=helper))
    widened = run_of(delegate(parent[0], work="Another part", reach="conversation"))
    ask("the routed run", parent, workspace=wide)
    ask("a bounded child", child, workspace=wide)
    ask("a grandchild", grandchild, workspace=wide)
    ask("a child widened to the Conversation", widened, workspace=wide)
    elsewhere_grant = run_of(parent_expectation, conversation=outside)
    ask("a grant naming another Conversation", elsewhere_grant, workspace=wide)

    # -- selections ------------------------------------------------------------------------------
    chosen = a_workspace(w, *(reference("magnet", f"mag-{x}") for x in "abc"))
    a, b, c = (wm.object_id("magnet", f"mag-{x}") for x in "abc")
    picked = run_of(routed(w, {"workspace": chosen}, objects=[c, a])["expectations"][0])
    whole = run_of(routed(w, {"workspace": chosen})["expectations"][0])
    empty = run_of(routed(w, {"workspace": chosen}, objects=[])["expectations"][0])
    wm.remove_object(root, chosen, a)
    ask("a selection, one object since taken out", picked, workspace=chosen)
    ask("no selection", whole, workspace=chosen)
    ask("an empty selection", empty, workspace=chosen)
    ask("a selection's child", run_of(delegate(picked[0], work="Do it")), workspace=chosen)

    # -- routed to a destination -------------------------------------------------------------------
    over = a_workspace(w)
    destination = a_conversation(w, "Destination")
    held = say(w, destination, "In the destination")["turn"]
    wm.add_object(root, over, {"object": reference("evidence", held)})
    wm.add_object(root, over, {"object": reference("evidence", mine)})
    moved = routed(w, {"workspace": over}, destination={"conversation": destination})
    ask("a destination override", run_of(moved["expectations"][0]), workspace=over)
    through_magnet = a_workspace(w, reference("magnet", "mag-one"))
    by_magnet = routed(w, {"workspace": through_magnet},
                       destination={"magnet": T.a_magnet(w)})
    ask("a Magnet destination", run_of(by_magnet["expectations"][0]), workspace=through_magnet)
    ask("another workspace's run", parent, workspace=over)

    # -- the states a workspace can be in ---------------------------------------------------------
    lost = {}
    for state_ in ("deleted", "missing", "oversize", "listed"):
        wid = a_workspace(w, reference("magnet", "mag-one"))
        plain = routed(w, {"workspace": wid})["expectations"][0]
        sel = routed(w, {"workspace": wid},
                     objects=[wm.object_id("magnet", "mag-one")])["expectations"][0]
        lost[state_] = wid, run_of(plain), run_of(sel)
    folder = pathlib.Path(root) / "presentation" / wm.FOLDER
    wm.delete(root, lost["deleted"][0])
    (folder / f"{lost['missing'][0]}.json").unlink()
    (folder / f"{lost['oversize'][0]}.json").write_text(" " * (wm.MAX_BYTES + 1))
    (folder / f"{lost['listed'][0]}.json").write_text("[1, 2]")
    for state_, (wid, plain, sel) in lost.items():
        ask(state_, plain, workspace=wid)
        ask(f"{state_}, selected", sel, workspace=wid)

    # -- lineage: continuations and findings ------------------------------------------------------
    cont = a_workspace(w, reference("magnet", "mag-x"))
    begun = routed(w, {"workspace": cont}, **T.coordinating(w))
    again = T.a_continuation(w, begun["route"]["conversation"], begun["expectations"][0])
    ask("a continuation", run_of(again), workspace=cont)

    source = a_workspace(w, reference("magnet", "mag-one"))
    there_c = a_conversation(w, "Findings")
    plain = say(w, there_c, "Something else", action="ask-participant",
                **T.coordinating(w))["expectations"][0]
    finding = T.found_under(w, *T.a_coordinating_run(w, plain))
    ask("a finding nobody picked up", run_of(finding), workspace=source)
    routed_work = routed(w, {"workspace": source}, destination={"conversation": there_c},
                         **T.coordinating(w))["expectations"][0]
    token, _ = T.a_coordinating_run(w, routed_work)
    T.picked_up(w, token, finding)
    ask("picked-up work", run_of(finding), workspace=source)

    # -- what is refused before the workspace is looked at ----------------------------------------
    ask("an upper-case id", parent, workspace="wsp-UPPER")
    ask("a long id", parent, workspace="wsp-" + "a" * 61)
    ask("a path", parent, workspace="wsp-../x")
    ask("no id", parent)
    ask("a number", parent, workspace=7)
    ask("nothing routed from it", parent, workspace="wsp-nothing-here")
    ask("a run carrying no request", run_of(None), workspace=wide)

    out = []
    for label, (token, grant), args in calls:
        status, body = T.door(w, token, **args)
        if status == 200:
            body["objects"] = [declared(o) for o in body["objects"]]
        out.append({"label": label, "args": args, "status": status,
                    "brain": brain_key(w["state"].corpus),
                    "grant": {k: grant.get(k) for k in
                              ("scope", "instance", "participant", "runtime", "expectation",
                               "conversation")},
                    "body": json.dumps(body, default=str)})
    httpd.shutdown()
    state = w["state"]
    state.corpus.close()
    print(json.dumps(out))


def shown(got: dict) -> dict:
    if "unreadable" in got:
        return {"state": "unreadable"}
    if "deleted" in got:
        return {"state": "deleted", "deleted": got["deleted"]}
    if got["manifest"] is None:
        return {"state": "missing"}
    m = got["manifest"]
    return {"state": "held", "name": m["name"], "revision": m["revision"],
            "objects": [declared(o) for o in wm.curated_references(m)]}


def variants(root):
    folder = pathlib.Path(root) / "presentation" / wm.FOLDER
    folder.mkdir(parents=True, exist_ok=True)
    digest = "a" * 64

    def an_object(kind="magnet", ref="mag-one", source=("magnet", "mag-chosen"), **more):
        o = {"id": wm.object_id(kind, ref), "kind": kind, "ref": ref, "curated": True,
             "provenance": {"source": {"kind": source[0], "ref": source[1]}}}
        o.update(more)
        return o

    def base(wid):
        return {"format": wm.FORMAT, "schema_version": 1, "id": wid, "name": "Evidence",
                "revision": 1, "created": 1.5, "updated": 2, "objects": [an_object()],
                "ops": [["k", digest]]}

    changes = []

    def manifest(**changed):
        changes.append(lambda m: m.update(changed))

    def without(name):
        changes.append(lambda m: m.pop(name))

    def objects(*made):
        manifest(objects=list(made))

    manifest()
    manifest(extra={"nested": [1, 2.5, None, True, "x"]})
    manifest(layout=1)
    manifest(Layout=1)
    manifest(extra={"Presentation": 1})
    manifest(extra=[[[[[[1]]]]]])
    manifest(extra=[[[[[[[1]]]]]]])
    manifest(**{"1x": 1})
    manifest(**{"x" * 81: 1})
    manifest(**{f"e{i}": 1 for i in range(32)})
    manifest(**{f"e{i}": 1 for i in range(33)})
    manifest(extra="x" * 4094)
    manifest(extra="x" * 4095)
    manifest(extra="é" * 700)
    manifest(extra=float("nan"))
    manifest(extra=10 ** 400)
    manifest(format="other")
    manifest(schema_version=1.0)
    manifest(schema_version=True)
    manifest(schema_version=2)
    manifest(id="wsp-someone-else")
    for revision in (0, True, 2 ** 53, 2 ** 53 + 1, 1.0, "1", 10 ** 30):
        manifest(revision=revision)
    for name in ("", "n" * 200, "n" * 201, "é" * 200, "a\nb", "a\x7fb", 7):
        manifest(name=name)
    for created in (-1, True, 1e11, 1e12, float("inf"), "1", 0, 10 ** 400):
        manifest(created=created)
    without("updated")
    without("objects")
    without("ops")
    manifest(objects={})
    for ops in ([], [["k"]], [["k", "A" * 64]], [["", digest]], [["k" * 121, digest]],
                [["k", digest, 1]], ["k"], {}):
        manifest(ops=ops)
    for conversation in ("ent-abc", "wsp-abc", "a b", "x" * 81, None):
        manifest(conversation=conversation)
    objects(an_object(), an_object())
    objects(an_object(id="wob-0000000000000000"))
    objects(an_object(curated=1))
    objects(an_object(curated=False))
    objects(an_object(kind="thing"))
    objects("x")
    objects(*[an_object(ref=f"mag-{i}") for i in range(200)])
    objects(*[an_object(ref=f"mag-{i}") for i in range(201)])
    d12 = "0123456789ab"
    refs = {
        "magnet": ["mag-a", "mag-", "mag-" + "a" * 61, "mag-a.b", "ent-0123456789"],
        "conversation": ["ent-abc", "wsp-abc", "a.b", " a", "a "],
        "participant": ["ent-abc", "a:b"],
        "file": ["adm-01234567", "adm-0123456", "adm-0123456G", "live:a:b", "live::b",
                 "live:a:", "live:a", "ent-01234567", "live:a:b:c"],
        "image": ["adm-01234567", "ent-01234567"],
        "report": ["ent-01234567", "ent-0123456", "ent-" + "a" * 77, "adm-01234567",
                   "brain:ent-1"],
        "evidence": [f"adm-01234567@{d12}[0:1]", f"adm-01234567@{d12}[1:1]",
                     f"adm-01234567@{d12}[01:2]", f"adm-01234567@{d12}[0:1]{{a/1:b}}",
                     f"adm-01234567@{d12}~x@1+{d12}/{d12}[0:1]{{a/1:b}}",
                     f"adm-01234567@{d12}~x@1+{d12}/{d12}[0:1]",
                     f"adm-01234567@{d12}~X@1+{d12}/{d12}[0:1]{{a/1:b}}",
                     f"adm-01234567@{d12}~x@1+{d12}/{d12}[0:1]{{a:b}}",
                     f"adm-01234567@{d12}~x@1+{d12}/{d12}[0:1]{{a/1:b c}}",
                     f"adm-01234567@{d12}~x@1+{d12}/{d12}[5:10]{{a.b-c/12:é}}",
                     "ent-01234567", "brain:ent-1", "brain:", "brain:a b", "words"],
        "other": ["anything at all", "x" * 1000, "x" * 1001, "tab\there", "é", " x"],
    }
    for kind, each in refs.items():
        for ref in each:
            objects(an_object(kind, ref))
            objects(an_object(source=(kind, ref)))
    for provenance in ({}, None, {"source": None}, {"source": {"kind": "magnet"}},
                       {"source": {"kind": "magnet", "ref": "mag-a", "more": 1}},
                       {"source": {"kind": "magnet", "ref": "mag-a", "theme": 1}}):
        objects(an_object(provenance=provenance))
    for name, values in (("brain", ["ent-1", "a b", "", 1, "x" * 81, "a.b:c-d_e"]),
                         ("by", ["ent-1", "a.b", None]),
                         ("at", [0, 2.5, -1, "1", True, None]),
                         ("resolved", [1]), ("more", [{"a": 1}])):
        for value in values:
            o = an_object()
            o["provenance"][name] = value
            objects(o)
    for observed in ({}, None, {"version": ""}, {"version": "v" * 200}, {"version": "v" * 201},
                     {"at": 1}, {"at": -1}, {"version": "v", "at": 1.5, "more": 1},
                     {"at": 2, "version": "v"}, {"more": 1}, {"version": None}):
        objects(an_object(observed=observed))

    def tombstone(**changed):
        def change(m):
            for k in ("name", "revision", "created", "updated", "objects"):
                m.pop(k)
            m["deleted"] = 5
            m.update(changed)
        changes.append(change)

    tombstone()
    tombstone(deleted=5.5, kept={"a": 1})
    tombstone(deleted=-1)
    tombstone(name="x")
    tombstone(conversation="ent-1")
    tombstone(ops=1)

    out = []
    for i, change in enumerate(changes):
        wid = f"wsp-v{i:04}"
        m = base(wid)
        change(m)
        path = folder / f"{wid}.json"
        path.write_text(json.dumps(m, ensure_ascii=False, indent=1), encoding="utf-8")
        out.append({"id": wid, "says": json.dumps(shown(wm.workspace(root, wid)))})
    # Files that are not a manifest at all.
    for i, raw in enumerate((b"{not json", b"\xff\xfe", b"[]", b"1", b"",
                             "﻿{}".encode(), b'{"a": "\\ud800"}')):
        wid = f"wsp-raw{i}"
        (folder / f"{wid}.json").write_bytes(raw)
        out.append({"id": wid, "says": json.dumps(shown(wm.workspace(root, wid)))})
    out.append({"id": "wsp-absent", "says": json.dumps(shown(wm.workspace(root, "wsp-absent")))})
    print(json.dumps(out))


if __name__ == "__main__":
    {"world": world, "variants": variants}[sys.argv[1]](sys.argv[2])
