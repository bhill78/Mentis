"""The other side of the declare test: what `web/sources.py`'s `routes` answers to
`POST /api/sources/declare`, and what it records.

    source_declare_side.py declare <brain> <cases.json>   each body declared in order; prints the
                                                          answers (`json.dumps`) or what raised
    source_declare_side.py revise <brain> <cases.json>    each body revised (`COLLECTION`: the first
                                                          collection declared there; `GIT`: the
                                                          first Git one)
    source_declare_side.py post <brain> <path> <cases.json>  the same, to any Sources route
    source_declare_side.py acts <brain> [act]             every act of that name (a declaration by
                                                          default), its columns raw
"""

import json
import pathlib
import sqlite3
import sys
import types

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parents[3] / "mentis-rules" / "tests" / "support"))

import python_side  # noqa: E402


def declare(brain, cases):
    from mentis.web import sources as web_sources
    corpus, _ = python_side._open(brain)
    st = types.SimpleNamespace(corpus=corpus, answers_at="http://127.0.0.1:1")
    out = []
    for body in json.loads(pathlib.Path(cases).read_text(encoding="utf-8")):
        try:
            value = web_sources.routes(st, "/api/sources/declare", {}, body, "POST", None)
            out.append({"body": json.dumps(value, default=str)})
        except Exception as failure:  # noqa: BLE001  what is compared is that it failed
            out.append({"raises": type(failure).__name__})
    corpus.close()
    print(json.dumps(out))


def revise(brain, cases, path="/api/sources/revise-scope"):
    """Each body posted to `path` in order, `COLLECTION` naming the first collection declared
    here."""
    from mentis.web import sources as web_sources
    corpus, _ = python_side._open(brain)
    st = types.SimpleNamespace(corpus=corpus, answers_at="http://127.0.0.1:1")
    from mentis.sources import declarations
    named = {"COLLECTION": declarations(corpus)[0]["collection"]}
    gits = [d["collection"] for d in declarations(corpus) if d.get("connector") == "git"]
    if gits:
        named["GIT"] = gits[0]
    sqlites = [d["collection"] for d in declarations(corpus) if d.get("connector") == "sqlite"]
    if sqlites:
        named["SQLITE"] = sqlites[0]
    out = []
    for body in json.loads(pathlib.Path(cases).read_text(encoding="utf-8")):
        body = {k: (named.get(v, v) if isinstance(v, str) else v) for k, v in body.items()}
        try:
            value = web_sources.routes(st, path, {}, body, "POST", None)
            out.append({"body": json.dumps(value, default=str)})
        except Exception as failure:  # noqa: BLE001
            out.append({"raises": type(failure).__name__})
    corpus.close()
    print(json.dumps(out))


def acts(brain, act="source-collection-declared"):
    db = sqlite3.connect(pathlib.Path(brain, "corpus.db").resolve().as_uri() + "?mode=ro", uri=True)
    rows = db.execute("SELECT actor, act, because, about, detail FROM operational "
                      "WHERE act = ? ORDER BY seq", (act,)).fetchall()
    print(json.dumps([list(row) for row in rows]))


if __name__ == "__main__":
    what = sys.argv[1]
    if what == "declare":
        declare(sys.argv[2], sys.argv[3])
    elif what == "revise":
        revise(sys.argv[2], sys.argv[3])
    elif what == "post":
        revise(sys.argv[2], sys.argv[4], sys.argv[3])
    elif what == "acts":
        acts(sys.argv[2], *sys.argv[3:])
    else:
        raise SystemExit(f"no {what!r}")
