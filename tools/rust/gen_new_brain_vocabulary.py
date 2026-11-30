"""Regenerates ``crates/mentis-install/src/new_brain_vocabulary.json`` from this Python library.

``mentis brain create`` (Rust, no Python) must declare in a new Brain exactly what Python's library
declares in one it creates: the spine's seed Kinds and Relations (the establishing and superseding
roles among them), then the Conversation layer's. This writes those definitions, in the order Python
writes them, from a Brain the library itself creates and opens.

    python tools/rust/gen_new_brain_vocabulary.py            # rewrites the file
    python tools/rust/gen_new_brain_vocabulary.py --check    # exits 1 if the file differs
"""

from __future__ import annotations

import argparse
import json
import sqlite3
import sys
import tempfile
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
TARGET = REPO / "crates" / "mentis-install" / "src" / "new_brain_vocabulary.json"


def definitions() -> list[str]:
    """Each definition body of a freshly created Brain, as it is stored, oldest first."""
    sys.path.insert(0, str(REPO))
    from mentis import api

    with tempfile.TemporaryDirectory() as scratch:
        root = Path(scratch) / "brain"
        corpus = api.create_corpus(str(root))
        try:
            api.conversations(corpus)
        finally:
            corpus.close()
        database = sqlite3.connect(root / "corpus.db")
        try:
            return [body for (body,) in database.execute(
                "SELECT body FROM entry WHERE family = 'definition' ORDER BY seq")]
        finally:
            database.close()


def rendered() -> str:
    # one stored body per line, so a change to one definition is a change to one line
    return "[\n" + ",\n".join(definitions()) + "\n]\n"


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("--check", action="store_true")
    asked = ap.parse_args()
    wanted = rendered()
    json.loads(wanted)
    if asked.check:
        held = TARGET.read_text(encoding="utf-8") if TARGET.exists() else ""
        if held != wanted:
            print(f"{TARGET} differs from this library's vocabulary; regenerate it",
                  file=sys.stderr)
            return 1
        return 0
    TARGET.write_text(wanted, encoding="utf-8", newline="\n")
    return 0


if __name__ == "__main__":
    sys.exit(main())
