"""The other side of the Source reads' byte test: what Python's door gives `json.dumps` for each
`sources` case, on a changed BRAIN-SEED that holds declared collections, sweeps and a revision.

    source_reads_side.py change <brain>      declare collections and record sweeps, by the real
                                             write paths (`lifecycle.declare`'s act shape and
                                             `mentis.sources.apply`)
    source_reads_side.py change-bad <brain>  the same, plus declarations Python's reads raise on
    source_reads_side.py wire <brain>        print every case as JSON: op, args, then body or raises
    source_reads_side.py wire-bad <brain>    the bad seed's cases

The Rust side answers each case with `source_reads::read` and compares bytes, or shows it
forwarded. Cases in `forward` are ones the door has to hand on whatever Python makes of them.
"""

import json
import pathlib
import sys

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parents[3] / "mentis-ops" / "tests" / "support"))
sys.path.insert(0, str(pathlib.Path(__file__).resolve().parents[3] / "mentis-rules" / "tests" / "support"))

from agent_reads_side import AT  # noqa: E402
import python_side  # noqa: E402
from mentis import artifacts, worker  # noqa: E402
from mentis.sources import apply, latest, record_revision, source_id  # noqa: E402
from mentis.sources import extract as X  # noqa: E402
from mentis.sources.extract import config, store  # noqa: E402
from mentis.spine import held  # noqa: E402


def _declare(cv, owner, col, name, connector, include, exclude, options=None):
    """`lifecycle.declare`'s act, by hand: a declaration is an ordinary act the reads only read."""
    detail = {"collection": col, "name": name, "connector": connector,
              "include": include, "exclude": exclude,
              **({"options": options} if options else {}),
              "declared_by": owner, "declared_at": AT, "written_by": None}
    cv.record_act(actor=owner, act="source-collection-declared", about=[col],
                  because="a Bulk Source collection declared", detail=detail)


def change(brain):
    corpus, cv = python_side._open(brain)
    owner = cv.resolve_participant("@r1-owner")

    def present(obj, data, payload_type="text/plain", text=True, native=None, relations=None):
        digest, _ = held.put(corpus.root, data)
        out = {"object": obj, "state": "present", "retention": "held", "digest": digest,
               "size": len(data), "payload_type": payload_type,
               "encoding": ({"text": True} if text else None),
               "relations": relations or []}
        if native is not None:
            out["native"] = native
        return out

    def sweep(col, connector, observations, withheld=(), scope=None):
        apply(corpus, cv, source=source_id(connector, col), collection=col, connector=connector,
              observations=observations, examined=lambda o: True, withheld=set(withheld),
              scope=scope or {"include": ["*"], "exclude": ["*.tmp"]},
              act_detail={}, actor=owner, observed_at=AT)

    # A folder with history: two sweeps, a scope revision between them, a change, an absence and
    # a withheld object; a link relation and a non-ASCII key for the filters.
    _declare(cv, owner, "col-docs", "Docs", "filesystem", ["*"], ["*.tmp"])
    sweep("col-docs", "filesystem", [
        present("notes/a.md", b"alpha body\n", relations=[
            {"rel": "links-to", "syntax": "markdown", "authored": "./b.md",
             "resolution": "in-collection", "resolved": "notes/b.md"}]),
        present("notes/b.md", "café bytes ü\n".encode("utf-8")),
        present("bin/run.exe", b"\x00\x01\x02\x03", payload_type="application/octet-stream",
                text=False),
        present("old/c.md", b"old\n"),
        present("café/menü.md", "menü\n".encode("utf-8")),
    ])
    record_revision(corpus, cv, "col-docs", include=["*.md", "bin/*"], exclude=[], by=owner)
    sweep("col-docs", "filesystem", [
        present("notes/a.md", b"alpha body, changed\n", relations=[
            {"rel": "links-to", "syntax": "markdown", "authored": "./b.md",
             "resolution": "in-collection", "resolved": "notes/b.md"}]),
        present("notes/b.md", "café bytes ü\n".encode("utf-8")),
        present("bin/run.exe", b"\x00\x01\x02\x03", payload_type="application/octet-stream",
                text=False),
        present("café/menü.md", "menü\n".encode("utf-8")),
    ], withheld=["big/h.zip"], scope={"include": ["*.md", "bin/*"], "exclude": []})

    # Declared and never swept.
    _declare(cv, owner, "col-empty", "Empty", "filesystem", ["*"], [])

    # A feed: objects read as their recorded `native.label`.
    _declare(cv, owner, "col-feed", "Feed", "rss-atom", ["*"], [],
             options={"feeds": ["https://example.com/feed.xml"], "since": ""})
    sweep("col-feed", "rss-atom", [
        present("feedslug/0123456789abcdef", b"an entry body\n", native={"label": "An Entry Title"}),
        present("feedslug/fedcba9876543210", b"another entry\n"),
    ])

    # A connector the registry doesn't know: objects read as their keys.
    _declare(cv, owner, "col-odd", "Odd", "no-such-connector", ["*"], [])
    sweep("col-odd", "no-such-connector", [present("thing/1", b"odd\n")])

    # A repository: internal keys beside tree paths, and a blob sharing a file's bytes.
    _declare(cv, owner, "col-repo", "Repo", "git", ["*"], [],
             options={"ref": "main", "commits": 10})
    blob, _ = held.put(corpus.root, b"print('hi')\n")
    sweep("col-repo", "git", [
        {"object": ".git/commits/" + "c" * 40, "state": "present", "retention": "held",
         "digest": held.put(corpus.root, b"commit bytes\n")[0], "size": 13,
         "payload_type": "text/plain", "encoding": {"text": True}, "relations": [],
         "native": {"commit": "c" * 40, "label": "a commit"}},
        {"object": "src/main.py", "state": "present", "retention": "held", "digest": blob,
         "size": 12, "payload_type": "text/plain", "encoding": {"text": True}, "relations": [],
         "native": {"blob": "b" * 40}},
        {"object": ".git/blobs/" + "b" * 40, "state": "present", "retention": "held",
         "digest": blob, "size": 12, "payload_type": "text/plain",
         "encoding": {"text": True}, "relations": [], "native": {}},
    ], scope={"include": ["*"], "exclude": [], "options": {"ref": "main", "commits": 10}})

    _more_for_links_and_reads(corpus, cv, owner, present, sweep)

    # Two collections of one name; one named by another's id.
    _declare(cv, owner, "col-twin-a", "Twin", "filesystem", ["*"], [])
    _declare(cv, owner, "col-twin-b", "Twin", "filesystem", ["*"], [])
    _declare(cv, owner, "col-named-id", "col-empty", "filesystem", ["*"], [])
    corpus.close()


def _more_for_links_and_reads(corpus, cv, owner, present, sweep):
    """Every kind of link target, capture batches, pages, a purge, a repository's blobs and
    stored extractions."""

    def link(resolved, resolution="in-collection", rel="links-to", authored=None, **more):
        return {"rel": rel, "syntax": "markdown", "authored": authored or f"./{resolved}",
                "resolution": resolution, "resolved": resolved, **more}

    index = [
        link("notes/b.md", in_scope=False),
        link("notes/gone.md"),
        link("data/x.csv"),
        link("data/never.csv", rel="embeds"),
        link("big/h.md"),
        link("big/refused.md"),
        link("deep/under.md"),
        link("notes/never.md"),
        link(None, "outside-collection", authored="../x"),
        link(None, "absolute", authored="/x"),
        link(None, "external", authored="https://example.com"),
        link("notes/index.md", "same-document", authored="#top"),
        link(None, "unresolved", authored="[[nothing]]"),
        {"rel": "links-to", "authored": "bare"},
    ]
    _declare(cv, owner, "col-links", "Links", "filesystem", ["*.md"], [])
    full = {"include": ["*.md"], "exclude": []}
    sweep("col-links", "filesystem", [
        present("notes/index.md", b"# index\n", relations=index),
        present("notes/b.md", b"see [index](index.md)\n",
                relations=[link("notes/index.md", authored="index.md")]),
        present("notes/gone.md", b"going\n", relations=[link("notes/index.md")]),
    ], scope=full)
    apply(corpus, cv, source=source_id("filesystem", "col-links"), collection="col-links",
          connector="filesystem",
          observations=[present("notes/index.md", b"# index, again\n", relations=index),
                        present("notes/b.md", b"see [index](index.md)\n",
                                relations=[link("notes/index.md", authored="index.md")])],
          examined=lambda o: True, withheld={"big/h.md"}, scope=full,
          act_detail={"not_acquired": [{"path": "big/h.md", "reason": "over the size bound"}],
                      "refused": [{"path": "big/h.md", "reason": "never said"},
                                  {"path": "big/refused.md", "reason": "unreadable"}]},
          actor=owner, observed_at=AT)
    apply(corpus, cv, source=source_id("filesystem", "col-links"), collection="col-links",
          connector="filesystem", observations=[], examined=lambda o: False, withheld=set(),
          scope={**full, "within": "notes"},
          act_detail={"not_acquired": [{"path": "deep/under.md", "reason": ""}]},
          actor=owner, observed_at=AT)

    # A database: patterns are over a key's table.
    _declare(cv, owner, "col-db", "Database", "sqlite", ["people*"], ["people_secret"])
    sweep("col-db", "sqlite", [
        present("people/k-1", b'{"a":1}\n', relations=[
            link("people/k-2"), link("people_secret/k-1"), link("orders/k-1")]),
    ], scope={"include": ["people*"], "exclude": ["people_secret"]})

    # A connector the registry doesn't offer, with a link.
    _declare(cv, owner, "col-slack", "Chat", "slack", ["a"], [])
    sweep("col-slack", "slack", [present("a/1", b"hi\n", relations=[link("zzz/not-there")])],
          scope={"include": ["a"], "exclude": []})

    # Pages: multi-byte characters, a BOM, bytes that aren't text, nothing at all, and a purge.
    _declare(cv, owner, "col-pages", "Pages", "filesystem", ["*"], [])
    bom = present("bom.txt", b"\xef\xbb\xbfwith a mark\n")
    bom["encoding"] = {"bom": "utf-8", "text": True}
    sweep("col-pages", "filesystem", [
        present("wide.txt", ("aé€\U0001f600z" * 4).encode("utf-8")),
        present("big.txt", ("0123456789abcdefé" * 8000).encode("utf-8")),
        present("bytes.bin", bytes(range(256)) * 3, payload_type="application/octet-stream",
                text=False),
        present("empty.txt", b""),
        bom,
        present("purged.txt", b"to be purged\n"),
        present("lost.txt", b"bytes that go missing\n"),
        present("spoiled.txt", b"bytes that get spoiled\n"),
    ], scope={"include": ["*"], "exclude": []})
    items = latest(corpus, source_id("filesystem", "col-pages"))
    artifacts.purge(corpus, cv, items["purged.txt"]["id"], by=owner, because="no longer held")
    held.path(corpus.root, held.digest_of(items["lost.txt"]["body"]["locator"])).unlink()
    spoiled = held.path(corpus.root, held.digest_of(items["spoiled.txt"]["body"]["locator"]))
    spoiled.chmod(0o600)
    spoiled.write_bytes(b"something else\n")

    # A repository's blobs: shared bytes, and types earlier sweeps recorded.
    _declare(cv, owner, "col-git", "History", "git", ["*"], [],
             options={"ref": "main", "commits": 0})
    png = b"\x89PNG\r\n\x1a\n" + b"\x00" * 8
    one = "1" * 40

    def blob(path, data, payload_type, text, native=None, relations=None):
        return present(path, data, payload_type=payload_type, text=text,
                       native=native if native is not None else {}, relations=relations)

    sweep("col-git", "git", [
        blob(".git/blobs/" + one, b"shared\n", "application/x-git-blob", True,
             relations=[{"rel": "same-content", "resolution": "in-collection",
                         "resolved": "a.txt", "authored": ""},
                        {"rel": "same-content", "resolution": "in-collection",
                         "resolved": "differs.txt", "authored": ""}]),
        blob("a.txt", b"shared\n", "text/plain", True, native={"blob": one}),
        blob("b.txt", b"shared\n", "text/plain", True, native={"blob": one},
             relations=[{"rel": "same-content", "resolution": "in-collection",
                         "resolved": ".git/blobs/" + one, "authored": ""}]),
        blob(".git/blobs/" + "2" * 40, b"%PDF-1.4 that reads as text\n", "text/markdown", True),
        # Recorded as text and not text: Python's decode raises.
        blob(".git/blobs/" + "6" * 40, png + b"6", "text/markdown", True),
        blob(".git/blobs/" + "3" * 40, png + b"3", "application/octet-stream", False),
        blob(".git/blobs/" + "4" * 40, b"plain\n", "text/plain", True),
        blob("differs.txt", b"other bytes\n", "text/plain", True, native={"blob": "4" * 40}),
        blob(".git/changes/x", b"a change\n", "text/x-git-diff-tree-raw", True),
        blob(".git/commits/" + "d" * 40, b"a commit\n", "text/x-git-commit", True,
             relations=[{"rel": "parent", "resolution": "in-collection",
                         "resolved": ".git/commits/" + "e" * 40, "authored": "e"},
                        {"rel": "touches", "resolution": "in-collection", "resolved": "a.txt",
                         "authored": "a.txt"}]),
    ], scope={"include": ["*"], "exclude": [], "options": {"ref": "main", "commits": 0}})

    # An Admission no sweep made.
    corpus.admit(source="a-person", locator="note", observed_at=AT, payload="a note\n")

    # Stored extractions, under the registered identity and one nobody registers any more.
    _declare(cv, owner, "col-pdf", "Papers", "filesystem", ["*"], [])
    pdfs = {name: b"%PDF-1.4 " + name.encode() for name in ("two.pdf", "none.pdf", "old.pdf")}
    sweep("col-pdf", "filesystem",
          [present(n, d, payload_type="application/pdf", text=False) for n, d in pdfs.items()],
          scope={"include": ["*"], "exclude": []})
    config.load()
    ext = X.current("pdf-text")

    def keep(data, xid, status, pages):
        text, spans = X.assemble((t, {"page": n, "char_start": 0, "char_end": 0})
                                 for n, t in enumerate(pages, start=1))
        for span in spans:
            span["loc"]["char_end"] = span["end"] - span["start"]
        store.write(corpus.root, X.sha256(data),
                    {"extractor_id": xid, "name": "pdf-text", "version": "1",
                     "options": ext.options_copy(), "deps": X.snapshot(ext.all_deps),
                     "locator_scheme": "pdf-page/1", "status": status}, text, spans)

    keep(pdfs["two.pdf"], ext.id, "ok", ["Page one, café.\n", "", "Page three €.\n"])
    keep(pdfs["none.pdf"], ext.id, "empty: no text layer", ["", ""])
    keep(pdfs["old.pdf"], OLD_ID, "ok", ["An older reading.\n"])


OLD_ID = "pdf-text@0+0123456789ab"


def _more_cases(corpus, answerable, forwarded):
    """`source_links` and `read_source` over what `_more_for_links_and_reads` recorded."""

    def of(connector, col, key):
        return latest(corpus, source_id(connector, col))[key]["id"]

    for col, connector in (("col-links", "filesystem"), ("col-db", "sqlite"),
                           ("col-slack", "slack"), ("col-git", "git"), ("col-docs", "filesystem"),
                           ("col-repo", "git"), ("col-feed", "rss-atom")):
        for key in sorted(latest(corpus, source_id(connector, col))):
            answerable("source_links", {"collection": col, "path": key})
        for e in corpus.admissions_from(source_id(connector, col)):
            key = e["body"]["envelope"]["bulk_source"]["object"]
            answerable("source_links", {"collection": col, "path": key, "ref": e["id"]})
            answerable("read_source", {"ref": e["id"]})
    index = of("filesystem", "col-links", "notes/index.md")
    answerable("source_links",
               {"collection": "Links", "path": "notes\\index.md"},
               {"collection": "col-links", "path": "notes/never.md"},
               {"collection": "col-links", "path": "nothing"},
               {"collection": "Links", "path": "notes/index.md", "ref": index},
               {"collection": "col-links", "path": "notes/b.md", "ref": index},
               {"collection": "col-links", "path": "notes/index.md", "ref": "adm-nope"},
               {"collection": "col-links", "path": "notes/index.md", "ref": " "},
               {"collection": "col-links", "path": "notes/index.md", "ref": 5},
               {"collection": "col-links"}, {"path": "x"}, {},
               {"collection": "nope", "path": "x"}, {"collection": "col-links", "path": 4})

    # Pages of every shape.
    for key in ("wide.txt", "bom.txt", "bytes.bin", "empty.txt", "purged.txt", "lost.txt",
                "spoiled.txt"):
        ref = of("filesystem", "col-pages", key)
        answerable("read_source", {"ref": ref}, {"collection": "col-pages", "path": key},
                   {"collection": "Pages", "path": key, "offset": 3, "length": 4})
    wide = of("filesystem", "col-pages", "wide.txt")
    size = len(("aé€\U0001f600z" * 4).encode("utf-8"))
    for offset in range(0, 13):
        for length in (1, 2, 3, 5):
            answerable("read_source", {"ref": wide, "offset": offset, "length": length})
    answerable("read_source", {"ref": wide, "offset": size}, {"ref": wide, "offset": size + 1},
               {"ref": wide, "offset": size - 1, "length": 1},
               {"ref": of("filesystem", "col-pages", "empty.txt"), "offset": 1},
               {"ref": of("filesystem", "col-pages", "bytes.bin"), "offset": 700, "length": 100})
    big = of("filesystem", "col-pages", "big.txt")
    answerable("read_source", {"ref": big}, {"ref": big, "offset": 65535},
               {"ref": big, "length": 100000}, {"ref": big, "offset": "17", "length": "2"},
               {"collection": "col-pages", "path": "big.txt", "ref": " "})
    gone = of("filesystem", "col-docs", "old/c.md")
    answerable("read_source", {"ref": gone}, {"collection": "col-docs", "path": "old/c.md"},
               {"collection": "col-docs", "path": "never.md"},
               {"collection": "col-docs", "path": "/"},
               {"collection": "col-docs", "path": "notes\\a.md"},
               {"collection": "col-docs"}, {"path": "x"}, {}, {"ref": "adm-0000000000000000"},
               {"ref": "ent-nope"}, {"ref": index.replace("adm", "ent")},
               {"collection": "Twin", "path": "x"}, {"ref": 3}, {"ref": index, "offset": -2},
               {"ref": index, "length": 1.5}, {"ref": index, "path": 5},
               {"ref": index, "extraction": 5})
    loose = next(e["id"] for e in corpus.admissions_from("a-person"))
    answerable("read_source", {"ref": loose})
    answerable("source_links", {"collection": "col-links", "path": "notes/b.md", "ref": loose})
    # Extractions.
    config.load()
    xid = X.current("pdf-text").id
    two = of("filesystem", "col-pdf", "two.pdf")
    none = of("filesystem", "col-pdf", "none.pdf")
    old = of("filesystem", "col-pdf", "old.pdf")
    answerable("read_source", {"ref": two}, {"ref": two, "extraction": xid},
               {"ref": none, "extraction": xid}, {"ref": old, "extraction": OLD_ID},
               {"collection": "col-pdf", "path": "two.pdf", "extraction": xid},
               {"ref": two, "extraction": "nonsense"},
               {"ref": two, "extraction": "A@1+0123456789ab"},
               {"ref": two, "extraction": "other@1+0123456789ab"},
               {"ref": index, "extraction": "other@1+0123456789ab"},
               {"ref": of("filesystem", "col-pages", "lost.txt"), "extraction": xid},
               {"ref": of("filesystem", "col-pages", "spoiled.txt"), "extraction": xid},
               {"ref": of("filesystem", "col-pages", "purged.txt"), "extraction": xid})
    for offset, length in ((0, 1), (0, 5), (3, 30), (18, 4), (19, 1), (20, 100), (0, 100000),
                           (30, 1), (31, 1), (500, 1)):
        answerable("read_source", {"ref": two, "extraction": xid, "offset": offset,
                                   "length": length})
    # Whether an unstored identity takes these bytes is the host's to say.
    forwarded("read_source", {"ref": index, "extraction": "pdf-text@9+0123456789ab"})


def change_bad(brain):
    """What the record can hold that Python's reads raise on: this door must forward, never answer."""
    change(brain)
    corpus, cv = python_side._open(brain)
    owner = cv.resolve_participant("@r1-owner")
    # No `name`: `d["name"]` raises KeyError in the listing, in `objects`, and in `_collection`'s
    # name pass for anything the id pass didn't find.
    cv.record_act(actor=owner, act="source-collection-declared", about=["col-noname"],
                  because="a Bulk Source collection declared",
                  detail={"collection": "col-noname", "connector": "filesystem",
                          "include": ["*"], "exclude": [], "declared_by": owner,
                          "declared_at": AT, "written_by": None})
    # A truthy non-string connector: the listing's `str()` is fine with it, but this door doesn't
    # imitate `str()`, and `_label` meets it as `decl_or_conn["connector"]` and raises.
    cv.record_act(actor=owner, act="source-collection-declared", about=["col-five"],
                  because="a Bulk Source collection declared",
                  detail={"collection": "col-five", "name": "Five", "connector": 5,
                          "include": ["*"], "exclude": [], "declared_by": owner,
                          "declared_at": AT, "written_by": None})
    # A truthy non-object `native`: `(native or {}).get("label")` raises.
    from mentis.sources import source_id as sid
    from mentis.sources import apply as record
    digest, _ = held.put(corpus.root, b"weird\n")
    record(corpus, cv, source=sid("rss-atom", "col-feed"), collection="col-feed",
           connector="rss-atom",
           observations=[{"object": "weird/x.txt", "state": "present", "retention": "held",
                          "digest": digest, "size": 6, "payload_type": "text/plain",
                          "encoding": {"text": True}, "relations": [], "native": 5}],
           examined=lambda o: False, withheld=set(),
           scope={"include": ["*"], "exclude": []}, act_detail={}, actor=owner,
           observed_at=AT)
    corpus.close()


def grow(brain):
    """History that is none of one collection's business: Turns, and another collection's
    Admissions and sweeps."""
    corpus, cv = python_side._open(brain)
    owner = cv.resolve_participant("@r1-owner")
    place = cv.open_conversation("Unrelated", about="growth", attributed_to=owner)
    cv.join(owner, place)
    with corpus.atomic():
        for n in range(2000):
            cv.say(place, owner, [{"type": "text", "text": f"unrelated {n}"}])
    _declare(cv, owner, "col-bulk", "Bulk", "filesystem", ["*"], [])
    for batch in range(10):
        observations = []
        for n in range(100):
            data = f"bulk {batch} {n}\n".encode()
            digest, _ = held.put(corpus.root, data)
            observations.append({"object": f"bulk/{batch}/{n}.md", "state": "present",
                                 "retention": "held", "digest": digest, "size": len(data),
                                 "payload_type": "text/plain", "encoding": {"text": True},
                                 "relations": []})
        apply(corpus, cv, source=source_id("filesystem", "col-bulk"), collection="col-bulk",
              connector="filesystem", observations=observations, examined=lambda o: False,
              withheld=set(), scope={"include": ["*"], "exclude": []}, act_detail={},
              actor=owner, observed_at=AT)
    print(json.dumps({"turns": 2000, "admissions": 1000}))
    corpus.close()


def _ask(surface, op, args):
    try:
        with surface.cv.reading():
            value = worker._result(surface, op, dict(args))
        return {"body": json.dumps(value, default=str)}
    except Exception as failure:  # noqa: BLE001  what is compared is that it failed
        return {"raises": type(failure).__name__}


def wire(brain, bad=False):
    corpus, cv = python_side._open(brain)
    surface = worker.Surface(brain, corpus=corpus)
    worker.time.time = lambda: AT

    cases = []  # (op, args, must the door forward whatever Python says?)

    def answerable(op, *many):
        cases.extend((op, args, False) for args in many)

    def forwarded(op, *many):
        cases.extend((op, args, True) for args in many)

    if bad:
        # The listing and a name lookup raise in Python over col-noname, and a feed's page over
        # its `native`; the connector that isn't text the listing survives and this door forwards.
        # A collection named by its id never reaches the name pass.
        answerable("sources", {"collection": "col-docs"})
        forwarded("sources", {}, {"collection": "col-feed"}, {"collection": "col-noname"},
                  {"collection": "nope"}, {"collection": "Twin"}, {"collection": "Five"},
                  {"collection": "col-five"})
    else:
        answerable("sources", {}, {"state": None}, {"limit": 3}, {"anything": 1})
        for given in ["col-docs", "Docs", " docs ", "col-empty", "col-feed", "Feed", "col-odd",
                      "col-repo", "col-twin-a", "col-named-id", "col-empty's shadow"]:
            answerable("sources", {"collection": given})
        # A name exactly two declarations carry, and a name that is another collection's id.
        answerable("sources", {"collection": "Twin"}, {"collection": "col-empty"})
        # Filters: state, q over keys and labels, pagination.
        answerable("sources",
                   {"collection": "col-docs", "state": "present"},
                   {"collection": "col-docs", "state": "absent"},
                   {"collection": "col-docs", "state": None},
                   {"collection": "col-docs", "state": ""},
                   {"collection": "col-docs", "state": " present "},
                   {"collection": "col-docs", "q": "notes"},
                   {"collection": "col-docs", "q": "CAFÉ"},
                   {"collection": "col-feed", "q": "entry"},
                   {"collection": "col-feed", "q": "feedslug"},
                   {"collection": "col-docs", "q": "ZZZZ"},
                   {"collection": "col-repo", "q": ".git"},
                   {"collection": "col-docs", "limit": 2},
                   {"collection": "col-docs", "limit": 2, "offset": 2},
                   {"collection": "col-docs", "limit": 2, "offset": 4},
                   {"collection": "col-docs", "offset": 99},
                   {"collection": "col-docs", "limit": 0},
                   {"collection": "col-docs", "limit": 1, "offset": 0},
                   {"collection": "col-docs", "limit": None, "offset": None},
                   {"collection": "col-docs", "limit": 1000},
                   {"collection": "col-docs", "offset": "2"},
                   {"collection": "col-docs", "limit": " 2 "})
        # Refusals are answers.
        answerable("sources", {"state": "x"}, {"state": "gone", "collection": "col-docs"},
                   {"q": 5}, {"q": True}, {"collection": 5}, {"collection": ["x"]},
                   {"limit": 1.5}, {"limit": 1e3}, {"limit": True}, {"limit": []},
                   {"offset": -1}, {"offset": "-1"}, {"offset": "x"}, {"offset": {}},
                   {"state": b"bytes" if False else {"a": 1}})
        # Python's answer to these is its own: this door forwards.
        # A `q` newer than Python's tables is a case only where it is lowered: in a collection.
        forwarded("sources", {"limit": "9" * 39}, {"offset": "9" * 39}, {"offset": 9e18},
                  {"collection": "col-docs", "q": "\U00010d50"}, {"collection": "café"})
        answerable("sources", {"collection": "it's"}, {"q": "\U00010d50"})

    if not bad:
        _more_cases(corpus, answerable, forwarded)

    out = []
    for op, args, forward in cases:
        case = {"op": op, "args": args, "forward": forward}
        case.update(_ask(surface, op, args))
        out.append(case)
    print(json.dumps({"at": AT, "cases": out}))
    corpus.close()


if __name__ == "__main__":
    what, where = sys.argv[1], sys.argv[2]
    if what == "change":
        change(where)
    elif what == "change-bad":
        change_bad(where)
    elif what == "grow":
        grow(where)
    elif what == "wire":
        wire(where)
    elif what == "wire-bad":
        wire(where, bad=True)
    else:
        raise SystemExit(f"no {what!r}")
