"""Python's side of ``bootstrap.rs``: runs the library's setup on a Brain, or says what a Brain
holds with every id and time replaced by its place of first appearance."""

import hashlib
import json
import os
import re
import sqlite3
import sys

ID = re.compile(r"\b(ent|adm|opr|col|def)-[0-9a-f]{12}\b")


def dump(root: str, answer: str) -> None:
    names: dict = {}

    def named(text):
        return ID.sub(lambda m: names.setdefault(m.group(0), f"{m.group(1)}#{len(names)}"), text)

    def plain(value):
        if isinstance(value, dict):
            return {k: plain(v) for k, v in value.items()}
        if isinstance(value, list):
            return [plain(v) for v in value]
        if isinstance(value, float) and value > 1e9:
            return "<time>"
        return value

    def column(value):
        if not isinstance(value, str):
            return value
        if value.startswith(("{", "[")):
            # as stored, but for the times in it; a text of the record's own may start so too
            try:
                held = json.loads(value)
            except ValueError:
                held = None
            if plain(held) != held:
                value = json.dumps(plain(held), sort_keys=True, ensure_ascii=False)
        return named(value)

    database = sqlite3.connect(os.path.join(root, "corpus.db"))
    database.row_factory = sqlite3.Row
    for table in ("entry", "operational", "delivery"):
        for row in database.execute(f"SELECT * FROM {table} ORDER BY seq"):
            print(table, json.dumps({k: column(row[k]) for k in row.keys()
                                     if k not in ("recorded_at", "at", "hash", "prev_hash")}))
    # Not `entry_gram`: how many grams a text has depends on the random digits of the ids in it.
    for table in ("ref_index", "recall_entry", "recall_words_content", "entry_fts_content"):
        columns = [r[1] for r in database.execute(f"PRAGMA table_info({table})")]
        rows = [json.dumps([column(v) if not isinstance(v, bytes) else v.hex() for v in row])
                for row in database.execute(f"SELECT {', '.join(columns)} FROM {table}")]
        # Ids differ between the two, and so do these tables' own orders by them.
        shape = sorted(re.sub(r"#\d+", "#", r) for r in rows)
        print(table, len(rows),
              hashlib.sha256("\n".join(shape).encode()).hexdigest()
              if table in ("ref_index", "recall_entry") else "")
    database.close()
    held = []
    for folder, _, files in os.walk(os.path.join(root, "artifacts")):
        for name in files:
            with open(os.path.join(folder, name), "rb") as fh:
                held.append((name, hashlib.sha256(fh.read()).hexdigest()))
    for one in sorted(held):
        print("held", *one)
    if answer:
        with open(answer, encoding="utf-8") as fh:
            text = fh.read()
        print("answer", named(json.dumps(plain(json.loads(text)), indent=1)))


def main() -> int:
    what, root, rest = sys.argv[1], sys.argv[2], sys.argv[3:]
    if what == "dump":
        dump(root, rest[0] if rest else "")
        return 0
    from mentis.bootstrap.new_brain import main as setup
    return setup([root, *rest])


if __name__ == "__main__":
    sys.exit(main())
