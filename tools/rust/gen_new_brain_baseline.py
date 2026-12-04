"""Regenerates ``crates/mentis-install/src/new_brain_baseline.json`` from this Python library.

``mentis brain bootstrap`` (Rust, no Python) must write into a new Brain exactly what
``python -m mentis.bootstrap`` writes into one: the baseline, then the welcome tour. On a new
Brain every row is settled by the release data and this library; only ids and times are not. So
this runs the library's own setup on a new Brain, under a counting clock, and keeps the rows it
appends with every id it made replaced by a placeholder (``~1``, ``~2``; ``~owner`` is the
Brain's owner). The native command appends the same rows through the one writer.

    python tools/rust/gen_new_brain_baseline.py            # rewrites the file
    python tools/rust/gen_new_brain_baseline.py --check    # exits 1 if the file differs
"""

from __future__ import annotations

import argparse
import hashlib
import itertools
import json
import re
import sqlite3
import sys
import tempfile
import time
from pathlib import Path
from unittest import mock

REPO = Path(__file__).resolve().parents[2]
TARGET = REPO / "crates" / "mentis-install" / "src" / "new_brain_baseline.json"

#: Stands for the runtime `--runtime` names, in the rows only it writes.
RUNTIME = "claude"
_ID = re.compile(r"\b(ent|adm|opr|col|def)-[0-9a-f]{12}\b")
_CLOCK = 5_000_000_000.0
_MOMENT = re.compile(r"\b500000\d{4}\.\d+")


def _tick(moment: float) -> int:
    return round((moment - _CLOCK) * 1000)
ENTRY = ("id", "family", "def_name", "def_version", "body", "attributed_to", "written_by",
         "origin", "link_from", "link_to", "link_relation", "link_relation_version")
ACT = ("id", "actor", "act", "conversation", "turn", "execution", "runtime", "because",
       "caused_by", "about", "detail")


def _rows(root: Path) -> tuple[list, list]:
    database = sqlite3.connect(root / "corpus.db")
    database.row_factory = sqlite3.Row
    try:
        return ([dict(r) for r in database.execute("SELECT * FROM entry ORDER BY seq")],
                [dict(r) for r in database.execute("SELECT * FROM operational ORDER BY seq")])
    finally:
        database.close()


def _run(*, runtime=None, no_tour=False, dry_run=False):
    """(appended rows in the order written, setup's answer, the owner's id)."""
    from mentis import api
    from mentis.bootstrap import new_brain

    ticks = itertools.count()
    with tempfile.TemporaryDirectory(ignore_cleanup_errors=True) as scratch, \
            mock.patch.object(time, "time", lambda: _CLOCK + next(ticks) * 0.001):
        root = Path(scratch) / "brain"
        corpus = api.create_corpus(str(root))
        try:
            cv = api.brain(corpus).conversations
            # What `mentis brain create` leaves: the owner and the Welcome Conversation.
            owner = cv.create_participant("@owner", about="the owner")
            cv.open_conversation("Welcome", about="The first local Conversation in this Brain.",
                                 attributed_to=owner)
            entries, acts = _rows(root)
            held = (len(entries), len(acts))
            out = new_brain.setup(corpus, "@owner", runtime=runtime, no_tour=no_tour,
                                  dry_run=dry_run)
        finally:
            corpus.close()
        entries, acts = _rows(root)
    new = [("entry", _tick(r["recorded_at"]), r) for r in entries[held[0]:]]
    new += [("act", _tick(r["at"]), r) for r in acts[held[1]:]]
    new.sort(key=lambda x: x[1])
    return new, out, owner


class _Names:
    def __init__(self, owner):
        self.held = {owner: "~owner"}

    def __call__(self, text):
        def named(found):
            got = found.group(0)
            if got not in self.held:
                self.held[got] = f"{found.group(1)}-~{len(self.held)}"
            return self.held[got]
        return _ID.sub(named, text)


def _template(rows, out, owner) -> tuple[list, str]:
    names = _Names(owner)
    kept, part = [], "baseline"
    for kind, tick, row in rows:
        fields = ENTRY if kind == "entry" else ACT
        got = {"kind": kind, "part": part, "t": tick}
        for name in fields:
            value = row[name]
            if isinstance(value, str):
                value = _MOMENT.sub(lambda m: f"~t{_tick(float(m.group(0)))}~", names(value))
            got[name] = value
        text = json.dumps(got)
        if "500000" in text or "2128-" in text:
            raise SystemExit(f"a row holds a time this does not stand for: {text[:600]}")
        kept.append(got)
        if kind == "act" and row["act"] == "bootstrap-applied" \
                and json.loads(row["detail"]).get("step") == "baseline":
            part = "tour"
    return kept, names(json.dumps(out))


def _shape(rows) -> list:
    """The rows with their ids renumbered by position, to compare two captures."""
    names = _Names("~owner")
    shaped = []
    for r in rows:
        text = json.dumps({k: v for k, v in r.items() if k != "t"}, sort_keys=True)
        text = re.sub(r"~t\d+~", "~t~", text)
        shaped.append(re.sub(r"-~(\d+)", lambda m: names(f"ent-{int(m.group(1)):012x}"), text))
    return shaped


def captured() -> dict:
    sys.path.insert(0, str(REPO))
    from mentis.bootstrap import welcome

    plain, answer = _template(*_run())
    with_runtime, _ = _template(*_run(runtime=RUNTIME))
    only, _ = _template(*_run(no_tour=True))
    _, check = _template(*_run(dry_run=True))
    # Which rows `--runtime` adds: the ones the plain run has no counterpart of.
    extra = [dict(r, t=None) for r in with_runtime
             if r.get("def_name") == "runtime-default" or r.get("link_from") in
             {x["id"] for x in with_runtime if x.get("def_name") == "runtime-default"}]
    if len(with_runtime) != len(plain) + len(extra) or not extra:
        raise SystemExit("--runtime writes other rows than a runtime default; revisit this")
    others = [r for r in with_runtime if r["id"] not in {x["id"] for x in extra}]
    # Where they go: after the same row of the plain run.
    ids = [r["id"] for r in with_runtime]
    first = ids.index(extra[0]["id"])
    if ids[first:first + len(extra)] != [r["id"] for r in extra]:
        raise SystemExit("--runtime's rows are not written together; revisit this")
    if _shape(others) != _shape(plain):
        raise SystemExit("--runtime changes rows besides its own; revisit this")
    # Their own ids are numbered in the other capture: kept apart from the plain run's, and the
    # runtime they name left to the command.
    own = {x["id"]: x["id"].replace("-~", "-~r") for x in extra}
    for row in extra:
        for name, value in row.items():
            if isinstance(value, str):
                for was, now in own.items():
                    value = re.sub(re.escape(was) + r"(?!\d)", now, value)
                row[name] = value.replace(json.dumps(RUNTIME), json.dumps("~runtime~"))
    baseline = [r for r in plain if r["part"] == "baseline"]
    if _shape(only) != _shape(baseline):
        raise SystemExit("--no-tour writes another baseline than a whole setup does")
    tour = welcome.load()
    files = {}
    for shot in sorted((REPO / "mentis" / "bootstrap" / "screenshots").glob("*.png")):
        files[shot.stem] = hashlib.sha256(shot.read_bytes()).hexdigest()
    named = {r["detail"] for r in plain if r.get("act") == "artifact-submitted"}
    spec = json.loads((REPO / "mentis" / "bootstrap" / "baseline.json").read_text("utf-8"))
    return {
        "about": "Generated by tools/rust/gen_new_brain_baseline.py; do not edit.",
        "baseline": spec["baseline"],
        "version": spec["version"],
        "tour": tour["tour"],
        "tour_version": tour["version"],
        "aliases": sorted({spec["participants"]["caretaker"]["alias"],
                           tour["participants"]["newcomer"]["alias"]}),
        "runtime_after": first,
        "runtime_rows": extra,
        "files": {stem: digest for stem, digest in files.items()
                  if any(digest in d for d in named)},
        "answer": answer,
        "check": check,
        "rows": plain,
    }


def rendered() -> str:
    got = captured()
    rows = got.pop("rows")
    head = json.dumps(got, indent=1, ensure_ascii=True)[:-2]
    # one row per line, so a change to one record is a change to one line
    return head + ',\n "rows": [\n' + ",\n".join(
        json.dumps(r, ensure_ascii=True) for r in rows) + "\n ]\n}\n"


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("--check", action="store_true")
    asked = ap.parse_args()
    wanted = rendered()
    json.loads(wanted)
    if asked.check:
        held = TARGET.read_text(encoding="utf-8") if TARGET.exists() else ""
        if held != wanted:
            print(f"{TARGET} differs from what this library's setup writes; regenerate it",
                  file=sys.stderr)
            return 1
        return 0
    TARGET.write_text(wanted, encoding="utf-8", newline="\n")
    return 0


if __name__ == "__main__":
    sys.exit(main())
