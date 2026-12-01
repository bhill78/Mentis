"""A fixture Brain at an older schema, to prepare `upgrade_rehearsal.py` on.

    python tools/acceptance/upgrade_fixture.py <new brain dir> [--schema 2] [--posts 20000]

Built through the library's own writers (`tests/_erasure_world.py`): people, Conversations, held
files, and `--posts` posts so that the upgrade takes long enough to be interrupted. Schema 2
(`0001-adopt`, `0002-erasure`) is what production runs. Test data only.
"""

from __future__ import annotations

import argparse
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[2]))

from tests import _erasure_world as world  # noqa: E402


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("brain", type=Path)
    ap.add_argument("--schema", type=int, default=2)
    ap.add_argument("--posts", type=int, default=20000)
    a = ap.parse_args()
    if a.brain.exists():
        ap.error(f"{a.brain} exists: the fixture goes to a new folder")
    a.brain.parent.mkdir(parents=True, exist_ok=True)
    with world.at_schema(a.schema):
        world.build(a.brain.resolve(), extra_posts=a.posts)
    print(a.brain)
    return 0


if __name__ == "__main__":
    sys.exit(main())
