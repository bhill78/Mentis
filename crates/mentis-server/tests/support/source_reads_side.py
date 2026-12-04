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

import hashlib
import json
import os
import pathlib
import sqlite3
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

    _for_search(corpus, cv, owner, present, sweep)

    # What `resolve` says of an observation besides: a collection nobody declared, and an
    # Admission whose observation isn't of the source it was recorded under.
    sweep("col-undeclared", "filesystem", [present("loose.md", b"loose\n")])
    corpus.admit(source="filesystem:col-other", locator="elsewhere", observed_at=AT,
                 payload="elsewhere\n",
                 envelope={"bulk_source": {"object": "x", "connector": "filesystem",
                                           "collection": "col-docs"}})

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
    # A second capture with its schema: typed fields Python's `json` says again, a record past
    # the field-view page, and bytes that aren't text (the structured record view, `/record`).
    sweep("col-db", "sqlite", [
        present("people/@schema", b'{"columns":[{"name":"a","type":"REAL"}]}'),
        present("people/k-3", '{"a":1e5,"b":"café","c":[1.50,null,true],"a":2}'.encode()),
        present("people/k-big", ('{"a":"' + "x" * 70000 + '"}').encode()),
        present("people/k-raw", b"\x00\x01", payload_type="application/octet-stream",
                text=False),
        present("people/k-bad", b"{not json"),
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
    # A stored key of a source no extractor is configured for.
    keep(b"see [index](index.md)\n", OLD_ID, "failed: not a paper", [""])

    _for_overview(corpus, cv, owner, present, sweep)


def _for_overview(corpus, cv, owner, present, sweep):
    """What the owner's overview rows read besides the record: the two web kinds' constant
    binding, and this machine's binding file -- a bound folder, a repository bound by address and
    one by folder, a bound database; everything else unbound. And a relational source whose
    objects say what they are (`kinds`), one of them embedding another."""
    from mentis.sources import bindings
    _declare(cv, owner, "col-rows", "Rows", "sqlite", ["*"], [])
    sweep("col-rows", "sqlite", [
        present("people/1", b"ada\n", native={"kind": "row", "label": "people #1"}),
        present("people/2", b"bob\n", native={"kind": "row"}, relations=[
            {"rel": "embeds", "syntax": "inline", "authored": "people/1",
             "resolution": "in-collection", "resolved": "people/1"}]),
        present("people", b"CREATE TABLE people (name)\n", native={"kind": "schema"}),
        present("settings", b"k=v\n", native={"kind": 7}),
        present("plain", b"no kind\n", native={}),
    ])
    _declare(cv, owner, "col-web", "Pages online", "web", ["*"], [],
             options={"urls": ["https://example.com/a"]})
    _declare(cv, owner, "col-search", "News", "web-search", ["*"], [],
             options={"queries": ["mentis"], "provider": "google-news"})
    bound = {
        "col-docs": {"root": "/nowhere/docs", "binding": "bnd-000000000001",
                     "bound_at": 1700000001.25},
        "col-repo": {"root": "/nowhere/cache", "binding": "bnd-000000000002",
                     "bound_at": 1700000002.5, "remote": "https://example.org/repo.git"},
        "col-git": {"root": "/nowhere/git", "binding": "bnd-000000000003",
                    "bound_at": 1700000003, "remote": None},
        "col-db": {"root": "/nowhere/db.sqlite", "binding": "bnd-000000000004",
                   "bound_at": 1700000004.125},
    }
    with open(bindings.store_path(corpus), "w", encoding="utf-8") as fh:
        json.dump({corpus.corpus_id: bound}, fh)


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
    # `resolve` of every Admission this world holds: acquired observations of every shape, and
    # the ones that are no Bulk Source acquisition.
    db = sqlite3.connect(f"file:{corpus.root}/corpus.db?mode=ro", uri=True)
    admitted = [r[0] for r in db.execute(
        "SELECT id FROM entry WHERE family = 'admission' ORDER BY seq")]
    db.close()
    answerable("resolve", *[{"ref": one} for one in admitted])
    # Whether an unstored identity takes these bytes is the host's to say.
    forwarded("read_source", {"ref": index, "extraction": "pdf-text@9+0123456789ab"})


def _for_search(corpus, cv, owner, present, sweep):
    """Text whose folding changes lengths, matches too long to quote, long lines, and embeds."""
    _declare(cv, owner, "col-words", "Ä words", "filesystem", ["*"], [])
    picture = b"\x89PNG\r\n\x1a\n" + b"\x00" * 8
    note = (
        "# Needle notes\n"
        "![a needle](img/pin.png) and ![[Needle Sheet|alias#part]] here\n"
        "![gone](img/gone.png \"a title\") ![far](../out.png) ![<spaced>](<img/a b.png>)\n"
        "[a needle link](other.md) [[plain link]]\n"
        "```\n![fenced needle](img/pin.png)\n```\n"
        "~~~\n![also fenced](img/pin.png)\n~~~\n"
        "![unrecorded](img/other.png) ![\\] odd](img/pdf.pdf 'q') needle\n"
    ).encode("utf-8")

    def embed(authored, resolved, syntax="inline", resolution="in-collection"):
        return {"rel": "embeds", "syntax": syntax, "authored": authored,
                "resolution": resolution, "resolved": resolved}

    sweep("col-words", "filesystem", [
        present("note.md", note, relations=[
            embed("img/pin.png", "img/pin.png"),
            embed("Needle Sheet", None, "wiki", "not-resolved"),
            embed("img/gone.png", "img/gone.png"),
            embed("../out.png", None, resolution="outside-collection"),
            embed("<img/a b.png>", "img/a b.png"),
            embed("img/pdf.pdf", "img/pdf.pdf"),
        ]),
        present("img/pin.png", picture, payload_type="image/png", text=False),
        present("img/pdf.pdf", b"%PDF-1.4 embedded", payload_type="application/x-other",
                text=False),
        present("img/a b.png", b"not a picture", payload_type="image/png", text=False),
        present("folds.txt", (
            "Straße STRASSE strasse ﬁn FIN fin\n"
            "café CAFÉ café éé ẞ ssss\n"
            "İstanbul Σίσυφος "
            "각 각 Å Å Å\n"
            "́leading mark, then taiĺ\n"
        ).encode("utf-8")),
        present("many.txt", ("needle line %d\n" * 9 % tuple(range(9))).encode("utf-8")),
        present("long-line.txt", ("x" * 5000 + " needle " + "y" * 5000 + "\n"
                                  + "é" * 3000 + "needle" + "ü" * 3000).encode("utf-8")),
        present("stacked.txt", ("a" + "́" * 2500 + " needle a\n").encode("utf-8")),
        present("spaced.txt", b"before\t\t  \x0c needle \r\n   after\n\n\n\n\nfar away\n"),
    ], scope={"include": ["*"], "exclude": []})


def _search_cases(corpus, cv, surface, owner, cases):
    """`search_sources`: whole answers, pages, bounded slices and their continuations."""
    from mentis.sources import search

    defaults = search.search.__kwdefaults__
    whole = defaults["budget"]

    def ask(args, budget=None):
        defaults["budget"] = budget or whole
        case = {"op": "search_sources", "args": args, "forward": False}
        if budget:
            case["budget"] = budget
        got = _ask(surface, "search_sources", args)
        case.update(got)
        cases.append(case)
        defaults["budget"] = whole
        return json.loads(got["body"]) if "body" in got else {}

    def walk(args, budget, most=40):
        token, seen = None, []
        for _ in range(most):
            got = ask(dict(args, **({"continuation": token} if token else {})), budget)
            if got.get("next_offset") is not None:
                ask(dict(args, offset=got["next_offset"],
                         **({"continuation": token} if token else {})), budget)
            token = got.get("continuation")
            if not token:
                return seen
            seen.append(token)
        return seen

    # A token taken before the record moved, for each way it can move.
    stale = []
    for scope in (None, "col-twin-a"):
        defaults["budget"] = 40
        args = {"q": "needle", **({"collection": scope} if scope else {})}
        first = worker._result(surface, "search_sources", args) if not scope else None
        if first:
            stale.append((args, first["continuation"]))
        defaults["budget"] = whole
    record_revision(corpus, cv, "col-words", include=["*", "**"], exclude=[], by=owner)
    _declare(cv, owner, "col-late", "Late", "filesystem", ["*"], [])
    digest, _ = held.put(corpus.root, b"late needle\n")
    apply(corpus, cv, source=source_id("filesystem", "col-twin-a"), collection="col-twin-a",
          connector="filesystem",
          observations=[{"object": "late.md", "state": "present", "retention": "held",
                         "digest": digest, "size": 12, "payload_type": "text/plain",
                         "encoding": {"text": True}, "relations": []}],
          examined=lambda o: True, withheld=set(), scope={"include": ["*"], "exclude": []},
          act_detail={}, actor=owner, observed_at=AT)
    items = latest(corpus, source_id("filesystem", "col-pages"))
    artifacts.purge(corpus, cv, items["empty.txt"]["id"], by=owner, because="gone too")
    for args, token in stale:
        ask(dict(args, continuation=token), 40)

    for q in ("needle", "NEEDLE", " needle ", "alpha", "body", "café", "CAFÉ", "e",
              "ss", "s", "ß", "straße", "fi", "ﬁ", "f", "istanbul", "i̇",
              "σ", "각", "ᄀ", "å", "a", "́", "mark", "tail", "Page",
              "page", "€", "one,", "older", "commit", "shared", "z", "zzzz-nowhere",
              "# index", "needle line 3", "y y", "x", "üneedle", "\n", "far away"):
        if q.strip():
            ask({"q": q})
    for collection in ("col-words", "Ä words", "col-docs", "col-pdf", "col-pages",
                       "col-git", "col-empty", "col-db", "Twin", "nope"):
        ask({"q": "needle", "collection": collection})
        ask({"q": "e", "collection": collection})
    for offset, limit in ((0, 1), (1, 1), (2, 2), (0, 3), (5, 5), (0, 100), (0, 1000), (0, 0),
                          (500, 5), ("3", "2")):
        ask({"q": "needle", "offset": offset, "limit": limit})
        ask({"q": "e", "offset": offset, "limit": limit})
    tokens = []
    for budget in (1, 40, 200, 11000, 17000, 40000):
        tokens += walk({"q": "needle"}, budget)
    tokens += walk({"q": "page", "collection": "col-pdf"}, 40)
    walk({"q": "e", "collection": "col-words", "limit": 4}, 300)
    walk({"q": "alpha", "collection": "Pages"}, 100000)
    token = tokens[0]
    ask({"q": "other", "continuation": token}, 40)
    ask({"q": "NEEDLE", "continuation": token}, 40)
    ask({"q": "needle", "collection": "col-words", "continuation": token}, 40)
    ask({"q": "needle", "continuation": " " + token + " "}, 40)
    ask({"q": "needle", "continuation": "nonsense"})
    ask({"q": "needle", "continuation": "srch2.abc"})
    ask({"q": "needle", "continuation": " "})

    for args in ({}, {"q": None}, {"q": ""}, {"q": "   "}, {"q": 5}, {"q": ["x"]},
                 {"q": "x" * 501}, {"q": " " + "x" * 500 + " "}, {"q": "x", "collection": 5},
                 {"q": "x", "offset": -1}, {"q": "x", "limit": 1.5}, {"q": "x", "limit": "y"},
                 {"q": "x", "continuation": 7}, {"q": 5, "offset": -1},
                 {"q": "x", "continuation": "bad", "collection": "nope"}):
        ask(args)

    # One Python's own checks refuse is refused in its words, whoever issued it.
    for continuation in ("srch1.", "srch1.e30", "srch1.WzFd", "srch1.A"):
        ask({"q": "needle", "continuation": continuation})
    # Not this process's token, well formed: it may be Python's, so it is handed on. So is one past
    # the alphabet, whose decoding is `binascii`'s.
    other = token[:-4] + ("AAAA" if not token.endswith("AAAA") else "BBBB")
    for continuation in (other, "srch1.!!!"):
        cases.append({"op": "search_sources", "args": {"q": "needle", "continuation":
                      continuation}, "forward": True, "body": ""})
    cases.append({"op": "search_sources", "args": {"q": "\U00010d50"}, "forward": False,
                  "body": _ask(surface, "search_sources", {"q": "\U00010d50"}).get("body")})


def _fold_table():
    """Every character Python's Unicode assigns: its folded form and whether it may join the one
    before it, as one digest each, for the Rust side to compute again."""
    import unicodedata
    from mentis.sources import search

    folded, joins, ranges = hashlib.sha256(), [], []
    joined = search._joins()
    for cp in range(0x110000):
        if 0xD800 <= cp <= 0xDFFF:
            continue
        c = chr(cp)
        if unicodedata.category(c) == "Cn":
            continue
        if ranges and ranges[-1][1] == cp - 1:
            ranges[-1][1] = cp
        else:
            ranges.append([cp, cp])
        folded.update(search.fold(c).encode("utf-8") + b"\0")
        folded.update(search.fold("a" + c).encode("utf-8") + b"\0")
        if c in joined:
            joins.append(cp)
    return {"folded": folded.hexdigest(), "joins": joins, "assigned": ranges}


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
    searched = []
    if not bad:
        from mentis.sources import search
        search._AUTH_KEY = bytes(range(32))
        owner = cv.resolve_participant("@r1-owner")
        _search_cases(corpus, cv, surface, owner, searched)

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
                  {"collection": "col-docs", "q": "\U00010d50"})
        answerable("sources", {"collection": "it's"}, {"q": "\U00010d50"},
                   {"collection": "café"}, {"collection": "a\tb\u200b\u00a0\U000e0001'\""})

    if not bad:
        _more_cases(corpus, answerable, forwarded)

    out = []
    for op, args, forward in cases:
        case = {"op": op, "args": args, "forward": forward}
        case.update(_ask(surface, op, args))
        out.append(case)
    out += searched
    extra = {}
    if not bad:
        from mentis.sources import extract as X
        from mentis.sources.extract import config
        config.load()
        extra = {"pdf": X.current("pdf-text").id, "unicode": _fold_table()}
    print(json.dumps({"at": AT, "cases": out, **extra}))
    corpus.close()


def owner_wire(brain):
    """The owner's `GET /api/sources/...` reads (`web/sources.py`), each as `routes` answers it:
    the route, its path, the query as `parse_qs` leaves it (first values), and `json.dumps` of the
    answer, or what it raised."""
    import types
    import urllib.parse
    from mentis.sources import search
    from mentis.web import sources as web_sources
    corpus, cv = python_side._open(brain)
    search._AUTH_KEY = bytes(range(32))
    st = types.SimpleNamespace(corpus=corpus, answers_at="http://127.0.0.1:8765")

    def of(connector, col, key):
        return latest(corpus, source_id(connector, col))[key]["id"]

    cases = []

    def ask(route, path, query=""):
        q = urllib.parse.parse_qs(query)
        case = {"route": route, "path": path, "query": {k: v[0] for k, v in q.items()}}
        try:
            with cv.reading():
                value = web_sources.routes(st, path, q, None, "GET")
            case["body"] = json.dumps(value, default=str)
        except Exception as failure:  # noqa: BLE001  what is compared is that it failed
            case["raises"] = type(failure).__name__
        cases.append(case)
        return json.loads(case["body"]) if "body" in case else {}

    enc = urllib.parse.urlencode
    # The overview: the whole list, then each collection's row by id, by name, and refused.
    ask("list", "/api/sources")
    from mentis.sources import declarations
    for col in [d["collection"] for d in declarations(corpus)] + [
            "Docs", "Twin", "col-empty", "nope", "pick", "Ä words", "col-undeclared"]:
        ask("row", f"/api/sources/{col}")
    for col in ["col-docs", "Docs", "col-feed", "col-repo", "col-empty", "col-odd", "Twin",
                "nope", "col-links", "col-git", "col-db"]:
        ask("objects", f"/api/sources/{col}/objects")
    for query in [enc({"q": "notes"}), enc({"q": "CAFÉ"}), enc({"q": " notes "}),
                  enc({"state": "absent"}), enc({"state": "gone"}), enc({"state": " present "}),
                  "state=", "q=", enc({"limit": 2}), enc({"limit": 2, "offset": 2}),
                  enc({"limit": 0}), enc({"limit": -3}), enc({"offset": -4}),
                  enc({"limit": 1000}), enc({"offset": 99}), enc({"limit": " 2 "}),
                  enc({"limit": "x"}), enc({"offset": "1.5"}), enc({"offset": "x", "limit": "y"}),
                  enc({"limit": "2_0"}), enc({"prefix": "notes"}),
                  enc({"prefix": "/notes/"}), enc({"prefix": "notes\\"}),
                  enc({"prefix": "café"}), enc({"prefix": "nowhere"}), enc({"prefix": "/"}),
                  enc({"prefix": "notes", "q": "b"}), enc({"prefix": "notes", "limit": 1}),
                  enc({"prefix": "notes", "state": "absent"})]:
        ask("objects", "/api/sources/col-docs/objects", query)
    ask("objects", "/api/sources/col-links/objects", enc({"prefix": "notes", "state": "absent"}))
    ask("objects", "/api/sources/col-git/objects", enc({"prefix": ".git"}))
    ask("objects", "/api/sources/nope/objects", enc({"limit": "x"}))

    for col, key in [("col-docs", "notes/a.md"), ("col-docs", " notes/a.md "),
                     ("col-docs", "old/c.md"), ("col-docs", "never.md"), ("Docs", "notes/b.md"),
                     ("col-feed", "feedslug/0123456789abcdef"), ("col-repo", "x"),
                     ("nope", "a"), ("col-docs", None)]:
        ask("history", f"/api/sources/{col}/history", enc({"key": key}) if key else "")
        ask("links", f"/api/sources/{col}/links", enc({"key": key}) if key else "")
    for key in sorted(latest(corpus, source_id("filesystem", "col-links"))):
        ask("links", "/api/sources/col-links/links", enc({"key": key}))
        ask("links", "/api/sources/col-links/links",
            enc({"key": key, "ref": of("filesystem", "col-links", key)}))
    ask("links", "/api/sources/col-links/links", enc({"key": "notes/b.md", "ref": "adm-nope"}))

    for col, key in [("col-docs", "notes/a.md"), ("col-docs", "old/c.md"),
                     ("col-docs", "bin/run.exe"), ("col-pages", "big.txt"),
                     ("col-pages", "purged.txt"), ("col-pages", "lost.txt"),
                     ("col-pages", "spoiled.txt"), ("col-pages", "empty.txt"),
                     ("nope", "x")]:
        ask("collection-page", f"/api/sources/{col}/page", enc({"key": key}))
    ask("collection-page", "/api/sources/col-docs/page")
    ask("collection-page", "/api/sources/col-pages/page", enc({"key": "big.txt", "offset": 70000}))
    ask("collection-page", "/api/sources/col-pages/page", enc({"key": "big.txt", "offset": -9}))
    ask("collection-page", "/api/sources/col-pages/page", enc({"key": "big.txt", "offset": 9**9}))
    ask("collection-page", "/api/sources/col-pages/page", enc({"key": "wide.txt", "offset": "x"}))
    ask("collection-page", "/api/sources/nope/page",
        enc({"ref": of("filesystem", "col-docs", "notes/a.md"), "key": "zzz"}))

    for e in corpus.admissions_from(source_id("filesystem", "col-docs")):
        ask("page", "/api/sources/page", enc({"ref": e["id"]}))
        ask("provenance", "/api/sources/provenance", enc({"ref": e["id"]}))
    for connector, col in [("filesystem", "col-pages"), ("git", "col-git"), ("rss-atom", "col-feed"),
                           ("no-such-connector", "col-odd"), ("filesystem", "col-pdf")]:
        for key, e in sorted(latest(corpus, source_id(connector, col)).items()):
            ask("provenance", "/api/sources/provenance", enc({"ref": e["id"]}))
            ask("page", "/api/sources/page", enc({"ref": e["id"], "offset": 3}))
    ask("page", "/api/sources/page")
    ask("page", "/api/sources/page", enc({"ref": "adm-nope"}))
    ask("page", "/api/sources/page", enc({"ref": "nope"}))
    pdf = of("filesystem", "col-pdf", sorted(latest(corpus, source_id("filesystem", "col-pdf")))[0])
    ask("page", "/api/sources/page", enc({"ref": pdf, "extraction": "nope"}))
    ask("provenance", "/api/sources/provenance")
    ask("provenance", "/api/sources/provenance", enc({"ref": "adm-nope"}))
    ask("provenance", "/api/sources/provenance", enc({"ref": "ent-nope"}))
    # `/compare`: one object's versions both ways and with itself, two objects, a missing side.
    from mentis.sources.reading import observation
    for connector, col in [("filesystem", "col-docs"), ("filesystem", "col-links"),
                           ("filesystem", "col-pages"), ("git", "col-git"),
                           ("rss-atom", "col-feed"), ("filesystem", "col-pdf"),
                           ("no-such-connector", "col-odd")]:
        versions = {}
        for e in corpus.admissions_from(source_id(connector, col)):
            versions.setdefault(observation(e).get("object"), []).append(e["id"])
        for key, ids in sorted(versions.items(), key=lambda kv: str(kv[0])):
            for a, b in zip(ids, ids[1:]):
                ask("compare", "/api/sources/compare", enc({"a": a, "b": b}))
                ask("compare", "/api/sources/compare", enc({"a": b, "b": a}))
            ask("compare", "/api/sources/compare", enc({"a": ids[0], "b": ids[0]}))
        firsts = [ids[0] for _, ids in sorted(versions.items(), key=lambda kv: str(kv[0]))]
        if len(firsts) > 1:
            ask("compare", "/api/sources/compare", enc({"a": firsts[0], "b": firsts[1]}))
    some = of("filesystem", "col-docs", "notes/a.md")
    ask("compare", "/api/sources/compare")
    ask("compare", "/api/sources/compare", enc({"a": some}))
    ask("compare", "/api/sources/compare", enc({"b": some}))
    ask("compare", "/api/sources/compare", enc({"a": some, "b": "adm-nope"}))
    ask("compare", "/api/sources/compare", enc({"a": "ent-nope", "b": some}))
    ask("compare", "/api/sources/compare", enc({"a": some, "b": pdf}))
    # `/rendered`: every observation, historical included, of every kind; a missing reference.
    for connector, col in [("filesystem", "col-docs"), ("filesystem", "col-links"),
                           ("filesystem", "col-pages"), ("filesystem", "col-words"),
                           ("git", "col-git"), ("rss-atom", "col-feed"),
                           ("filesystem", "col-pdf"), ("no-such-connector", "col-odd"),
                           ("sqlite", "col-db")]:
        for e in corpus.admissions_from(source_id(connector, col)):
            ask("rendered", "/api/sources/rendered", enc({"ref": e["id"]}))
    ask("rendered", "/api/sources/rendered")
    ask("rendered", "/api/sources/rendered", enc({"ref": "adm-nope"}))
    ask("rendered", "/api/sources/rendered", enc({"ref": "ent-nope"}))
    # `/record`: every observation of the database (both captures), and others refused.
    for e in corpus.admissions_from(source_id("sqlite", "col-db")):
        ask("record", "/api/sources/record", enc({"ref": e["id"]}))
    ask("record", "/api/sources/record", enc({"ref": some}))
    ask("record", "/api/sources/record")
    ask("record", "/api/sources/record", enc({"ref": "adm-nope"}))
    # `/cite` (`verify(make=False)`): citations the reads wrote, then each way one stops holding.
    # A missing key of the registered identity is left out: Python would start making it.
    from mentis.sources import reading as R
    config.load()
    xid = X.current("pdf-text").id
    two = of("filesystem", "col-pdf", "two.pdf")
    old = of("filesystem", "col-pdf", "old.pdf")
    note = of("filesystem", "col-docs", "notes/a.md")
    def own(col, key):
        """A direct citation of an object by its own recorded digest, whatever its bytes are."""
        e = latest(corpus, source_id("filesystem", col))[key]
        d = held.digest_of(e["body"].get("locator")) or "0" * 64
        return f"{e['id']}@{d[:12]}[0:1]"

    cites = []
    for offset, length in ((0, 4), (3, 20), (18, 4), (0, 100)):
        cites.append(R.read(corpus, ref=two, extraction=xid, offset=offset,
                            length=length)["cite"])
    cites.append(R.read(corpus, ref=old, extraction=OLD_ID)["cite"])
    direct = R.read(corpus, ref=note)["cite"]
    cites.append(direct)
    whole = cites[3]
    stem, _, tail = whole.partition("[")
    span_part, _, location = tail.partition("]")
    cites += [
        stem[:-12] + "0" * 12 + "[" + span_part + "]" + location,      # another representation
        stem + "[0:9999]" + location,                                    # past the text
        stem + "[0:3]" + location,                                       # the map says elsewhere
        stem + "[0:3]{pdf-page/1:p9:0-3}",
        stem.replace(two, old) + "[0:3]" + location,                     # another source's digest
        stem.replace(xid, OLD_ID) + "[0:3]" + location,                  # not stored, unregistered
        stem.replace(xid, "other@1+0123456789ab") + "[0:3]" + location,
        direct.split("[")[0] + "[0:99999]",
        direct.split("[")[0] + "[2:4]",
        direct.replace(direct.split("@")[1][:12], "f" * 12),
        own("col-pages", "lost.txt"), own("col-pages", "spoiled.txt"),
        own("col-pages", "purged.txt"), own("col-docs", "old/c.md"),
        direct.replace(note, "adm-00000000"),
        "", " " + direct, direct + "\n", "nope", "adm-123", "adm-0123456789",
        "adm-0123456789@abc", "adm-0123456789@0123456789ab", "adm-0123456789@0123456789ab[1:1]",
        "adm-0123456789@0123456789ab[3:1]", "adm-0123456789@0123456789ab[01:2]",
        "adm-0123456789@0123456789ab[0:2]x", "adm-0123456789@0123456789ab~X@1+0123456789ab",
        "adm-0123456789@0123456789ab~a@1+0123456789ab/0123",
        "adm-0123456789@0123456789ab~a@1+0123456789ab/0123456789ab[0:2]",
        "adm-0123456789@0123456789ab~a@1+0123456789ab/0123456789ab[0:x]",
        "adm-0123456789@0123456789ab~a@1+0123456789ab/0123456789ab[0:2]{P/1:t}",
        "adm-0123456789@0123456789ab~a@1+0123456789ab/0123456789ab[0:2]{s/1:a b}",
        "adm-0123456789@0123456789ab~a@1+0123456789ab/0123456789ab[0:2]{s/1:a:b}",
        "adm-0123456789@0123456789ab~a.b-c@V.1-x+0123456789ab/0123456789ab[0:2]{s.x-1/12:t}",
    ]
    for one in cites:
        ask("cite", "/api/sources/cite", enc({"cite": one}) if one else "")
        if one:
            ask("cite", "/api/sources/cite", enc({"cite": one, "quote": "as quoted, café"}))
    # `/folders`: the places to start from, a folder beside the Brain with a link (and on
    # Windows a junction), a file, nothing there, a relative path, and the Brain's own folders.
    tree = os.path.join(os.path.dirname(os.path.abspath(brain)), "chooser")
    for sub in ("Alpha", "beta", "Ärger", "zeta", os.path.join("zeta", "deep")):
        os.makedirs(os.path.join(tree, sub), exist_ok=True)
    with open(os.path.join(tree, "gamma.txt"), "w", encoding="utf-8") as fh:
        fh.write("not a folder\n")
    try:
        os.symlink(os.path.join(tree, "Alpha"), os.path.join(tree, "link"),
                   target_is_directory=True)
    except OSError:
        pass
    if os.name == "nt":
        import _winapi
        try:
            _winapi.CreateJunction(os.path.join(tree, "beta"), os.path.join(tree, "junction"))
        except OSError:
            pass
    root = os.path.dirname(os.path.abspath(brain))
    for path in [None, "", tree, tree + os.sep, os.path.join(tree, "zeta"),
                 os.path.join(tree, "zeta", "deep"), os.path.join(tree, "gamma.txt"),
                 os.path.join(tree, "missing"), os.path.join(tree, "gamma.txt", "x"),
                 os.path.join(tree, "link"), os.path.join(tree, "junction"),
                 "relative/path", root, brain, os.path.join(brain, "artifacts"),
                 tree.replace(os.sep, "/"), os.path.join(tree, ".", "zeta"),
                 os.path.join(tree, "zeta", "..")]:
        ask("folders", "/api/sources/folders", enc({"path": path}) if path is not None else "")

    for query in [enc({"q": "needle"}), enc({"q": "needle", "limit": 2}),
                  enc({"q": "needle", "limit": 2, "offset": 3}), enc({"q": "needle", "offset": -2}),
                  enc({"q": "needle", "limit": -1}), enc({"q": "  "}), "", "q=",
                  enc({"q": "x" * 501}), enc({"q": "needle", "collection": "col-words"}),
                  enc({"q": "needle", "collection": "Ä words"}),
                  enc({"q": "needle", "collection": "nope"}), enc({"q": "café"}),
                  enc({"q": "needle", "limit": "x"}), enc({"q": "", "offset": "y"}),
                  enc({"q": "needle", "continuation": "srch1.junk"}),
                  enc({"q": "needle", "continuation": "srch1.A"}),
                  enc({"q": "needle", "continuation": "srch1.e30"}),
                  enc({"q": "needle", "continuation": "srch1.WzFd"}),
                  enc({"q": "needle", "continuation": "elsewhere"})]:
        ask("search", "/api/sources/search", query)
    first = ask("search", "/api/sources/search", enc({"q": "e"}))
    token = (first.get("next") or {}).get("continuation") if isinstance(first.get("next"), dict) else None
    token = token or (first.get("coverage") or {}).get("continuation") or first.get("continuation")
    if token:
        ask("search", "/api/sources/search", enc({"q": "e", "continuation": token}))
        ask("search", "/api/sources/search", enc({"q": "other", "continuation": token}))
    # `/api/references` (`_routes`): `find`, now with acquired material after the record's hits.
    surface = worker.Surface(brain, corpus=corpus)
    for query in [enc({"q": "notes"}), enc({"q": "NOTES", "limit": 2}), enc({"q": "#notes"}),
                  enc({"q": "@café"}), enc({"q": "café"}), enc({"q": "needle"}),
                  enc({"q": "needle", "limit": 3}), enc({"q": "entry"}), enc({"q": "an entry title"}),
                  enc({"q": "body"}), enc({"q": "md"}), enc({"q": "a.md"}), enc({"q": "zzz-none"}),
                  enc({"q": "x" * 501}), enc({"q": "  "}), "", enc({"q": "e", "limit": 50}),
                  enc({"q": "index"}), enc({"q": "people"}), enc({"q": "thing"}),
                  enc({"q": "alpha"}), enc({"q": "menü"})]:
        parsed = urllib.parse.parse_qs(query)
        one = lambda k, d=None: (parsed.get(k) or [d])[0]  # noqa: E731
        case = {"route": "references", "path": "/api/references", "query": query}
        try:
            value = surface.find(one("q", "") or "", int(one("limit", 12)),
                                 here=one("conversation"))
            case["body"] = json.dumps(value, default=str)
        except Exception as failure:  # noqa: BLE001
            case["raises"] = type(failure).__name__
        cases.append(case)
    print(json.dumps({"cases": cases}))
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
    elif what == "owner-wire":
        owner_wire(where)
    elif what == "descriptors":
        from mentis.sources import registry
        print(json.dumps(registry.descriptors()))
    else:
        raise SystemExit(f"no {what!r}")
