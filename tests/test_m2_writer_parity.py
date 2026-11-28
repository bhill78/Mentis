"""M2: the Rust Brain writer against Python's `Store`, row for row and hash for hash.

The same sequence of write transactions is applied to two copies of one Brain: through Python's
`Store` (with the Conversation write guard installed, as the server has it) into one, and through
the Rust writer task (`crates/mentis-record/examples/write_sequence.rs`) into the other. Then:

- every answer is the same (the ids written, or the same refusal);
- every row of `entry`, `operational`, `delivery`, `erasure`, `ref_index`, `ref_index_mark` and
  `sqlite_sequence` is the same, history included (an erasure rewrites old rows);
- Python's `verify_chain` and Rust's verifier accept both copies;
- readers beside each writer (Rust read scopes and Python read-only connections) never see a
  torn atomic group or a chain tail that doesn't link.

The copies are made with SQLite's backup API from a read-only connection (AGENTS.md "Brains") into a
temporary directory and removed afterwards. With `MENTIS_M2_BRAIN` naming a Brain directory, its
copy is the base; otherwise a new Brain is created. Never pointed at a real Brain for writing.

Run by hand for evidence: `python -m tests.test_m2_writer_parity [<brain dir>]`.
"""

from __future__ import annotations

import hashlib
import json
import os
import shutil
import sqlite3
import subprocess
import sys
import tempfile
import threading
from pathlib import Path

REPO = Path(__file__).resolve().parent.parent
GROUP = "ffff0000"


def _target() -> Path:
    return Path(os.environ.get("CARGO_TARGET_DIR") or REPO / "target")


def _driver() -> Path:
    exe = _target() / "release" / "examples" / ("write_sequence.exe" if os.name == "nt"
                                                 else "write_sequence")
    if not exe.is_file():
        subprocess.run(["cargo", "build", "--release", "-p", "mentis-record", "--example",
                        "write_sequence"], cwd=REPO, check=True)
    return exe


def _copy(src_db: Path, dest_dir: Path) -> Path:
    """SQLite's backup, from a read-only connection."""
    dest_dir.mkdir(parents=True)
    src = sqlite3.connect(f"file:{src_db.as_posix()}?mode=ro", uri=True)
    dst = sqlite3.connect(dest_dir / "corpus.db")
    try:
        src.backup(dst)
    finally:
        dst.close()
        src.close()
    return dest_dir


def _id(prefix: str, *label) -> str:
    return f"{prefix}-" + hashlib.sha256(repr(label).encode()).hexdigest()[:12]


def _gid(prefix: str, k: int) -> str:
    return f"{prefix}-{GROUP}{k:04x}"


def sequence(conversations: list[str], groups: int = 300) -> list[dict]:
    """The transactions both writers apply. Deterministic."""
    at = [1795000000.123456]

    def t():
        at[0] += 0.001001
        return at[0]

    c_live = conversations[0] if conversations else _id("ent", "conv-live")
    c_trash, c_gone = _id("ent", "conv-trash"), _id("ent", "conv-gone")
    who = "owner"
    txs: list[dict] = []

    def entry(eid, *, family="entry", def_name="contribution", body=None, link=None, **kw):
        row = {"id": eid, "family": family, "def_name": def_name, "def_version": 1,
               "body": body if body is not None else {}, "attributed_to": who,
               "written_by": "m2-parity", "recorded_at": t(), "origin": None}
        if link:
            row.update(link_from=link[0], link_to=link[1], link_relation=link[2],
                       link_relation_version=1)
        row.update(kw)
        return row

    def act(aid, name, **kw):
        row = {"id": aid, "at": t(), "actor": who, "act": name}
        row.update(kw)
        return row

    def dlv(did, **kw):
        row = {"id": did, "execution": _id("exe", did), "mechanism": "mcp", "at": t(),
               "material": {}, "operation_ok": True}
        row.update(kw)
        return row

    # 1. a definition (skipped by the index, but its mark moves) and a conversation of our own
    txs.append({"tx": [{"entry": entry(_id("ent", "def"), family="definition",
                                       def_name="m2-probe", body={"fields": ["a", "b"]})}]})
    for c in (c_trash, c_gone):
        txs.append({"tx": [{"entry": entry(c, def_name="conversation",
                                           body={"title": f"m2 {c}"})}]})
    # 2. a post homed in a conversation: body with parts refs, ids in keys and text, odd values
    post = _id("ent", "post")
    weird = {"parts": [{"type": "text", "text": "see ent-0123456789ab, é—见 😀 \u0001"},
                       {"type": "ref", "ref": c_live}, {"type": "ref", "ref": "not-an-id"}],
             "numbers": [0.1, 1e16, 1e-07, -0.0, 5e-324, 123456789012345678901234567890,
                         float("nan"), float("inf"), 1.5, 810299654.76953125],
             "keyed": {_id("adm", "k"): True, "x" + _id("opr", "nope"): 1},
             "nested": [[[[{"deep": "dlv-00112233aabb"}]]]], "addressed_to": []}
    txs.append({"tx": [
        {"entry": entry(post, body=weird)},
        {"entry": entry(_id("ent", "post-link"), def_name="in-conversation",
                        body={"reason": "said here " + c_live},
                        link=(post, c_live, "in-conversation"))},
        {"act": act(_id("opr", "said"), "turn-said", conversation=c_live, turn=post,
                    about=[post, c_live, post, "", 7], detail={"why": "ent-aaaaaaaabbbb"},
                    because="answers opr-ccccccccdddd")},
    ]})
    # 3. acts: empty about/detail, the erasure marker form, a None detail, a long text
    txs.append({"tx": [{"act": act(_id("opr", "bare"), "work-started")}]})
    txs.append({"tx": [{"act": act(_id("opr", "marker"), "probe", detail={"erased": "opr-x"},
                                   about=[])}]})
    txs.append({"tx": [{"act": act(_id("opr", "long"), "probe",
                                   detail={"text": "ünïcode " * 500, "n": [1, 2.25, None]},
                                   about={"ent-0123456789ab": 1})}]})
    # 4. deliveries
    txs.append({"tx": [{"delivery": dlv(_id("dlv", "d1"), conversation=c_live,
                                        material={"post": post, "text": "ref " + c_live},
                                        behavioural_sources=[_id("ent", "persona")])}]})
    # 5. a batch of entries in one statement path (append_entries), then a home learned later
    a, b = _id("ent", "batch-a"), _id("ent", "batch-b")
    txs.append({"tx": [{"entries": [
        entry(a, body={"parts": [{"type": "text", "text": "a"}], "mentions": b}),
        entry(b, body={"text": "b names " + a}),
        entry(_id("ent", "batch-l"), def_name="in-conversation", body={},
              link=(a, c_trash, "in-conversation")),
    ]}]})
    # 6. Trash: then writes into it are refused, and what Trash allows is not
    txs.append({"tx": [{"act": act(_id("opr", "trash"), "conversation-trashed",
                                   conversation=c_trash)}]})
    txs.append({"tx": [{"entry": entry(_id("ent", "into-trash"), def_name="in-conversation",
                                       body={}, link=(_id("ent", "x"), c_trash,
                                                      "in-conversation"))}]})
    txs.append({"tx": [{"act": act(_id("opr", "trash-said"), "turn-said",
                                   conversation=c_trash)}]})
    txs.append({"tx": [{"act": act(_id("opr", "trash-stop"), "execution-stop-asked",
                                   conversation=c_trash)}]})
    txs.append({"tx": [{"delivery": dlv(_id("dlv", "trash"), conversation=c_trash)}]})
    # a reply to a post homed in Trash, found by the walk
    txs.append({"tx": [{"entry": entry(_id("ent", "reply"), def_name="responds-to", body={},
                                       link=(_id("ent", "r"), a, "responds-to"))}]})
    # 7. a transaction refused half way: nothing of it lands, and its seq is handed out again
    txs.append({"tx": [{"act": act(_id("opr", "half-1"), "probe")},
                       {"act": act(_id("opr", "half-2"), "turn-said", conversation=c_trash)}]})
    # 8. permanent deletion of a conversation's rows (the sanctioned erasure)
    g_post, g_act, g_dlv = _id("ent", "gone-post"), _id("opr", "gone-act"), _id("dlv", "gone")
    txs.append({"tx": [
        {"entry": entry(g_post, body={"parts": [{"type": "text", "text": "secret " + post}]})},
        {"entry": entry(_id("ent", "gone-link"), def_name="in-conversation", body={},
                        link=(g_post, c_gone, "in-conversation"))},
        {"act": act(g_act, "turn-said", conversation=c_gone, turn=g_post,
                    detail={"text": "secret " + post}, because="said " + post)},
        {"delivery": dlv(g_dlv, conversation=c_gone, material={"post": g_post, "ref": post})},
    ]})
    txs.append({"tx": [{"act": act(_id("opr", "gone-trash"), "conversation-trashed",
                                   conversation=c_gone)}]})
    deletion = act(_id("opr", "gone-del"), "conversation-deleted", conversation=c_gone,
                   about=[c_gone], detail={"conversation": c_gone})
    txs.append({"tx": [{"erase": {"deletion": deletion, "targets": [
        ["entry", g_post], ["operational", g_act], ["delivery", g_dlv], ["entry", g_post]]}}]})
    txs.append({"tx": [{"act": act(_id("opr", "after-del"), "execution-stop-asked",
                                   conversation=c_gone)}]})
    txs.append({"tx": [{"act": act(_id("opr", "after-del-key"), "operation-keyed",
                                   conversation=c_gone)}]})
    txs.append({"tx": [{"erase": {"deletion": act(_id("opr", "missing-del"),
                                                  "conversation-deleted"),
                                  "targets": [["entry", _id("ent", "nothing")]]}}]})
    # 9. load: atomic groups, one entry + act + delivery each, read beside the writer
    for k in range(groups):
        e = _gid("ent", k)
        txs.append({"tx": [
            {"entry": entry(e, body={"parts": [{"type": "text", "text": f"group {k}"}]})},
            {"act": act(_gid("opr", k), "turn-said", conversation=c_live, turn=e,
                        about=[e], detail={"k": k, "at": t()})},
            {"delivery": dlv(_gid("dlv", k), conversation=c_live, material={"turn": e})},
        ]})
    return txs


TABLES = {
    "entry": "SELECT * FROM entry ORDER BY seq",
    "operational": "SELECT * FROM operational ORDER BY seq",
    "delivery": "SELECT * FROM delivery ORDER BY seq",
    "erasure": "SELECT * FROM erasure ORDER BY seq",
    "ref_index": "SELECT src, src_conversation, target, kind FROM ref_index "
                 "ORDER BY src, target, kind",
    "ref_index_mark": "SELECT * FROM ref_index_mark",
    "sqlite_sequence": "SELECT * FROM sqlite_sequence ORDER BY name",
}


def digests(db: Path) -> dict:
    conn = sqlite3.connect(f"file:{db.as_posix()}?mode=ro", uri=True)
    try:
        out = {}
        for name, query in TABLES.items():
            h, n = hashlib.sha256(), 0
            for row in conn.execute(query):
                h.update(repr(tuple(row)).encode("utf-8"))
                n += 1
            out[name] = {"rows": n, "sha256": h.hexdigest()}
        return out
    finally:
        conn.close()


def first_difference(a: Path, b: Path) -> str | None:
    ca = sqlite3.connect(f"file:{a.as_posix()}?mode=ro", uri=True)
    cb = sqlite3.connect(f"file:{b.as_posix()}?mode=ro", uri=True)
    try:
        for name, query in TABLES.items():
            ra, rb = ca.execute(query).fetchall(), cb.execute(query).fetchall()
            for x, y in zip(ra, rb):
                if x != y:
                    return f"{name}: {x!r} != {y!r}"
            if len(ra) != len(rb):
                return f"{name}: {len(ra)} rows != {len(rb)}"
        return None
    finally:
        ca.close()
        cb.close()


class Readers:
    """Python read-only connections beside a writer, each check in one read transaction."""

    def __init__(self, db: Path, n: int = 3):
        self.db, self.stop = db, threading.Event()
        self.seen = {"snapshots": 0, "torn_groups": 0, "broken_tails": 0, "errors": 0}
        self.lock = threading.Lock()
        self.threads = [threading.Thread(target=self._run, daemon=True) for _ in range(n)]

    def _run(self):
        conn = sqlite3.connect(f"file:{self.db.as_posix()}?mode=ro", uri=True,
                               isolation_level=None, timeout=5)
        try:
            while not self.stop.is_set():
                try:
                    conn.execute("BEGIN")
                    e, o, d = conn.execute(
                        "SELECT (SELECT COUNT(*) FROM entry WHERE id GLOB 'ent-ffff0000[0-9a-f]*'),"
                        "(SELECT COUNT(*) FROM operational WHERE id GLOB 'opr-ffff0000[0-9a-f]*'),"
                        "(SELECT COUNT(*) FROM delivery WHERE id GLOB 'dlv-ffff0000[0-9a-f]*')"
                    ).fetchone()
                    broken = 0
                    for t in ("entry", "operational", "delivery"):
                        rows = conn.execute(
                            f"SELECT prev_hash, hash FROM (SELECT seq, prev_hash, hash FROM {t} "
                            f"ORDER BY seq DESC LIMIT 64) ORDER BY seq").fetchall()
                        broken += any(rows[i][0] != rows[i - 1][1] for i in range(1, len(rows)))
                    conn.execute("COMMIT")
                except sqlite3.Error:
                    with self.lock:
                        self.seen["errors"] += 1
                    continue
                with self.lock:
                    self.seen["snapshots"] += 1
                    self.seen["torn_groups"] += not (e == o == d)
                    self.seen["broken_tails"] += broken
        finally:
            conn.close()

    def __enter__(self):
        for t in self.threads:
            t.start()
        return self

    def __exit__(self, *exc):
        self.stop.set()
        for t in self.threads:
            t.join()


def apply_python(root: Path, txs: list[dict]) -> list[dict]:
    sys.path.insert(0, str(REPO))
    from mentis.conversation.erasure import ConversationNotWritable, Guard
    from mentis.spine.store import Store

    store = Store(str(root), access="write")
    store.write_guard = Guard(store)
    answers = []
    try:
        for line in txs:
            ids = []
            try:
                with store.write():
                    for op in line["tx"]:
                        if "entry" in op:
                            ids.append(store.append_entry(_record(op["entry"]))["id"])
                        elif "entries" in op:
                            ids += [r["id"] for r in store.append_entries(
                                [_record(e) for e in op["entries"]])]
                        elif "act" in op:
                            ids.append(store.append_operational(op["act"])["id"])
                        elif "delivery" in op:
                            ids.append(store.append_delivery(op["delivery"])["id"])
                        elif "erase" in op:
                            done = store.erase(op["erase"]["deletion"],
                                               [tuple(x) for x in op["erase"]["targets"]])
                            ids.append(f"{done['act']}:{done['rows']}:{done['digest']}")
                answers.append({"ok": ids})
            except ConversationNotWritable as e:
                answers.append({"refused": e.refusal["code"]})
            except LookupError:
                answers.append({"refused": "erasure"})
    finally:
        store.close()
    return answers


def _record(flat: dict) -> dict:
    """`_flatten`'s inverse: the record `append_entry` takes."""
    rec = {k: flat.get(k) for k in ("id", "family", "body", "attributed_to", "written_by",
                                     "recorded_at", "origin")}
    if flat.get("def_name") is not None or flat.get("def_version") is not None:
        rec["definition"] = {"name": flat.get("def_name"), "version": flat.get("def_version")}
    if flat.get("link_relation") is not None or flat.get("link_from") is not None:
        rec["link"] = {"from": flat.get("link_from"), "to": flat.get("link_to"),
                       "relation": flat.get("link_relation"),
                       "relation_version": flat.get("link_relation_version")}
    return rec


def apply_rust(root: Path, ops_file: Path, readers: int = 4) -> tuple[list[dict], dict]:
    done = subprocess.run([str(_driver()), "write", str(root), str(ops_file), "--readers",
                           str(readers)], capture_output=True, text=True, encoding="utf-8")
    assert done.returncode == 0, done.stderr
    return ([json.loads(line) for line in done.stdout.splitlines() if line.strip()],
            json.loads(done.stderr.strip().splitlines()[-1]))


def verify_python(root: Path) -> dict:
    from mentis.spine.store import Store
    store = Store(str(root), access="read")
    try:
        got = store.verify_chain()
    finally:
        store.close()
    got.pop("note", None)
    return got


def verify_rust(root: Path) -> dict:
    done = subprocess.run([str(_driver()), "verify", str(root)], capture_output=True, text=True,
                          encoding="utf-8")
    return {"exit": done.returncode, "intact": '"intact": true' in done.stdout,
            "out": done.stdout.strip()[:400]}


def conversations_in(db: Path) -> list[str]:
    conn = sqlite3.connect(f"file:{db.as_posix()}?mode=ro", uri=True)
    try:
        return [r[0] for r in conn.execute(
            "SELECT id FROM entry WHERE def_name = 'conversation' ORDER BY seq DESC LIMIT 3")]
    finally:
        conn.close()


def run(base: Path | None, work: Path, groups: int = 300) -> dict:
    source = work / "source"
    if base is not None:
        _copy(base / "corpus.db", source)
    else:
        sys.path.insert(0, str(REPO))
        from mentis.api import create_corpus
        created = create_corpus(str(source))
        close = getattr(created, "close", None)
        if close:
            close()
    py, rs = _copy(source / "corpus.db", work / "py"), _copy(source / "corpus.db", work / "rs")
    txs = sequence(conversations_in(source / "corpus.db"), groups)
    ops_file = work / "ops.jsonl"
    ops_file.write_text("\n".join(json.dumps(t, ensure_ascii=False) for t in txs) + "\n",
                        encoding="utf-8")
    before = digests(source / "corpus.db")
    with Readers(py / "corpus.db") as py_readers:
        py_answers = apply_python(py, txs)
    with Readers(rs / "corpus.db") as rs_py_readers:
        rs_answers, rust_readers = apply_rust(rs, ops_file)
    after_py, after_rs = digests(py / "corpus.db"), digests(rs / "corpus.db")
    return {
        "base": str(base) if base else "new Brain",
        "transactions": len(txs),
        "answers_equal": py_answers == rs_answers,
        "answers_differ_at": next((i for i, (a, b) in enumerate(zip(py_answers, rs_answers))
                                   if a != b), None),
        "refusals": sorted({a["refused"] for a in py_answers if "refused" in a}),
        "rows_before": {k: v["rows"] for k, v in before.items()},
        "rows_after": {k: v["rows"] for k, v in after_py.items()},
        "tables_equal": after_py == after_rs,
        "first_difference": None if after_py == after_rs else first_difference(
            py / "corpus.db", rs / "corpus.db"),
        "digests": after_rs,
        "verify_python": {"py": verify_python(py)["intact"], "rs": verify_python(rs)["intact"]},
        "verify_rust": {"py": verify_rust(py)["intact"], "rs": verify_rust(rs)["intact"]},
        "readers": {"python_beside_python": py_readers.seen,
                    "python_beside_rust": rs_py_readers.seen,
                    "rust_beside_rust": rust_readers},
        "_answers": (py_answers, rs_answers),
    }


def _assert_parity(got: dict) -> None:
    py_answers, rs_answers = got.pop("_answers")
    assert got["answers_equal"], (got["answers_differ_at"],
                                  py_answers[got["answers_differ_at"] or 0],
                                  rs_answers[got["answers_differ_at"] or 0])
    assert got["tables_equal"], got["first_difference"]
    assert got["refusals"] == ["conversation-deleted", "conversation-in-trash", "erasure"]
    assert got["verify_python"] == {"py": True, "rs": True}
    assert got["verify_rust"] == {"py": True, "rs": True}
    for who, seen in got["readers"].items():
        assert seen["snapshots"] > 0, who
        assert seen["torn_groups"] == 0 and seen["broken_tails"] == 0, (who, seen)


def test_rust_writer_writes_what_python_writes(tmp_path):
    base = os.environ.get("MENTIS_M2_BRAIN")
    got = run(Path(base) if base else None, tmp_path, groups=150)
    _assert_parity(got)


if __name__ == "__main__":
    brain = Path(sys.argv[1]) if len(sys.argv) > 1 else None
    work = Path(tempfile.mkdtemp(prefix="m2-parity-"))
    try:
        result = run(brain, work, groups=int(os.environ.get("M2_GROUPS", "500")))
        answers = result["_answers"]
        _assert_parity(result)
        print(json.dumps(result, indent=1, sort_keys=True))
    finally:
        shutil.rmtree(work, ignore_errors=True)
