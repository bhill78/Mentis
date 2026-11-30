"""A Brain with distinctive content to delete permanently, and what to look for in its files
afterwards. Shared by the file-level erasure gates (`test_erasure_files.py`,
`test_erasure_upgrade.py`). Not collected by itself.

`python tests/_erasure_world.py <what> <brain> [args]` is the process a test kills: it opens the
Brain, does one thing and dies with `os._exit(KILLED)` at the named point, as a crash would.
"""
from __future__ import annotations

import contextlib
import json
import os
import pathlib
import shutil
import sqlite3
import subprocess
import sys
import time

REPO = pathlib.Path(__file__).resolve().parents[1]
if str(REPO) not in sys.path:
    sys.path.insert(0, str(REPO))

import mentis.api as api  # noqa: E402
from mentis import artifacts  # noqa: E402
from mentis.conversation import erasure as ER  # noqa: E402
from mentis.conversation import posting, versions  # noqa: E402
from mentis.spine import erasure as SE  # noqa: E402
from mentis.spine import migrations as M  # noqa: E402
from mentis.web import fixture  # noqa: E402

KILLED = 77
#: every word of these is nowhere else in a fixture Brain
SEEDS = {
    "name": "ZQNAMEa7k2 vellichor",
    "renamed": "ZQRENAMEDk3w9 petrichor",
    "post": "ZQPOSTa1x4 sonderling",
    "reply": "ZQREPLYc9y5 quillfeather",
    "edited": "ZQEDITEDe2z6 brumewind",
    "topic": "ZQTOPICg4v7 lanternfish",
    "file": "ZQFILENAMEi6u8-mossglade.txt",
    "bytes": "ZQBYTESm8p0 undertow",
    "material": "ZQMATERIALo1q2 fenwarbler",
    "detail": "ZQDETAILs3t4 emberglass",
}
#: the words of a second Conversation, deleted later; none is part of another
LATER_SEEDS = {
    "name": "ZYNAMEf5m1 harbinger",
    "renamed": "ZYRENAMEDg6n2 juniperry",
    "post": "ZYPOSTh7p3 kestrelwing",
    "reply": "ZYREPLYj8q4 limestone",
    "edited": "ZYEDITEDk9r5 meadowlark",
    "topic": "ZYTOPICm1s6 nightshade",
    "file": "ZYFILENAMEn2t7-orchardy.txt",
    "bytes": "ZYBYTESp3u8 pinnacle",
    "material": "ZYMATERIALq4v9 rainwater",
    "detail": "ZYDETAILr5w1 silverfern",
}
#: content that stays: a second Conversation's, never deleted by `delete`
KEPT = "ZKKEPTw5n3 cobblestone"


def words(text: str) -> set:
    """The lowercase words of `text` long enough not to occur by chance."""
    import re
    return {w for w in re.findall(r"[a-z0-9]{6,}", text.lower())}


def seeded_words(seeds=SEEDS) -> set:
    out = set()
    for key, value in seeds.items():
        if key != "bytes":
            out |= words(value)
    return out - {"txt"}


def _text(s):
    return [{"type": "text", "text": s}]


def conversation(cv, corpus, me, who, seeds, *, extra_posts=0, tag=""):
    """A Conversation whose every kind of content says one of `seeds`."""
    c = cv.open_conversation(seeds["name"], attributed_to=me)
    cv.rename_conversation(c, seeds["renamed"], by=me)
    p1 = cv.say(c, me, _text(seeds["post"] + " the first post"))
    p2 = cv.say(c, me, _text(seeds["reply"] + " a reply"), replies_to=p1)
    p3 = cv.say(c, me, _text("to be edited"))
    versions.edit(cv, p3, by=me, text=seeds["edited"] + " edited words")
    t = cv.open_topic(c, seeds["topic"], attributed_to=me)
    cv.assign_topic(p1, t)
    st = artifacts.stage(corpus.root, (seeds["bytes"] + tag).encode(), "text/plain")
    posting.post(cv, corpus, c, {"author": me, "parts": [
        {"type": "text", "text": "with a file"},
        {"type": "file", "ref": st["staged"], "alt": seeds["file"],
         "media_type": "text/plain"}]}, written_by=lambda: None)
    corpus._store.append_delivery({
        "id": "dlv-" + os.urandom(6).hex(), "execution": "exe-" + os.urandom(6).hex(),
        "conversation": c, "participant": who["@Nadia"], "runtime": "claude",
        "mechanism": "stub", "at": time.time(),
        "material": {"text": seeds["material"] + " delivered"},
        "behavioural_sources": [], "operation_ok": True})
    cv.record_act(actor=who["@Nadia"], act="turn-said", conversation=c, turn=p2,
                  about=[p2], detail={"said": seeds["detail"] + " in an act"})
    # many rows, so index segments merge and table pages split and rebalance
    many = []
    for i in range(extra_posts):
        word = f"zqmany{tag or 'a'}{i:05d}x"
        many.append(word)
        cv.say(c, me, _text(f"{word} " + "filler " * (i % 23) + seeds["post"].split()[1]))
    return {"id": c, "posts": [p1, p2, p3], "many": many}


@contextlib.contextmanager
def at_schema(count: int):
    """This process is a release whose schema ends at the first `count` migrations."""
    held = M.MIGRATIONS
    M.MIGRATIONS = held[:count]
    try:
        yield
    finally:
        M.MIGRATIONS = held


class _Unrepaired:
    """The connection the pre-fix erasure wrote through: no index merge, freed space kept."""

    def __init__(self, conn):
        self._conn = conn

    def execute(self, sql, *args):
        if "'optimize'" in sql:
            return self._conn.execute("SELECT 1 WHERE 0")
        return self._conn.execute(sql, *args)

    def __getattr__(self, name):
        return getattr(self._conn, name)


@contextlib.contextmanager
def unrepaired_erasure(store):
    """The defect 0004 shipped with, as a Brain that ran it holds it (TEST, the preview):
    an erasure that leaves the index's old segments and writes without zeroing."""
    real = SE.write_rows

    def write_rows(conn, deletion, planned):
        conn.execute("PRAGMA secure_delete=OFF")
        return real(_Unrepaired(conn), deletion, planned)

    SE.write_rows = write_rows
    store._conn.execute("PRAGMA secure_delete=OFF")
    try:
        yield
    finally:
        SE.write_rows = real
        store._conn.execute("PRAGMA secure_delete=ON")


class World:
    def __init__(self, root: str):
        self.root = str(root)
        self.corpus = None

    def open(self):
        self.corpus = api.open_corpus(self.root, access="write")
        self.cv = api.brain(self.corpus).conversations
        return self

    def close(self):
        if self.corpus is not None:
            self.corpus.close()
            self.corpus = None

    def __enter__(self):
        return self.open()

    def __exit__(self, *_):
        self.close()


def build(root: str, *, extra_posts: int = 0) -> dict:
    """A Brain at the current schema (or `at_schema`'s) with the fixture's people, a
    Conversation to delete, one that stays, and one for a later deletion."""
    root = str(root)
    M.create_brain(root)
    built = fixture.build(root)
    # a seed the fixture's own content said would prove nothing
    clash = found_in_files(root, seeded_words() | seeded_words(LATER_SEEDS) | words(KEPT))
    assert clash == {}, clash
    ids = {"root": root, "me": built["who"]["@brian"], "who": built["who"]}
    with World(root) as w:
        ids["doomed"] = conversation(w.cv, w.corpus, ids["me"], ids["who"], SEEDS,
                                     extra_posts=extra_posts)
        kept = w.cv.open_conversation("kept " + KEPT, attributed_to=ids["me"])
        w.cv.say(kept, ids["me"], _text(KEPT + " stays where it is"))
        ids["kept"] = kept
        ids["later_seeds"] = LATER_SEEDS
        ids["later"] = conversation(w.cv, w.corpus, ids["me"], ids["who"], LATER_SEEDS,
                                    tag="later")
    return ids


def trash(w: World, cid: str, me: str):
    w.cv.change_conversation_state(cid, "trash", by=me)


def delete(w: World, cid: str, me: str, *, trashed: bool = False) -> dict:
    if not trashed:
        trash(w, cid, me)
    impact = ER.impact(w.cv, cid)
    return ER.delete(w.cv, cid, by=me, token=impact["token"])


# -- what the files hold -------------------------------------------------------------------

def files(root: str) -> list:
    """Every file of the Brain: its folder and its siblings (`<brain>.*`)."""
    root = pathlib.Path(root)
    found = [p for p in root.rglob("*") if p.is_file()]
    for sibling in root.parent.glob(root.name + ".*"):
        found.extend([sibling] if sibling.is_file()
                     else [p for p in sibling.rglob("*") if p.is_file()])
    return found


def found_in_files(root: str, needles: set, *, also=()) -> dict:
    """{file: the needles its bytes hold, case folded}, over every Brain file and `also`
    (directories of temporary files)."""
    paths = files(root)
    for top in also:
        paths += [p for p in pathlib.Path(top).rglob("*") if p.is_file()]
    wanted = {n.lower().encode() for n in needles}
    out = {}
    for path in paths:
        try:
            raw = path.read_bytes().lower()
        except (PermissionError, FileNotFoundError):
            continue                       # a lock file another holder keeps
        got = sorted(n.decode() for n in wanted if n in raw)
        if got:
            out[str(path)] = got
    return out


def vocabulary(root: str) -> dict:
    """The terms of both search indexes, through `fts5vocab`, on a connection of its own."""
    conn = sqlite3.connect(os.path.join(root, "corpus.db"))
    try:
        out = {}
        for table in ("entry_fts", "entry_fts_trigram"):
            conn.execute(f"CREATE VIRTUAL TABLE temp.v_{table} USING "
                         f"fts5vocab('main', '{table}', 'row')")
            out[table] = {r[0] for r in conn.execute(f"SELECT term FROM temp.v_{table}")}
        return out
    finally:
        conn.close()


def in_index_storage(root: str, needles: set) -> list:
    """Needles in what FTS5 stores: its segment blocks, segment keys and content rows."""
    conn = sqlite3.connect(f"file:{pathlib.Path(root).as_posix()}/corpus.db?mode=ro", uri=True)
    wanted = {n.lower().encode() for n in needles}
    found = set()
    try:
        for table in ("entry_fts", "entry_fts_trigram"):
            for sql in (f"SELECT block FROM {table}_data",
                        f"SELECT term FROM {table}_idx",
                        f"SELECT * FROM {table}_content"):
                for row in conn.execute(sql):
                    for value in row:
                        if isinstance(value, str):
                            value = value.encode()
                        if isinstance(value, bytes):
                            low = value.lower()
                            found |= {(table, n.decode()) for n in wanted if n in low}
    finally:
        conn.close()
    return sorted(found)


def trigrams(needles: set) -> set:
    return {w[i:i + 3] for w in needles for i in range(len(w) - 2)}


def live_trigrams(root: str) -> set:
    """Every trigram of every live index row's words (what the trigram vocabulary may hold)."""
    conn = sqlite3.connect(f"file:{pathlib.Path(root).as_posix()}/corpus.db?mode=ro", uri=True)
    try:
        out = set()
        for title, text in conn.execute("SELECT title, text FROM entry_fts_trigram"):
            for value in (title or "", text or ""):
                low = value.lower()
                out.update(low[i:i + 3] for i in range(len(low) - 2))
        return out
    finally:
        conn.close()


def assert_gone(root: str, needles: set, *, also=()):
    """Permanently deleted words are in no Brain file (main database, write-ahead log, shared
    memory, free pages, ledger, any sibling), in no temporary directory given, in neither
    vocabulary and in nothing FTS5 stores."""
    left = found_in_files(root, needles, also=also)
    assert left == {}, left
    assert in_index_storage(root, needles) == []
    vocab = vocabulary(root)
    terms = vocab["entry_fts"]
    assert not {t for t in terms for n in needles if n in t}
    # no trigram in the index that no live row's words hold
    stray = {t for t in vocab["entry_fts_trigram"]} - live_trigrams(root)
    assert not stray, sorted(stray)[:20]


def records(root: str) -> dict:
    """Every row of the record streams, byte for byte."""
    conn = sqlite3.connect(f"file:{pathlib.Path(root).as_posix()}/corpus.db?mode=ro", uri=True)
    try:
        return {(t, r[0]): tuple(r) for t in ("entry", "operational", "delivery", "erasure")
                for r in conn.execute(f"SELECT * FROM {t} ORDER BY seq")}
    finally:
        conn.close()


def sound(root: str) -> None:
    """Integrity and the record chain, as the product checks them."""
    out = M.verify(root)
    assert out["integrity_check"] == ["ok"], out["integrity_check"]
    assert out["chain"]["intact"], out["chain"]
    assert not out["foreign_key_violations"]


def copy(source: str, target: str) -> str:
    """A copy of a closed Brain, its siblings too."""
    source, target = pathlib.Path(source), pathlib.Path(target)
    target.parent.mkdir(parents=True, exist_ok=True)
    shutil.copytree(source, target)
    for sibling in source.parent.glob(source.name + ".*"):
        to = target.parent / (target.name + sibling.name[len(source.name):])
        (shutil.copytree if sibling.is_dir() else shutil.copyfile)(sibling, to)
    return str(target)


def kill_at(what: str, root: str, *args: str, temp: str | None = None) -> None:
    """Run `what` in a process of its own, which dies at the point it names."""
    env = dict(os.environ)
    env["PYTHONPATH"] = str(REPO) + os.pathsep + env.get("PYTHONPATH", "")
    if temp:
        pathlib.Path(temp).mkdir(parents=True, exist_ok=True)
        # where SQLite makes its temporary files, so they can be looked through
        env.update(SQLITE_TMPDIR=temp, TMPDIR=temp, TMP=temp, TEMP=temp)
    got = subprocess.run([sys.executable, str(pathlib.Path(__file__)), what, str(root), *args],
                         env=env, capture_output=True, text=True, timeout=600)
    assert got.returncode == KILLED, (got.returncode, got.stdout[-3000:], got.stderr[-3000:])


def _die(*_a, **_k):
    sys.stdout.flush()
    os._exit(KILLED)


def _child(argv) -> int:
    what, root = argv[0], argv[1]
    if what == "migrate":
        label = argv[2]
        M.apply(root, hook=lambda at: _die() if at == label else None)
    elif what == "remediate":
        from mentis.spine import remediation
        label = argv[2]
        remediation.remediate(root, hook=lambda at: _die() if at == label else None)
    elif what == "delete":
        cid, me, point = argv[2], argv[3], argv[4]
        w = World(root).open()
        trash(w, cid, me)
        if point == "inside-transaction":
            real = SE.write_rows

            def write_rows(*a):
                real(*a)
                _die()
            SE.write_rows = write_rows
        elif point == "after-ledger-before-commit":
            real_ledger = SE.ledger_record

            def ledger_record(*a):
                real_ledger(*a)
                _die()
            SE.ledger_record = ledger_record
        elif point == "after-commit-before-cleanup":
            ER._after_commit = _die
        elif point == "before-checkpoint":
            w.corpus._store.checkpoint = _die
        delete(w, cid, me, trashed=True)
    else:
        raise SystemExit(f"unknown {what}")
    print(json.dumps({"reached the end": what}))
    return 1


if __name__ == "__main__":
    sys.exit(_child(sys.argv[1:]))
