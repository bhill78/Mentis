"""The other side of the governance routes' byte test: what Python answers for each case, on a
changed BRAIN-SEED.

    governance_side.py change <brain>              what `agent_reads_side.py change` writes, and what
                                                   these routes read on top of it
    governance_side.py wire <brain>                print every case as JSON, each with Python's answer
    governance_side.py grow-unrelated <brain> <n>  n unrelated Conversations and Turns

The Rust side answers each case through the route's handler and compares bytes, or shows it
forwarded. `mentis.web`'s own dispatch answers here: `_routes` for `/api/...` and `fluid_route` for
`/fluid/api/...`.
"""

import json
import pathlib
import sys
import types
import urllib.parse

HERE = pathlib.Path(__file__).resolve()
sys.path.insert(0, str(HERE.parents[3] / "mentis-ops" / "tests" / "support"))
sys.path.insert(0, str(HERE.parent))

import agent_reads_side  # noqa: E402
import object_reads_side  # noqa: E402
import python_side  # noqa: E402
from mentis import web, worker  # noqa: E402
from mentis.conversation import versions  # noqa: E402


def change(brain):
    agent_reads_side.change(brain)
    corpus, cv = python_side._open(brain)
    owner = cv.resolve_participant("@r1-owner")

    # -- Kinds that say how they are authored, and ones whose declaration can't be used ---------
    def kind(name, fields=("text",), **properties):
        corpus.define_kind(name, fields=list(fields), properties=properties, attributed_to=owner)

    kind("gov-declared", ["text", "about"], knowing="how", standing_apt=True, expects_falsifier=False,
         authoring={"section": "playbooks", "section_label": "  ", "placeable": "reference",
                    "persona_placeable": True, "basis": 1},
         form={"inputs": [{"name": "text", "type": "text", "weight": 1.5}]},
         meaning="Fixture — with a dash")
    kind("gov-labelled", knowing="that", authoring={"section": "rules", "door": "entry",
                                                    "placeable": False})
    kind("gov-own-label", authoring={"section": "my-own-section-2", "section_label": "Mine"})
    kind("gov-other-door", authoring={"section": "rules", "door": "persona"})
    kind("gov-start", authoring={"section": "start"})
    kind("gov-bad-section", authoring={"section": "Not A Section"})
    kind("gov-not-a-mapping", authoring=["section"])
    kind("gov-no-about", ["text"], knowing="how", standing_apt=True)

    # -- Subjects, as authored, folded, ended and deleted ---------------------------------------
    def said(words, about, name="rule", **fields):
        return corpus.write(kind=name, attributed_to=owner,
                            body={"text": words, "about": about, **fields})

    said("one", "  Release Gates ")
    said("two", "release gates")
    said("three", "RELEASE GATES", "gov-declared")
    said("four", "Straße")
    said("five", "STRASSE")
    said("six", "   ")
    said("seven", "ΑΣ — ας")
    said("eight", "alpha subject")
    said("nine", "zulu subject")
    said("ten", "deleted subject")
    gone = said("eleven", "deleted subject only")
    removed = versions.delete(cv, gone, by=owner)
    assert not removed.get("error"), removed
    earlier = said("twelve", "edited subject")
    later = said("twelve, again", "edited subject, renamed")
    corpus.write(body={"reason": "edit"}, attributed_to=owner,
                 link={"from": later, "to": earlier, "relation": corpus.superseding_relation()})
    corpus.write(kind="gov-no-about", attributed_to=owner, body={"text": "no subject field"})


def _state(brain):
    corpus, cv = python_side._open(brain)
    surface = worker.Surface(brain, corpus=corpus)
    return types.SimpleNamespace(corpus=corpus, cv=cv, brain=surface.brain, agents=None)


def _api(st, path, query):
    try:
        value = web._routes(st, path, urllib.parse.parse_qs(query), {}, "GET")
    except web._BadRequest as exc:
        return {"status": 400, "body": json.dumps({"error": str(exc), "kind": type(exc).__name__})}
    except Exception as exc:                              # noqa: BLE001
        return {"raises": f"{type(exc).__name__}: {exc}"}
    if value is None:
        return {"status": 404, "body": json.dumps({"error": "no such semantic surface"})}
    return {"status": 200, "body": json.dumps(value, default=str)}


def wire(brain):
    st = _state(brain)
    cases = []

    def api(route, path, sort, *queries):
        for query in queries:
            cases.append({"route": route, "path": path, "query": query, "sort": sort,
                          **_api(st, path, query)})

    def fluid(route, rest, sort, *queries):
        for query in queries:
            cases.append({"route": route, "path": "/fluid/api/" + rest, "query": query,
                          "sort": sort, **object_reads_side._fluid(st, rest, query)})

    register = ["", "kind=rule", "kind=lesson", "kind=persona", "kind=note", "kind=gov-declared",
                "kind=anchor", "state=standing", "state=history", "state=proposed",
                "state=recorded", "state=unknown", "q=rule", "q=standing+rule", "q=proposal",
                "q=nothing-says-this", "limit=1", "limit=3&kind=rule", "limit=1000",
                "cursor=start", "cursor=g1.2&limit=2", "cursor=0&limit=500",
                "cursor=g1.100000", "kind=+rule+&state=+standing+"]
    refused = ["state=nonsense", "kind=nonsense", "limit=0", "limit=1001", "limit=x", "limit=-1",
               "cursor=x", "cursor=g1.-1", "state=nonsense&limit=0", "kind=nonsense&limit=0",
               "limit=0&cursor=x"]
    api("governed", "/api/governed", "register", *register)
    api("governed", "/api/governed", "refused", *refused)
    api("governed", "/api/governed", "garbled", "q=%ff", "limit=%C2%B9")
    fluid("fluid-governed", "governed", "register", *register)
    fluid("fluid-governed", "governed", "refused", *refused)
    api("governance-authoring", "/api/governance/authoring", "listing", "", "kind=rule")
    fluid("fluid-governance-authoring", "governance/authoring", "listing", "")
    api("governance-subjects", "/api/governance/subjects", "subjects", "", "x=1")
    print(json.dumps({"cases": cases}))


def grow_unrelated(brain, count):
    object_reads_side.grow_unrelated(brain, count)


if __name__ == "__main__":
    command, brain = sys.argv[1], sys.argv[2]
    if command == "change":
        change(brain)
    elif command == "wire":
        wire(brain)
    elif command == "grow-unrelated":
        grow_unrelated(brain, int(sys.argv[3]))
    else:
        raise SystemExit(f"no command {command}")
